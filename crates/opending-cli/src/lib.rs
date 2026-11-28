//! Companion CLI library for OpenDing (`opending capture`, `opending focus`, and `opending import-things3`).

pub mod capture;
pub mod import_things3;

use clap::{Parser, Subcommand};

pub use capture::{
    CaptureArgs, CaptureOutcome, CapturePrefill, CliError, DEFAULT_AUTOSTART_TIMEOUT,
    DEFAULT_DESKTOP_BIN, DESKTOP_BIN_ENV, FocusArgs, IPC_SOCKET_ENV, QuickCommitPayload,
    SERVER_URL_ENV, TOKEN_ENV, autostart_and_wait, http_quick_commit, resolve_default_socket_path,
    resolve_desktop_binary, resolve_socket_path, run_capture, run_focus, send_focus_main,
    send_open_quick_entry, send_quick_commit, validate_safe_url,
};
pub use import_things3::{
    ImportModeArg, ImportThings3Args, ImportThings3Outcome, materialize_portable_backup,
    read_things3_sqlite_readonly, run_import_things3,
};

/// OpenDing command-line interface.
#[derive(Debug, Parser)]
#[command(
    name = "opending",
    version = opending_core::version(),
    about = "OpenDing companion CLI for fast local capture and data import"
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Summon Quick Entry HUD or commit a task offline via local desktop IPC (`--quick`).
    Capture(CaptureArgs),
    /// Show and focus the main OpenDing Desktop window via local desktop IPC.
    Focus(FocusArgs),
    /// Read a user-supplied copy of Things 3 `main.sqlite` strictly read-only and export or commit.
    ImportThings3(ImportThings3Args),
}

/// Unified outcome returned by [`run_cli`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliOutcome {
    /// Outcome from `capture` or `focus`.
    Capture(CaptureOutcome),
    /// Outcome from `import-things3`.
    ImportThings3(ImportThings3Outcome),
}

/// Executes any parsed [`Cli`] command and returns a structured [`CliOutcome`].
pub fn run_cli(cli: Cli) -> Result<CliOutcome, CliError> {
    match cli.command {
        Command::Capture(args) => Ok(CliOutcome::Capture(run_capture(args)?)),
        Command::Focus(args) => Ok(CliOutcome::Capture(run_focus(args)?)),
        Command::ImportThings3(args) => Ok(CliOutcome::ImportThings3(run_import_things3(args)?)),
    }
}

/// Executes a parsed [`Cli`] command and returns its structured [`CaptureOutcome`].
pub fn execute_with_outcome(cli: Cli) -> Result<CaptureOutcome, CliError> {
    match run_cli(cli)? {
        CliOutcome::Capture(outcome) => Ok(outcome),
        CliOutcome::ImportThings3(_) => Err(CliError::InvalidArgument(
            "use run_cli() to inspect ImportThings3 outcomes".to_string(),
        )),
    }
}

/// Executes a parsed [`Cli`] command.
pub fn execute(cli: Cli) -> Result<(), CliError> {
    let _ = run_cli(cli)?;
    Ok(())
}
