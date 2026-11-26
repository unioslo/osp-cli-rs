//! Session recording consumes rendered text and the existing allowlisted HTTP
//! evidence. Prompt input, request headers and payloads never enter this module.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use miette::{IntoDiagnostic, Result, miette};
use serde_json::{Value, json};

use crate::app::sink::UiSink;
use crate::config::{ResolvedConfig, is_sensitive_key};

#[derive(Clone, Default)]
pub(crate) struct Recording(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    file: Option<File>,
    path: Option<PathBuf>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Capture(Arc<Mutex<Captured>>);

#[derive(Debug)]
struct Captured {
    events: Vec<Value>,
    secrets: Vec<String>,
    /// Set once the events went to a recording that has since stopped.
    closed: bool,
}

/// What the running line means for the recording.
#[derive(Clone)]
enum Frame {
    /// The line is recorded, including nested source/pagination lines.
    Recorded(Capture),
    /// The line was deliberately left out, and so are its nested lines.
    Skipped,
    /// Nothing was recording when the line started, so each nested line
    /// is recorded on its own once a recording starts.
    Idle,
}

thread_local! {
    static ACTIVE: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

/// Restores the enclosing line's frame when a line finishes.
pub(crate) struct Scope(Option<Frame>);

impl Drop for Scope {
    fn drop(&mut self) {
        let previous = self.0.take();
        ACTIVE.with(|active| active.replace(previous));
    }
}

pub(crate) fn current() -> Option<Capture> {
    ACTIVE.with(|active| match &*active.borrow() {
        Some(Frame::Recorded(capture)) => Some(capture.clone()),
        _ => None,
    })
}

impl Recording {
    pub(crate) fn start(&self, path: PathBuf) -> Result<String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| miette!("recording lock poisoned"))?;
        if state.file.is_some() {
            return Err(miette!(
                "Recording is already active. Use recording stop first."
            ));
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).into_diagnostic()?;
        let message = format!("Recording to {}.\n", path.display());
        state.file = Some(file);
        state.path = Some(path);
        state.error = None;
        Ok(message)
    }

    /// Stops the recording and returns where it was saved, or `None` when no
    /// recording was active.
    pub(crate) fn stop(&self) -> Result<Option<PathBuf>> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| miette!("recording lock poisoned"))?;
        let Some(mut file) = state.file.take() else {
            return Ok(None);
        };
        // A running line (such as `source`) that stops the recording keeps
        // what it showed so far; later lines start their own entries.
        let running = ACTIVE.with(|active| {
            let mut active = active.borrow_mut();
            match active.take() {
                Some(Frame::Recorded(capture)) => {
                    *active = Some(Frame::Idle);
                    Some(capture)
                }
                other => {
                    *active = other;
                    None
                }
            }
        });
        let path = state.path.take();
        if let Some(capture) = running
            && let Ok(mut captured) = capture.0.lock()
        {
            captured.closed = true;
            write_events(&mut file, &captured).into_diagnostic()?;
        }
        file.flush().into_diagnostic()?;
        Ok(path)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.0.lock().is_ok_and(|state| state.file.is_some())
    }

    /// Starts a recording at `file`, or at a new timestamped file in the
    /// private recordings directory when no file is given.
    pub(crate) fn start_at(&self, file: Option<PathBuf>) -> Result<String> {
        let path = match file {
            Some(file) => crate::normalize::expand_home(&file.to_string_lossy()).unwrap_or(file),
            None => default_path()?,
        };
        self.start(path)
    }

    /// Stops the recording, saying where it went.
    pub(crate) fn stop_message(&self) -> Result<String> {
        Ok(match self.stop()? {
            Some(path) => format!("Saved recording to {}.\n", path.display()),
            None => "Recording is not active.\n".into(),
        })
    }

    pub(crate) fn status(&self) -> Result<String> {
        let state = self
            .0
            .lock()
            .map_err(|_| miette!("recording lock poisoned"))?;
        Ok(state.path.as_ref().map_or_else(
            || "Recording is not active.\n".into(),
            |path| format!("Recording to {}.\n", path.display()),
        ))
    }

    pub(crate) fn enter(
        &self,
        line: &str,
        config: &ResolvedConfig,
    ) -> Option<(Scope, Option<Capture>)> {
        let previous = ACTIVE.with(|active| active.borrow().clone());
        if matches!(previous, Some(Frame::Recorded(_) | Frame::Skipped)) {
            return None;
        }
        let recording = self.is_active();
        let capture = recording.then_some(()).and_then(|()| {
            let tokens = shell_words::split(line).ok()?;
            if line.starts_with(' ')
                || line.trim().is_empty()
                || super::history_store::is_sensitive_line(line)
                || tokens.iter().any(|token| token == "--show-secrets")
                || tokens.first().is_some_and(|token| token == "recording")
            {
                return None;
            }
            let secrets: Vec<String> = config
                .values()
                .iter()
                .filter(|(key, entry)| is_sensitive_key(key) || entry.value.is_secret())
                .filter_map(|(_, entry)| match entry.value.reveal() {
                    crate::config::ConfigValue::String(value) if !value.is_empty() => {
                        Some(value.clone())
                    }
                    _ => None,
                })
                .collect();
            let mut line = line.to_owned();
            for secret in &secrets {
                line = line.replace(secret, "[redacted]");
            }
            Some(Capture(Arc::new(Mutex::new(Captured {
                events: vec![json!({"event": "command", "line": line})],
                secrets,
                closed: false,
            }))))
        });
        let frame = match (&capture, recording) {
            (Some(capture), _) => Frame::Recorded(capture.clone()),
            (None, true) => Frame::Skipped,
            (None, false) => Frame::Idle,
        };
        ACTIVE.with(|active| active.replace(Some(frame)));
        Some((Scope(previous), capture))
    }

    pub(crate) fn finish(&self, capture: Option<Capture>) -> Option<String> {
        let mut state = self.0.lock().ok()?;
        if let Some(capture) = capture {
            let captured = capture.0.lock().ok()?;
            if let Some(file) = &mut state.file
                && !captured.closed
                && let Err(error) = write_events(file, &captured)
            {
                state.file = None;
                state.path = None;
                state.error = Some(format!("Recording stopped after a write failure: {error}"));
            }
        }
        state.error.take()
    }
}

