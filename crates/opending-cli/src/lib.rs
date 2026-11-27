//! Companion CLI library for OpenDing (`opending capture`).

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Environment variable overriding the default local IPC socket/pipe path.
pub const IPC_SOCKET_ENV: &str = "OPENDING_IPC_SOCKET";

const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);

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
    /// Summon OpenDing Quick Entry with optional prefilled task fields.
    Capture(CaptureArgs),
}

/// Arguments for `opending capture`.
#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// Initial task title to prefill in Quick Entry.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,

    /// Initial Markdown notes to prefill in Quick Entry.
    #[arg(long, value_name = "NOTES")]
    pub notes: Option<String>,

    /// Source URL to attach to the captured task.
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,

    /// Override the local desktop IPC socket or named pipe path.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
}

/// Optional Quick Entry prefill payload transmitted over local IPC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturePrefill {
    /// Initial task title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Initial Markdown notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional source URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl CapturePrefill {
    /// Returns `true` when no prefill fields are set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.notes.is_none() && self.url.is_none()
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum IpcRequest {
    OpenQuickEntry {
        #[serde(skip_serializing_if = "Option::is_none")]
        prefill: Option<CapturePrefill>,
    },
}

#[derive(Debug, Deserialize)]
struct IpcResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

/// Errors returned by `opending` CLI commands.
#[derive(Debug, Error)]
pub enum CliError {
    /// Desktop daemon is not running or socket is unreachable.
    #[error(
        "could not connect to OpenDing desktop at {path} ({source})\nhint: start OpenDing Desktop first, or pass --socket / set {IPC_SOCKET_ENV}"
    )]
    DaemonUnavailable {
        /// Target IPC endpoint path.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },
    /// I/O error while exchanging IPC messages.
    #[error("IPC communication error: {0}")]
    Io(#[from] std::io::Error),
    /// Malformed JSON response from desktop daemon.
    #[error("invalid response from OpenDing desktop: {0}")]
    Protocol(String),
    /// Desktop daemon returned `{"ok":false,"error":"..."}`.
    #[error("OpenDing desktop rejected request: {0}")]
    DesktopRejected(String),
}

/// Resolves the target local IPC socket/pipe path for a CLI invocation.
#[must_use]
pub fn resolve_socket_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    resolve_default_socket_path(
        std::env::var_os(IPC_SOCKET_ENV),
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::var_os("TMPDIR"),
        std::env::var_os("USERNAME"),
    )
}

/// Pure default socket path resolver matching `opending-desktop`.
#[must_use]
pub fn resolve_default_socket_path(
    override_env: Option<OsString>,
    xdg_runtime_dir: Option<OsString>,
    tmpdir: Option<OsString>,
    username: Option<OsString>,
) -> PathBuf {
    if let Some(custom) = override_env
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    #[cfg(unix)]
    {
        let _ = username;
        if let Some(runtime_dir) = xdg_runtime_dir
            && !runtime_dir.is_empty()
        {
            return PathBuf::from(runtime_dir).join("opending-ipc.sock");
        }
        let uid = current_uid();
        let base = match tmpdir {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => PathBuf::from("/tmp"),
        };
        base.join(format!("opending-{uid}.sock"))
    }

    #[cfg(windows)]
    {
        let _ = (xdg_runtime_dir, tmpdir);
        let raw_user = username
            .and_then(|u| u.into_string().ok())
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        let sanitized: String = raw_user
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        PathBuf::from(format!(r"\\.\pipe\opending-ipc-{sanitized}"))
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `libc::geteuid()` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Sends an `open_quick_entry` IPC request to the running desktop daemon.
pub fn send_open_quick_entry(
    socket_path: &Path,
    prefill: Option<CapturePrefill>,
) -> Result<(), CliError> {
    let normalized = prefill.filter(|p| !p.is_empty());
    let req = IpcRequest::OpenQuickEntry {
        prefill: normalized,
    };
    let mut encoded = serde_json::to_string(&req)
        .map_err(|err| CliError::Protocol(format!("failed to serialize request: {err}")))?;
    encoded.push('\n');

    let response_line = send_raw_line(socket_path, &encoded)?;
    let response: IpcResponse = serde_json::from_str(response_line.trim())
        .map_err(|err| CliError::Protocol(format!("{err} (raw: {response_line:?})")))?;

    if response.ok {
        Ok(())
    } else {
        Err(CliError::DesktopRejected(
            response
                .error
                .unwrap_or_else(|| "unknown desktop error".to_string()),
        ))
    }
}

/// Executes a parsed [`Cli`] command.
pub fn execute(cli: Cli) -> Result<(), CliError> {
    match cli.command {
        Command::Capture(args) => {
            let socket_path = resolve_socket_path(args.socket.as_deref());
            let prefill = CapturePrefill {
                title: args.title,
                notes: args.notes,
                url: args.url,
            };
            send_open_quick_entry(&socket_path, Some(prefill))
        }
    }
}

#[cfg(unix)]
fn send_raw_line(socket_path: &Path, payload: &str) -> Result<String, CliError> {
    use std::os::unix::net::UnixStream;

    let mut stream =
        UnixStream::connect(socket_path).map_err(|source| CliError::DaemonUnavailable {
            path: socket_path.to_path_buf(),
            source,
        })?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

    stream.write_all(payload.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes = reader.read_line(&mut line)?;
    if bytes == 0 {
        return Err(CliError::Protocol(
            "desktop closed IPC connection without responding".to_string(),
        ));
    }
    Ok(line)
}

#[cfg(windows)]
fn send_raw_line(socket_path: &Path, payload: &str) -> Result<String, CliError> {
    use std::fs::OpenOptions;

    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(socket_path)
        .map_err(|source| CliError::DaemonUnavailable {
            path: socket_path.to_path_buf(),
            source,
        })?;
    pipe.write_all(payload.as_bytes())?;
    pipe.flush()?;

    let mut reader = BufReader::new(pipe);
    let mut line = String::new();
    let bytes = reader.read_line(&mut line)?;
    if bytes == 0 {
        return Err(CliError::Protocol(
            "desktop closed IPC pipe without responding".to_string(),
        ));
    }
    Ok(line)
}
