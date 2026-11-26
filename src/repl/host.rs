//! REPL host loop orchestration.
//!
//! This module sits above the editor/runtime adapter and below the outer app
//! host. It owns the long-lived REPL loop, the debug command entrypoints, and
//! the assembly of runtime/session state into the smaller view objects the REPL
//! subsystems consume.

use crate::config::ResolvedConfig;
use crate::repl::{DebugStep, run_repl};
use miette::{IntoDiagnostic, Result, WrapErr, miette};

use super::{dispatch, input, lifecycle};
use crate::app::sink::StdIoUiSink;
use crate::app::{AppRuntime, AppSession, AppState};
use crate::app::{AuthState, ReplScopeStack, RuntimeContext, UiState};
use crate::native::NativeSessionContext;
use crate::ui::theme_catalog::ThemeCatalog;

use super::presentation::{ReplIntroStyle, intro_style, intro_style_with_verbosity};
use crate::app::CommandOutput;
use crate::cli::{DebugCompleteArgs, DebugHighlightArgs, DebugMenuArg, ReplArgs, ReplCommands};
use crate::ui::messages::MessageLevel;

#[derive(Clone, Copy)]
pub(crate) struct ReplViewContext<'a> {
    pub(crate) context: &'a RuntimeContext,
    pub(crate) config: &'a ResolvedConfig,
    pub(crate) ui: &'a UiState,
    pub(crate) auth: &'a AuthState,
    pub(crate) themes: &'a ThemeCatalog,
    pub(crate) scope: &'a ReplScopeStack,
    pub(crate) native_context: &'a NativeSessionContext,
    pub(crate) history_enabled: bool,
    pub(crate) recording: bool,
    pub(crate) actions: &'a [crate::repl::ReplAction],
    pub(crate) intro_decoration: Option<&'a crate::app::IntroDecoration>,
}

impl<'a> ReplViewContext<'a> {
    pub(crate) fn from_parts(runtime: &'a AppRuntime, session: &'a AppSession) -> Self {
        Self {
            context: &runtime.context,
            config: runtime.config.resolved(),
            ui: &runtime.ui,
            auth: &runtime.auth,
            themes: &runtime.themes,
            scope: &session.scope,
            native_context: &session.native_context,
            history_enabled: session.history_enabled,
            recording: session.recording.is_active(),
            actions: &[],
            intro_decoration: runtime.definition.intro_decoration.as_deref(),
        }
    }
}

// Keep the host loop as orchestration only so editor/runtime details stay in
// `repl::engine` and command semantics stay in `repl::dispatch`.
pub(crate) fn run_plugin_repl(state: &mut AppState) -> Result<i32> {
    let recording = state.session.recording.clone();
    let result = run_plugin_repl_inner(state);
    if let Some(path) = recording.stop()? {
        use crate::app::sink::UiSink;
        crate::app::sink::StdIoUiSink
            .write_stdout(&format!("Saved recording to {}.\n", path.display()));
    }
    result
}

fn run_plugin_repl_inner(state: &mut AppState) -> Result<i32> {
    crate::app::facts::set_command_scope(&mut state.runtime, &state.session.scope);
    let mut startup_refresh = true;
    let mut loop_state = lifecycle::ReplLoopState::new(
        state.runtime.definition.repl_line_handler.is_none()
            && should_show_repl_intro(state.runtime.config.resolved(), state.runtime.ui.verbosity),
    );
    let mut sink = StdIoUiSink;

    loop {
        // 1. Prepare the next REPL cycle from current runtime/session state.
        let mut cycle = loop_state.prepare_cycle(state)?;
        let on_start = cycle.run_config.on_start.take();
        let auth = state.runtime.auth.clone();
        let registry = state.clients.native_commands().clone();
        cycle.run_config.on_start = Some(std::sync::Arc::new(move |session| {
            if let Some(start) = &on_start {
                start(session);
            }
            start_native_completion_refreshes(&auth, &registry, startup_refresh);
        }));
        startup_refresh = false;

        // 2. Print any intro/help chrome and pending restart output.
        loop_state.render_cycle_chrome(&mut sink, &cycle.help_text, cycle.clear_screen_on_intro);

        // 3. Run the editor-owned REPL engine for this prepared cycle.
        let result = run_repl_cycle(state, cycle)?;

        // 4. Apply restart/exit effects back to lifecycle state.
        let exit_message = state
            .runtime
            .config
            .resolved()
            .get_string("repl.exit_message")
            .unwrap_or_default();
        if let Some(code) = loop_state.apply_run_result(&mut sink, result, exit_message) {
            return Ok(code);
        }
    }
}

