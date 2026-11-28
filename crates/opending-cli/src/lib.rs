//! Companion CLI library for OpenDing (`capture`, `focus`, `login`, `inbox`, `ls`, `done`).

pub mod api_cmd;
pub mod capture;

use clap::{Parser, Subcommand};

pub use api_cmd::{
    CLI_CONFIG_ENV, CliCredentials, DoneArgs, InboxArgs, InboxCaptureResult, LoginArgs, LsArgs,
    ViewArg, format_view_table, load_credentials, parse_inbox_items, resolve_cli_config_path,
    resolve_credentials, run_done, run_inbox, run_inbox_with_reader, run_login, run_ls,
    save_credentials,
};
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
    about = "OpenDing companion CLI for fast local capture and REST API workflows"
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
    /// Authenticate with an OpenDing server and store credentials in `~/.config/opending/cli.json`.
    Login(LoginArgs),
    /// Pipe stdin lines (or positional text) into Inbox via `POST /api/v1/inbox/capture`.
    Inbox(InboxArgs),
    /// List tasks from a smart view (`inbox`, `today`, `upcoming`, `anytime`, `someday`, `logbook`, `trash`).
    Ls(LsArgs),
    /// Mark a task as completed via `POST /api/v1/tasks/{id}/complete`.
    Done(DoneArgs),
}

/// Unified outcome returned by [`execute_cli`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliOutcome {
    /// Local desktop IPC or quick-capture outcome.
    Capture(CaptureOutcome),
    /// Formatted stdout text from a REST API command (`login`, `inbox`, `ls`, `done`).
    Output(String),
}

/// Executes any parsed [`Cli`] command and returns its structured [`CliOutcome`].
pub fn execute_cli(cli: Cli) -> Result<CliOutcome, CliError> {
    match cli.command {
        Command::Capture(args) => Ok(CliOutcome::Capture(run_capture(args)?)),
        Command::Focus(args) => Ok(CliOutcome::Capture(run_focus(args)?)),
        Command::Login(args) => Ok(CliOutcome::Output(run_login(args)?)),
        Command::Inbox(args) => Ok(CliOutcome::Output(run_inbox(args)?)),
        Command::Ls(args) => Ok(CliOutcome::Output(run_ls(args)?)),
        Command::Done(args) => Ok(CliOutcome::Output(run_done(args)?)),
    }
}

/// Executes a `capture` or `focus` [`Cli`] command and returns its [`CaptureOutcome`].
pub fn execute_with_outcome(cli: Cli) -> Result<CaptureOutcome, CliError> {
    match execute_cli(cli)? {
        CliOutcome::Capture(outcome) => Ok(outcome),
        CliOutcome::Output(_) => Err(CliError::InvalidArgument(
            "expected capture/focus command; use execute_cli for REST API commands".to_string(),
        )),
    }
}

/// Executes a parsed [`Cli`] command.
pub fn execute(cli: Cli) -> Result<(), CliError> {
    let _ = execute_cli(cli)?;
    Ok(())
}
