//! Companion CLI library for OpenDing (`opending capture` & `opending focus`).

pub mod capture;

use clap::{Parser, Subcommand};

pub use capture::{
    CaptureArgs, CaptureOutcome, CapturePrefill, CliError, DEFAULT_AUTOSTART_TIMEOUT,
    DEFAULT_DESKTOP_BIN, DESKTOP_BIN_ENV, FocusArgs, IPC_SOCKET_ENV, QuickCommitPayload,
    SERVER_URL_ENV, TOKEN_ENV, autostart_and_wait, http_quick_commit, resolve_default_socket_path,
    resolve_desktop_binary, resolve_socket_path, run_capture, run_focus, send_focus_main,
    send_open_quick_entry, send_quick_commit, validate_safe_url,
};

/// OpenDing command-line interface.
#[derive(Debug, Parser)]
#[command(
    name = "opending",
    version = opending_core::version(),
    about = "OpenDing companion CLI for fast local capture"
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
}

/// Executes a parsed [`Cli`] command and returns its structured [`CaptureOutcome`].
pub fn execute_with_outcome(cli: Cli) -> Result<CaptureOutcome, CliError> {
    match cli.command {
        Command::Capture(args) => run_capture(args),
        Command::Focus(args) => run_focus(args),
    }
}

/// Executes a parsed [`Cli`] command.
pub fn execute(cli: Cli) -> Result<(), CliError> {
    let _ = execute_with_outcome(cli)?;
    Ok(())
}