fn write_events(file: &mut File, captured: &Captured) -> std::io::Result<()> {
    captured.events.iter().try_for_each(|event| {
        let mut event = event.clone();
        if event["event"] == "output" {
            replace_secrets(&mut event, &captured.secrets);
        }
        serde_json::to_writer(&mut *file, &event)?;
        file.write_all(b"\n")
    })
}

impl Capture {
    pub(crate) fn observe(&self, value: &Value) {
        fn collect(value: &Value, sensitive: bool, secrets: &mut Vec<String>) {
            match value {
                Value::Object(fields) => {
                    for (key, value) in fields {
                        collect(value, sensitive || is_sensitive_key(key), secrets);
                    }
                }
                Value::Array(values) => {
                    for value in values {
                        collect(value, sensitive, secrets);
                    }
                }
                Value::String(value) if sensitive && !value.is_empty() => {
                    secrets.push(value.clone())
                }
                Value::Number(_) | Value::Bool(_) if sensitive => {
                    secrets.push(value.to_string());
                }
                _ => {}
            }
        }
        if let Ok(mut captured) = self.0.lock() {
            collect(value, false, &mut captured.secrets);
        }
    }

    pub(crate) fn http(&self, method: &str, url: &str, status: Option<u16>, elapsed_ms: u128) {
        if let Ok(mut captured) = self.0.lock()
            && !captured.closed
        {
            let mut url = crate::diagnostics::safe_url(url);
            for secret in &captured.secrets {
                url = url.replace(secret, "[redacted]");
            }
            captured.events.push(json!({
                "event": "http", "method": method,
                "url": url, "status": status,
                "duration_ms": elapsed_ms,
            }));
        }
    }

