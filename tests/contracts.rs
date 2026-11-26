#![cfg_attr(coverage_nightly, feature(coverage_attribute))]
#![cfg(not(miri))]
#![allow(missing_docs)]

#[path = "contracts/cli_ldap.rs"]
mod cli_ldap;

#[path = "contracts/plugins.rs"]
mod plugins;

#[path = "contracts/profile_cli.rs"]
mod profile_cli;

#[path = "contracts/config_commands.rs"]
mod config_commands;

#[path = "contracts/doctor_commands.rs"]
mod doctor_commands;

#[path = "contracts/history_commands.rs"]
mod history_commands;

#[path = "contracts/help_commands.rs"]
mod help_commands;

#[path = "contracts/command_surfaces.rs"]
mod command_surfaces;

#[path = "contracts/repl_debug.rs"]
mod repl_debug;

#[path = "contracts/error_reporting.rs"]
mod error_reporting;

#[path = "contracts/theme_commands.rs"]
mod theme_commands;

#[path = "contracts/ui_rendering.rs"]
mod ui_rendering;

#[path = "contracts/version_commands.rs"]
mod version_commands;

#[path = "contracts/startup_trace.rs"]
mod startup_trace;

#[path = "contracts/snapshot_support.rs"]
mod snapshot_support;

#[path = "contracts/test_env.rs"]
mod test_env;

#[path = "support/temp.rs"]
mod temp_support;

#[path = "support/output.rs"]
mod output_support;

#[path = "support/process.rs"]
mod process_support;

#[path = "support/isolation.rs"]
mod isolation;

#[path = "contracts/binary_surface.rs"]
mod binary_surface;

#[path = "contracts/plugin_processes.rs"]
mod plugin_processes;

#[path = "contracts/cli_invocation.rs"]
mod cli_invocation;

#[cfg(unix)]
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
#[path = "contracts/recording.rs"]
mod recording;

#[cfg(unix)]
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
#[path = "contracts/save_output.rs"]
mod save_output;