fn start_native_completion_refreshes(
    auth: &AuthState,
    registry: &crate::native::NativeCommandRegistry,
    startup: bool,
) {
    registry.refresh_completion_in_background(|name, command| {
        if !auth.external_command_access(name).is_runnable() {
            return false;
        }
        let requested = command.take_completion_fetch_request();
        startup || requested
    });
}

fn run_repl_cycle(
    state: &mut AppState,
    cycle: lifecycle::ReplCycle,
) -> Result<crate::repl::ReplResult> {
    state.session.seed_startup_prompt_timing(
        state.runtime.ui.debug_level,
        state.runtime.launch.startup_started_at.elapsed(),
    );

    run_repl(cycle.run_config, |event, history| {
        lifecycle::seed_native_context(&state.runtime, &state.session, &state.clients)
            .map_err(|err| anyhow::anyhow!("{err:#}"))?;
        let line = match event {
            crate::repl::ReplEvent::Line(line) => line,
            crate::repl::ReplEvent::RootLine(line) => {
                history
                    .with(|store| store.finalize_execution(line, line, false))
                    .map_err(anyhow::Error::msg)??;
                let scope = std::mem::take(&mut state.session.scope);
                state.session.sync_history_shell_context();
                let result = (|| {
                    history
                        .with(|store| store.stage_command_line(line))
                        .map_err(anyhow::Error::msg)??;
                    dispatch::execute_repl_plugin_line(state, history, line, None)
                        .map(|executed| executed.result)
                        .map_err(|err| anyhow::Error::from_boxed(err.into()))
                })();
                state.session.scope = scope;
                state.session.sync_history_shell_context();
                return result;
            }
            crate::repl::ReplEvent::InsertHint { draft, edited } => {
                crate::app::facts::set_command_scope(&mut state.runtime, &state.session.scope);
                return Ok(state
                    .session
                    .repl_feedback
                    .next_hint(
                        draft,
                        edited,
                        &state.runtime.ui.render_settings.runtime.command_scope,
                    )
                    .map_or(
                        crate::repl::ReplResult::Continue,
                        crate::repl::ReplResult::ReplaceInput,
                    ));
            }
            crate::repl::ReplEvent::Action(id @ ("pagination.prev" | "pagination.next")) => {
                if state.session.native_context.pagination().is_none() {
                    return Ok(crate::repl::ReplResult::Continue);
                }
                if id == "pagination.prev" {
                    "prev"
                } else {
                    "next"
                }
            }
            // Saving goes through `| SAVE`, which pipes the saved answer, so the
            // user edits the path with normal completion and history. The home
            // directory is spelled out so the line shows where the file goes.
            crate::repl::ReplEvent::Action("output.save") => {
                // `| SAVE` replays the last successful result, not builtin text.
                return Ok(if state.session.last_success().is_some() {
                    let home = crate::config::default_home_dir()
                        .map(|home| format!("{}/", home.display()))
                        .unwrap_or_else(|| "~/".into());
                    crate::repl::ReplResult::ReplaceInput(format!(
                        "| SAVE {}",
                        shell_words::quote(&home)
                    ))
                } else {
                    crate::repl::ReplResult::Print("No saved result to save.\n".into())
                });
            }
            // The prompt marker is part of the static left prompt, so toggling
            // rebuilds the editor surface (no config reload).
            crate::repl::ReplEvent::Action("recording.toggle") => {
                let recording = &state.session.recording;
                let output = if recording.is_active() {
                    recording.stop_message()
                } else {
                    recording.start_at(None)
                }
                .map_err(|err| anyhow::anyhow!("{err}"))?;
                // A key press leaves the cursor on the prompt line.
                return Ok(crate::repl::ReplResult::Restart {
                    output: format!("\n{output}"),
                    reload: crate::repl::ReplReloadKind::Completion,
                });
            }
            crate::repl::ReplEvent::Action(
                id @ ("output.page" | "output.editor" | "output.copy"),
            ) => {
                let Some((output, settings)) = &state.session.last_output else {
                    return Ok(crate::repl::ReplResult::Print(
                        "No previous output.\n".into(),
                    ));
                };
                let target = match id {
                    "output.page" => crate::ui::RenderTarget::Pager,
                    "output.editor" => crate::ui::RenderTarget::Editor,
                    _ => crate::ui::RenderTarget::Clipboard,
                };
                let text =
                    output.render_for_target(state.runtime.config.resolved(), settings, target);
                let format = output.output_format(settings);
                match id {
                    "output.page"
                        if matches!(
                            format,
                            crate::core::OutputFormat::Json
                                | crate::core::OutputFormat::Csv
                                | crate::core::OutputFormat::Tsv
                        ) =>
                    {
                        return Ok(crate::repl::ReplResult::Print(text));
                    }
                    "output.page" => {
                        use crate::app::sink::UiSink;
                        crate::app::sink::StdIoUiSink
                            .write_stdout_paged(&text, &crate::app::sink::pager_command());
                    }
                    "output.editor" => {
                        crate::app::sink::edit_output(&text, format, true)
                            .map_err(|err| anyhow::anyhow!("{err}"))?;
                    }
                    _ => crate::ui::clipboard::ClipboardService::new().copy_text(&text)?,
                }
                return Ok(crate::repl::ReplResult::Continue);
            }
            crate::repl::ReplEvent::Action(id) => {
                return crate::app::external::run_repl_action(state, id)
                    .map_err(|err| anyhow::Error::from_boxed(err.into()));
            }
        };
        if let Some(result) = state
            .runtime
            .definition
            .repl_line_handler
            .as_ref()
            .and_then(|handler| handler(line))
        {
            history
                .with(|store| store.finalize_execution(line, line, false))
                .map_err(anyhow::Error::msg)??;
            return Ok(match result {
                std::ops::ControlFlow::Continue(text) => crate::repl::ReplResult::Print(text),
                std::ops::ControlFlow::Break(code) => crate::repl::ReplResult::Exit(code),
            });
        }
        dispatch::execute_repl_plugin_line(state, history, line, None)
            .map(|executed| executed.result)
            .map_err(|err| anyhow::Error::from_boxed(err.into()))
    })
    .map_err(|err| {
        crate::app::report_anyhow_with_context(
            err,
            crate::app::host::ErrorContext::Operation("interactive REPL execution failed"),
        )
    })
}