    pub(crate) fn output(&self, stream: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Ok(mut captured) = self.0.lock()
            && !captured.closed
        {
            let mut text = crate::ui::sanitize_human_text(text);
            // JSON output can contain nested credentials even when the terminal
            // deliberately displays them. Reuse the config key classification.
            if let Ok(mut value) = serde_json::from_str::<Value>(&text) {
                redact_value(&mut value);
                text = format!(
                    "{}\n",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                text = text
                    .split_inclusive('\n')
                    .map(|line| {
                        let key = line
                            .trim_start()
                            .split([':', '=', '│', '\t'])
                            .next()
                            .unwrap_or("");
                        if is_sensitive_key(key) {
                            format!("{key}: [redacted]\n")
                        } else {
                            line.to_owned()
                        }
                    })
                    .collect();
            }
            for secret in &captured.secrets {
                text = text.replace(secret, "[redacted]");
            }
            captured
                .events
                .push(json!({"event": "output", "stream": stream, "text": text}));
        }
    }
}

fn replace_secrets(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => {
            for secret in secrets {
                *text = text.replace(secret, "[redacted]");
            }
        }
        Value::Object(fields) => {
            for value in fields.values_mut() {
                replace_secrets(value, secrets);
            }
        }
        Value::Array(values) => {
            for value in values {
                replace_secrets(value, secrets);
            }
        }
        _ => {}
    }
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if is_sensitive_key(key) {
                    *value = json!("[redacted]");
                } else {
                    redact_value(value);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact_value),
        _ => {}
    }
}

pub(crate) struct RecordingSink<'a> {
    pub(crate) inner: &'a mut dyn UiSink,
    pub(crate) capture: Option<Capture>,
}

impl UiSink for RecordingSink<'_> {
    fn write_stdout(&mut self, text: &str) {
        if let Some(capture) = &self.capture {
            capture.output("stdout", text);
        }
        self.inner.write_stdout(text);
    }
    fn write_stderr(&mut self, text: &str) {
        if let Some(capture) = &self.capture {
            capture.output("stderr", text);
        }
        self.inner.write_stderr(text);
    }
    fn write_stdout_paged(&mut self, text: &str, pager: &str) {
        if let Some(capture) = &self.capture {
            capture.output("stdout", text);
        }
        self.inner.write_stdout_paged(text, pager);
    }
    fn stderr_is_terminal(&self) -> bool {
        self.inner.stderr_is_terminal()
    }
    fn stderr_width(&self) -> Option<usize> {
        self.inner.stderr_width()
    }
    fn stderr_height(&self) -> Option<usize> {
        self.inner.stderr_height()
    }
    fn write_progress(&mut self, text: &str, replace: bool) {
        if let Some(capture) = &self.capture {
            capture.output("stderr", text);
        }
        self.inner.write_progress(text, replace);
    }
    fn clear_progress(&mut self) {
        self.inner.clear_progress();
    }
    fn start_progress_spinner(
        &mut self,
        text: &str,
        unicode: bool,
    ) -> Option<crate::app::sink::StderrSpinner> {
        if let Some(capture) = &self.capture {
            capture.output("stderr", text);
        }
        self.inner.start_progress_spinner(text, unicode)
    }
}

/// A new file in the private recordings directory, named by start time and
/// process so two sessions started in the same second do not collide.
fn default_path() -> Result<PathBuf> {
    let dir = crate::config::default_state_root_dir()
        .ok_or_else(|| miette!("No state directory; give recording start a FILE"))?
        .join("recordings");
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).into_diagnostic()?;
    Ok(dir.join(format!(
        "{}-{}.jsonl",
        chrono::Local::now().format("%Y-%m-%dT%H%M%S%.3f"),
        std::process::id()
    )))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ExportFormat {
    Text,
    Md,
}