fn should_show_repl_intro(config: &ResolvedConfig, verbosity: MessageLevel) -> bool {
    !matches!(
        intro_style_with_verbosity(intro_style(config), verbosity),
        ReplIntroStyle::None
    )
}

pub(crate) fn run_repl_debug_command_for(
    runtime: &AppRuntime,
    session: &AppSession,
    clients: &crate::app::AppClients,
    args: ReplArgs,
) -> Result<CommandOutput> {
    match args.command {
        ReplCommands::DebugComplete(args) => {
            run_repl_debug_complete(runtime, session, clients, args)
        }
        ReplCommands::DebugHighlight(args) => {
            run_repl_debug_highlight(runtime, session, clients, args)
        }
    }
}

fn run_repl_debug_complete(
    runtime: &AppRuntime,
    session: &AppSession,
    clients: &crate::app::AppClients,
    args: DebugCompleteArgs,
) -> Result<CommandOutput> {
    let prepared = lifecycle::prepare_repl_surface_state(runtime, session, clients)?;
    let cursor = args.cursor.unwrap_or(args.line.len());

    let steps = args
        .steps
        .iter()
        .map(|raw| DebugStep::parse(raw).ok_or_else(|| miette!("Unknown debug step '{raw}'")))
        .collect::<Result<Vec<_>>>()?;

    let payload = if steps.is_empty() {
        let line_projector = input::build_repl_ui_line_projector(runtime.config.resolved());
        let options = crate::repl::CompletionDebugOptions::new(args.width, args.height)
            .with_ansi(args.menu_ansi)
            .with_unicode(args.menu_unicode)
            .with_appearance(Some(&prepared.appearance))
            .with_line_projector(Some(&line_projector));
        let debug = match args.menu {
            DebugMenuArg::Completion => crate::repl::debug_completion(
                &prepared.completion_tree,
                &args.line,
                cursor,
                options,
            ),
        };
        serde_json::to_string_pretty(&debug)
            .into_diagnostic()
            .wrap_err("failed to serialize REPL debug completion payload")?
    } else {
        let line_projector = input::build_repl_ui_line_projector(runtime.config.resolved());
        let options = crate::repl::CompletionDebugOptions::new(args.width, args.height)
            .with_ansi(args.menu_ansi)
            .with_unicode(args.menu_unicode)
            .with_appearance(Some(&prepared.appearance))
            .with_line_projector(Some(&line_projector));
        let frames = match args.menu {
            DebugMenuArg::Completion => crate::repl::debug_completion_steps(
                &prepared.completion_tree,
                &args.line,
                cursor,
                options,
                &steps,
            ),
        };
        serde_json::to_string_pretty(&frames)
            .into_diagnostic()
            .wrap_err("failed to serialize REPL debug frame payload")?
    };
    let payload = serde_json::from_str(&payload)
        .into_diagnostic()
        .wrap_err("failed to parse serialized REPL debug payload")?;
    Ok(CommandOutput::json(payload))
}