/// Reads a recording and writes its commands with the output recorded for
/// each. The recording already holds sanitised, redacted screen text, so the
/// export adds nothing the recorder skipped.
fn export(file: &std::path::Path, to: Option<PathBuf>, format: ExportFormat) -> Result<String> {
    let home = |path: &std::path::Path| {
        crate::normalize::expand_home(&path.to_string_lossy()).unwrap_or(path.to_path_buf())
    };
    let file = home(file);
    let source = std::fs::read_to_string(&file)
        .map_err(|err| miette!("Cannot read {}: {err}", file.display()))?;
    let mut commands: Vec<(String, String)> = Vec::new();
    for (number, line) in source.lines().enumerate() {
        let event: Value = serde_json::from_str(line).map_err(|err| {
            miette!(
                "{} line {} is not a recording event: {err}",
                file.display(),
                number + 1
            )
        })?;
        match event["event"].as_str() {
            Some("command") => commands.push((
                event["line"].as_str().unwrap_or_default().to_string(),
                String::new(),
            )),
            Some("output") => {
                if let Some((_, output)) = commands.last_mut() {
                    output.push_str(event["text"].as_str().unwrap_or_default());
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for (command, output) in &commands {
        match format {
            ExportFormat::Text => {
                text.push_str(&format!("> {command}\n{output}"));
                if !output.is_empty() && !output.ends_with('\n') {
                    text.push('\n');
                }
            }
            ExportFormat::Md => {
                // A code span needs a delimiter longer than any backtick run
                // inside it, and padding when the command touches a backtick.
                let tick = "`".repeat(longest_backtick_run(command) + 1);
                let pad = if command.starts_with('`') || command.ends_with('`') {
                    " "
                } else {
                    ""
                };
                text.push_str(&format!("{tick}{pad}{command}{pad}{tick}\n\n"));
                if !output.trim().is_empty() {
                    let fence = "`".repeat(longest_backtick_run(output).max(2) + 1);
                    text.push_str(&format!("{fence}\n{}\n{fence}\n\n", output.trim_end()));
                }
            }
        }
    }
    if format == ExportFormat::Md {
        text.truncate(text.trim_end().len());
    }
    let to = to.map(|to| home(&to)).unwrap_or_else(|| {
        file.with_extension(match format {
            ExportFormat::Text => "txt",
            ExportFormat::Md => "md",
        })
    });
    crate::app::sink::write_new_private_file(&to, &text)?;
    Ok(format!(
        "Exported {} command{} to {}.\n",
        commands.len(),
        if commands.len() == 1 { "" } else { "s" },
        to.display()
    ))
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Parser)]
#[command(
    name = "recording",
    about = "Record commands, output and HTTP timing as private JSON Lines"
)]
pub(crate) struct RecordingCommand {
    #[command(subcommand)]
    pub(crate) command: RecordingAction,
}

#[derive(Debug, Clone, PartialEq, Eq, clap::Subcommand)]
pub(crate) enum RecordingAction {
    /// Start recording to FILE, or to a new file under the state directory's
    /// recordings/ (0600); existing files are refused.
    Start {
        #[arg(value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        file: Option<PathBuf>,
    },
    /// Stop recording.
    Stop,
    /// Write a recording as a readable transcript; never re-runs commands.
    Export {
        /// Recording file to read.
        #[arg(value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        file: PathBuf,
        /// New file to write; defaults to FILE with a .txt or .md extension.
        #[arg(long, value_name = "OUT", value_hint = clap::ValueHint::FilePath)]
        to: Option<PathBuf>,
        /// text: the screen as recorded; md: each command with its output.
        #[arg(long, value_enum, default_value = "text")]
        format: ExportFormat,
    },
    /// Show the current recording file.
    Status,
}

impl RecordingCommand {
    pub(crate) fn run(self, recording: &Recording) -> Result<String> {
        match self.command {
            RecordingAction::Start { file } => recording.start_at(file),
            RecordingAction::Stop => recording.stop_message(),
            RecordingAction::Export { file, to, format } => export(&file, to, format),
            RecordingAction::Status => recording.status(),
        }
    }
}