fn run_repl_debug_highlight(
    runtime: &AppRuntime,
    session: &AppSession,
    clients: &crate::app::AppClients,
    args: DebugHighlightArgs,
) -> Result<CommandOutput> {
    let prepared = lifecycle::prepare_repl_surface_state(runtime, session, clients)?;
    let projected_line = input::project_repl_ui_line(&args.line, runtime.config.resolved())?;
    let command_color = prepared
        .appearance
        .command_highlight_style
        .as_deref()
        .and_then(crate::repl::color_from_style_spec)
        .unwrap_or(nu_ansi_term::Color::Green);
    let projector = Some(input::build_repl_ui_line_projector(
        runtime.config.resolved(),
    ));
    let spans = if prepared.appearance.command_prefixes {
        crate::repl::debug_highlight(
            &prepared.completion_tree,
            &args.line,
            command_color,
            projector,
        )
    } else {
        super::highlight::ReplHighlighter::new(
            prepared.completion_tree.clone(),
            command_color,
            nu_ansi_term::Color::Red,
            projector,
        )
        .with_command_prefixes(prepared.appearance.command_prefixes)
        .classify_debug(&args.line)
    };
    let payload = serde_json::json!({
        "line": args.line,
        "projected_line": projected_line.line,
        "hidden_suggestions": projected_line.hidden_suggestions,
        "spans": spans,
    });
    Ok(CommandOutput::json(payload))
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{
        run_repl_debug_command_for, should_show_repl_intro, start_native_completion_refreshes,
    };
    use crate::app::{
        AppClients, AppRuntime, AppSession, LaunchContext, RuntimeContext, TerminalKind,
    };
    use crate::cli::{DebugCompleteArgs, DebugHighlightArgs, DebugMenuArg, ReplArgs, ReplCommands};
    use crate::config::{ConfigLayer, ConfigResolver, ResolveOptions};
    use crate::core::output::OutputFormat;
    use crate::core::plugin::{DescribeCommandAuthV1, DescribeVisibilityModeV1};
    use crate::native::{
        NativeCommand, NativeCommandContext, NativeCommandOutcome, NativeCommandRegistry,
    };
    use crate::repl::lifecycle::build_cycle_chrome_output;
    use crate::ui::RenderSettings;
    use crate::ui::messages::MessageLevel;
    use clap::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    fn make_state() -> (AppRuntime, AppSession, AppClients) {
        make_state_with_native(NativeCommandRegistry::default())
    }

    fn make_state_with_native(
        native_commands: NativeCommandRegistry,
    ) -> (AppRuntime, AppSession, AppClients) {
        let mut defaults = ConfigLayer::default();
        defaults.set("profile.default", "default");
        defaults.set("repl.history.path", "/tmp/osp-repl-host-history.jsonl");
        defaults.set("theme.path", Vec::<String>::new());
        let mut resolver = ConfigResolver::default();
        resolver.set_defaults(defaults);
        let config = resolver
            .resolve(ResolveOptions::default().with_terminal("repl"))
            .expect("test config should resolve");

        let settings = RenderSettings::test_plain(OutputFormat::Json);

        let state = crate::app::AppStateBuilder {
            context: RuntimeContext::new(None, TerminalKind::Repl, None),
            config,
            launch: LaunchContext::default(),
            native_commands,
            ui: crate::app::UiState::new(settings, MessageLevel::Success, 0),
            plugins: Some(
                crate::plugin::PluginManager::new(Vec::new())
                    .with_bundled_roots(false)
                    .with_default_roots(false),
            ),
            themes: Some(crate::ui::theme_catalog::ThemeCatalog::default()),
            session: None,
            definition: Default::default(),
        }
        .build();
        (state.runtime, state.session, state.clients)
    }

    struct RefreshProbe {
        name: &'static str,
        auth: Option<DescribeCommandAuthV1>,
        refreshed: mpsc::Sender<&'static str>,
    }

    impl NativeCommand for RefreshProbe {
        fn command(&self) -> Command {
            Command::new(self.name)
        }

        fn auth(&self) -> Option<DescribeCommandAuthV1> {
            self.auth.clone()
        }

        fn refresh_completion(&self) -> anyhow::Result<()> {
            self.refreshed.send(self.name)?;
            Ok(())
        }

        fn execute(
            &self,
            _args: &[String],
            _context: &NativeCommandContext<'_>,
        ) -> anyhow::Result<NativeCommandOutcome> {
            unreachable!("not used in refresh authorization test")
        }
    }

    #[test]
    fn repl_background_refresh_skips_visible_but_unauthorized_commands_unit() {
        let (refreshed, observed) = mpsc::channel();
        let registry = NativeCommandRegistry::new()
            .with_command(RefreshProbe {
                name: "allowed",
                auth: None,
                refreshed: refreshed.clone(),
            })
            .with_command(RefreshProbe {
                name: "denied",
                auth: Some(DescribeCommandAuthV1 {
                    visibility: Some(DescribeVisibilityModeV1::Authenticated),
                    ..DescribeCommandAuthV1::default()
                }),
                refreshed,
            });
        let (runtime, _session, clients) = make_state_with_native(registry);
        let denied = runtime.auth.external_command_access("denied");
        assert!(denied.is_visible());
        assert!(!denied.is_runnable());

        start_native_completion_refreshes(&runtime.auth, clients.native_commands(), true);

        assert_eq!(observed.recv_timeout(Duration::from_secs(1)), Ok("allowed"));
        assert!(observed.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn cycle_chrome_renders_intro_then_help_then_pending_output() {
        let output =
            build_cycle_chrome_output("Welcome anonymous.\nHELP\n", true, "PENDING\n", true);

        let intro_pos = output.find("Welcome").expect("intro should render");
        let help_pos = output.find("HELP").expect("help should render");
        let pending_pos = output
            .find("PENDING")
            .expect("pending output should render");

        assert!(intro_pos < help_pos);
        assert!(help_pos < pending_pos);
    }

    #[test]
    fn cycle_chrome_without_intro_keeps_pending_output_only() {
        let output = build_cycle_chrome_output("HELP\n", false, "PENDING\n", false);

        assert_eq!(output, "PENDING\n");
    }

    #[test]
    fn quiet_verbosity_suppresses_repl_intro_unit() {
        let mut defaults = ConfigLayer::default();
        defaults.set("profile.default", "default");
        defaults.set("repl.history.path", "/tmp/osp-repl-host-history.jsonl");
        defaults.set("theme.path", Vec::<String>::new());
        let mut resolver = ConfigResolver::default();
        resolver.set_defaults(defaults);
        let config = resolver
            .resolve(ResolveOptions::default().with_terminal("repl"))
            .expect("config should resolve");

        assert!(should_show_repl_intro(&config, MessageLevel::Success));
        assert!(!should_show_repl_intro(&config, MessageLevel::Warning));
    }

    #[test]
    fn repl_debug_commands_return_documents_unit() {
        let (runtime, session, clients) = make_state();

        let complete = run_repl_debug_command_for(
            &runtime,
            &session,
            &clients,
            ReplArgs {
                command: ReplCommands::DebugComplete(DebugCompleteArgs {
                    line: "co".to_string(),
                    menu: DebugMenuArg::Completion,
                    cursor: None,
                    width: 80,
                    height: 8,
                    menu_ansi: false,
                    menu_unicode: false,
                    steps: Vec::new(),
                }),
            },
        )
        .expect("debug complete should succeed");
        assert!(matches!(complete.body, crate::app::CommandBody::Json(_)));

        let highlight = run_repl_debug_command_for(
            &runtime,
            &session,
            &clients,
            ReplArgs {
                command: ReplCommands::DebugHighlight(DebugHighlightArgs {
                    line: "help history".to_string(),
                }),
            },
        )
        .expect("debug highlight should succeed");
        assert!(matches!(highlight.body, crate::app::CommandBody::Json(_)));
    }
}
