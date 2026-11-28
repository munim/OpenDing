//! Full `opending capture` and `opending focus` CLI implementation:
//! - `<10 ms` local Unix socket / Windows Named Pipe IPC (`open_quick_entry`, `quick_commit`, `focus_main`)
//! - Strict `http://`/`https://` URL scheme validation
//! - `--autostart` daemon launch (`opending-desktop --background`) with up to 3s socket readiness wait
//! - Offline-first `--quick` IPC commit with automatic HTTP capture fallback (`OPENDING_SERVER_URL` + `OPENDING_TOKEN`)

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Args;
use opending_core::parser::finalize_capture_tokens;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, OpId, ProcessingState, TagId,
    TaskId, Timestamp, UserId,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Environment variable overriding the default local IPC socket/pipe path.
pub const IPC_SOCKET_ENV: &str = "OPENDING_IPC_SOCKET";

/// Environment variable specifying the remote OpenDing server base URL for HTTP capture fallback.
pub const SERVER_URL_ENV: &str = "OPENDING_SERVER_URL";

/// Environment variable specifying a Personal Access Token (PAT) for HTTP capture fallback.
pub const TOKEN_ENV: &str = "OPENDING_TOKEN";

/// Environment variable overriding the desktop daemon binary spawned by `--autostart`.
pub const DESKTOP_BIN_ENV: &str = "OPENDING_DESKTOP_BIN";

/// Default desktop binary name spawned by `--autostart`.
pub const DEFAULT_DESKTOP_BIN: &str = "opending-desktop";

/// Default maximum time to wait for `--autostart` daemon IPC socket readiness.
pub const DEFAULT_AUTOSTART_TIMEOUT: Duration = Duration::from_secs(3);

/// Polling interval while waiting for `--autostart` IPC socket readiness.
const AUTOSTART_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Maximum accepted `--url` byte length.
const MAX_URL_LEN: usize = 2_048;

const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Arguments for `opending capture`.
#[derive(Debug, Clone, Default, Args)]
pub struct CaptureArgs {
    /// Capture and commit a task directly without opening the HUD (natural-language shorthand supported).
    #[arg(long, value_name = "TEXT")]
    pub quick: Option<String>,

    /// Initial task title (prefills Quick Entry HUD, or overrides title in `--quick` mode).
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,

    /// Initial Markdown notes to attach to the captured task.
    #[arg(long, value_name = "NOTES")]
    pub notes: Option<String>,

    /// Source URL (`http://` or `https://`) to attach to the captured task.
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,

    /// Keep task in Inbox during `--quick` capture even when dates or `@project` tokens appear.
    #[arg(long, default_value_t = false)]
    pub stay_in_inbox: bool,

    /// Focus and show the main OpenDing Desktop window instead of opening Quick Entry.
    #[arg(long, default_value_t = false)]
    pub focus: bool,

    /// Automatically start `opending-desktop --background` and wait up to 3s if the daemon is closed.
    #[arg(long, default_value_t = false)]
    pub autostart: bool,

    /// Override desktop daemon binary path used by `--autostart` (defaults to `OPENDING_DESKTOP_BIN` or `opending-desktop`).
    #[arg(long, value_name = "BIN")]
    pub desktop_bin: Option<PathBuf>,

    /// Remote OpenDing server URL for HTTP fallback when `--quick` runs while desktop daemon is closed (env: `OPENDING_SERVER_URL`).
    #[arg(long, value_name = "URL")]
    pub server_url: Option<String>,

    /// Personal Access Token (PAT) for HTTP fallback when `--quick` runs while desktop daemon is closed (env: `OPENDING_TOKEN`).
    #[arg(long, value_name = "PAT")]
    pub token: Option<String>,

    /// Override the local desktop IPC socket or named pipe path.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
}

/// Arguments for `opending focus`.
#[derive(Debug, Clone, Default, Args)]
pub struct FocusArgs {
    /// Automatically start `opending-desktop --background` and wait up to 3s if the daemon is closed.
    #[arg(long, default_value_t = false)]
    pub autostart: bool,

    /// Override desktop daemon binary path used by `--autostart`.
    #[arg(long, value_name = "BIN")]
    pub desktop_bin: Option<PathBuf>,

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

/// Payload for an offline `quick_commit` local IPC request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommitPayload {
    /// Natural-language shorthand capture input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Optional explicit title override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional Markdown notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional validated `http://`/`https://` source URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Keep task in Inbox regardless of parsed shorthand tokens.
    #[serde(default)]
    pub stay_in_inbox: bool,
}

/// Structured result returned by [`run_capture`] and [`send_quick_commit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// Quick Entry HUD opened over local IPC.
    HudOpened,
    /// Main desktop window focused over local IPC.
    MainFocused,
    /// Task committed straight to local SQLite WAL via desktop IPC.
    CommittedLocal {
        /// Created task UUID.
        task_id: String,
        /// Final task title.
        title: String,
    },
    /// Task committed via remote HTTP fallback (`POST /api/v1/sync/push`).
    CommittedRemote {
        /// Created task UUID.
        task_id: String,
        /// Final task title.
        title: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum IpcRequest {
    OpenQuickEntry {
        #[serde(skip_serializing_if = "Option::is_none")]
        prefill: Option<CapturePrefill>,
    },
    QuickCommit {
        #[serde(skip_serializing_if = "Option::is_none")]
        raw_text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        stay_in_inbox: bool,
    },
    FocusMain,
}

#[derive(Debug, Deserialize)]
struct IpcResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

/// Errors returned by `opending` CLI commands.
#[derive(Debug, Error)]
pub enum CliError {
    /// Desktop daemon is not running or socket is unreachable.
    #[error(
        "could not connect to OpenDing desktop at {path} ({source})\nhint: start OpenDing Desktop first, pass --autostart, or set --socket / {IPC_SOCKET_ENV}"
    )]
    DaemonUnavailable {
        /// Target IPC endpoint path.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Invalid CLI flag value (e.g. unsafe URL scheme).
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// Failed to spawn or wait for the desktop daemon with `--autostart`.
    #[error("failed to autostart OpenDing desktop ({binary}): {reason}")]
    AutostartFailed {
        /// Binary path attempted.
        binary: String,
        /// Failure detail.
        reason: String,
    },
    /// Remote HTTP capture fallback failed.
    #[error("HTTP capture fallback failed: {0}")]
    HttpFallback(String),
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

/// Validates that an external URL uses strictly `http://` or `https://` and stays within bounds.
pub fn validate_safe_url(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidArgument("URL cannot be empty".to_string()));
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(CliError::InvalidArgument(format!(
            "URL exceeds maximum length of {MAX_URL_LEN} bytes"
        )));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| CliError::InvalidArgument(format!("invalid URL '{trimmed}': {err}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(CliError::InvalidArgument(format!(
            "unsupported URL scheme '{scheme}': only http:// and https:// are allowed"
        ))),
    }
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

/// Resolves the desktop daemon binary path for `--autostart`.
#[must_use]
pub fn resolve_desktop_binary(explicit: Option<&Path>) -> PathBuf {
    if let Some(bin) = explicit {
        return bin.to_path_buf();
    }
    if let Some(env_bin) = std::env::var_os(DESKTOP_BIN_ENV)
        && !env_bin.is_empty()
    {
        return PathBuf::from(env_bin);
    }
    PathBuf::from(DEFAULT_DESKTOP_BIN)
}

/// Spawns `<desktop_bin> --background` (propagating `OPENDING_IPC_SOCKET`) and waits up to
/// `timeout` for the IPC socket/pipe to become connectable.
pub fn autostart_and_wait(
    desktop_bin: &Path,
    socket_path: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let bin_display = desktop_bin.display().to_string();
    let mut cmd = ProcessCommand::new(desktop_bin);
    cmd.arg("--background")
        .env(IPC_SOCKET_ENV, socket_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let _child = cmd.spawn().map_err(|err| CliError::AutostartFailed {
        binary: bin_display.clone(),
        reason: err.to_string(),
    })?;

    let deadline = Instant::now() + timeout;
    loop {
        if is_socket_ready(socket_path) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(CliError::AutostartFailed {
                binary: bin_display,
                reason: format!(
                    "IPC socket at {} did not become ready within {}ms",
                    socket_path.display(),
                    timeout.as_millis()
                ),
            });
        }
        thread::sleep(AUTOSTART_POLL_INTERVAL);
    }
}

#[cfg(unix)]
fn is_socket_ready(socket_path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket_path).is_ok()
}

#[cfg(windows)]
fn is_socket_ready(socket_path: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(socket_path)
        .is_ok()
}

/// Sends an `open_quick_entry` IPC request to the running desktop daemon.
pub fn send_open_quick_entry(
    socket_path: &Path,
    prefill: Option<CapturePrefill>,
) -> Result<(), CliError> {
    let normalized = match prefill {
        Some(mut pf) => {
            if let Some(ref raw_url) = pf.url {
                pf.url = Some(validate_safe_url(raw_url)?);
            }
            (!pf.is_empty()).then_some(pf)
        }
        None => None,
    };
    let req = IpcRequest::OpenQuickEntry {
        prefill: normalized,
    };
    let _ = send_ipc_request(socket_path, &req)?;
    Ok(())
}

/// Sends a `quick_commit` IPC request for offline SQLite WAL capture (`<10 ms`).
pub fn send_quick_commit(
    socket_path: &Path,
    payload: QuickCommitPayload,
) -> Result<(String, String), CliError> {
    let source_url = match payload.source_url.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(validate_safe_url(raw)?),
        _ => None,
    };
    let req = IpcRequest::QuickCommit {
        raw_text: payload.raw_text,
        title: payload.title,
        notes: payload.notes,
        source_url,
        stay_in_inbox: payload.stay_in_inbox,
    };
    let resp = send_ipc_request(socket_path, &req)?;
    let task_id = resp
        .task_id
        .ok_or_else(|| CliError::Protocol("quick_commit response missing task_id".to_string()))?;
    let title = resp.title.unwrap_or_default();
    Ok((task_id, title))
}

/// Sends a `focus_main` IPC request to show and focus the main OpenDing Desktop window.
pub fn send_focus_main(socket_path: &Path) -> Result<(), CliError> {
    let _ = send_ipc_request(socket_path, &IpcRequest::FocusMain)?;
    Ok(())
}

/// Executes `opending focus`.
pub fn run_focus(args: FocusArgs) -> Result<CaptureOutcome, CliError> {
    let socket_path = resolve_socket_path(args.socket.as_deref());
    match send_focus_main(&socket_path) {
        Ok(()) => Ok(CaptureOutcome::MainFocused),
        Err(CliError::DaemonUnavailable { .. }) if args.autostart => {
            let desktop_bin = resolve_desktop_binary(args.desktop_bin.as_deref());
            autostart_and_wait(&desktop_bin, &socket_path, DEFAULT_AUTOSTART_TIMEOUT)?;
            send_focus_main(&socket_path)?;
            Ok(CaptureOutcome::MainFocused)
        }
        Err(err) => Err(err),
    }
}

/// Executes `opending capture` with full support for HUD prefill, `--quick`, `--focus`,
/// `--autostart`, and HTTP PAT fallback.
pub fn run_capture(args: CaptureArgs) -> Result<CaptureOutcome, CliError> {
    let socket_path = resolve_socket_path(args.socket.as_deref());

    if args.focus {
        return run_focus(FocusArgs {
            autostart: args.autostart,
            desktop_bin: args.desktop_bin,
            socket: Some(socket_path),
        });
    }

    let validated_url = match args.url.as_deref() {
        Some(raw) => Some(validate_safe_url(raw)?),
        None => None,
    };

    if let Some(raw_text) = args.quick {
        let trimmed = raw_text.trim().to_string();
        if trimmed.is_empty()
            && args
                .title
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(CliError::InvalidArgument(
                "--quick text cannot be empty".to_string(),
            ));
        }

        let payload = QuickCommitPayload {
            raw_text: Some(trimmed),
            title: args.title,
            notes: args.notes,
            source_url: validated_url,
            stay_in_inbox: args.stay_in_inbox,
        };

        match send_quick_commit(&socket_path, payload.clone()) {
            Ok((task_id, title)) => return Ok(CaptureOutcome::CommittedLocal { task_id, title }),
            Err(CliError::DaemonUnavailable { .. }) if args.autostart => {
                let desktop_bin = resolve_desktop_binary(args.desktop_bin.as_deref());
                autostart_and_wait(&desktop_bin, &socket_path, DEFAULT_AUTOSTART_TIMEOUT)?;
                let (task_id, title) = send_quick_commit(&socket_path, payload)?;
                return Ok(CaptureOutcome::CommittedLocal { task_id, title });
            }
            Err(daemon_err @ CliError::DaemonUnavailable { .. }) => {
                let server_url = args
                    .server_url
                    .or_else(|| std::env::var(SERVER_URL_ENV).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let token = args
                    .token
                    .or_else(|| std::env::var(TOKEN_ENV).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let (Some(server_url), Some(token)) = (server_url, token) {
                    let (task_id, title) = http_quick_commit(&server_url, &token, &payload)?;
                    return Ok(CaptureOutcome::CommittedRemote { task_id, title });
                }
                return Err(daemon_err);
            }
            Err(err) => return Err(err),
        }
    }

    let prefill = CapturePrefill {
        title: args.title,
        notes: args.notes,
        url: validated_url,
    };

    match send_open_quick_entry(&socket_path, Some(prefill.clone())) {
        Ok(()) => Ok(CaptureOutcome::HudOpened),
        Err(CliError::DaemonUnavailable { .. }) if args.autostart => {
            let desktop_bin = resolve_desktop_binary(args.desktop_bin.as_deref());
            autostart_and_wait(&desktop_bin, &socket_path, DEFAULT_AUTOSTART_TIMEOUT)?;
            send_open_quick_entry(&socket_path, Some(prefill))?;
            Ok(CaptureOutcome::HudOpened)
        }
        Err(err) => Err(err),
    }
}

#[derive(Debug, Deserialize)]
struct AuthMeResponse {
    id: UserId,
    #[serde(default)]
    actor_type: Option<ActorType>,
}

#[derive(Debug, Serialize)]
struct SyncPushBody {
    protocol_version: u32,
    device_id: String,
    ops: Vec<OpEnvelope>,
}

#[derive(Debug, Deserialize)]
struct SyncPushRejected {
    code: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct SyncPushResp {
    #[serde(default)]
    rejected: Vec<SyncPushRejected>,
}

/// HTTP capture fallback using PAT authentication against `GET /api/v1/auth/me` and
/// `POST /api/v1/sync/push` when the desktop daemon is closed.
pub fn http_quick_commit(
    server_url: &str,
    token: &str,
    payload: &QuickCommitPayload,
) -> Result<(String, String), CliError> {
    let base = validate_safe_url(server_url)?;
    let base_trimmed = base.trim_end_matches('/');

    let client = reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|err| CliError::HttpFallback(format!("failed to create HTTP client: {err}")))?;

    let me_url = format!("{base_trimmed}/api/v1/auth/me");
    let me_resp = client
        .get(&me_url)
        .bearer_auth(token)
        .send()
        .map_err(|err| CliError::HttpFallback(format!("GET {me_url} failed: {err}")))?;
    if !me_resp.status().is_success() {
        return Err(CliError::HttpFallback(format!(
            "GET {me_url} returned HTTP {}",
            me_resp.status()
        )));
    }
    let me: AuthMeResponse = me_resp
        .json()
        .map_err(|err| CliError::HttpFallback(format!("invalid /api/v1/auth/me JSON: {err}")))?;

    let today = current_utc_date();
    let parsed = payload
        .raw_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| finalize_capture_tokens(raw, today, &[]));

    let title = if let Some(explicit) = payload
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        explicit.to_string()
    } else if let Some(ref p) = parsed {
        let cleaned = p.clean_title.trim();
        if !cleaned.is_empty() {
            cleaned.to_string()
        } else {
            payload.raw_text.clone().unwrap_or_default()
        }
    } else {
        return Err(CliError::InvalidArgument(
            "quick capture requires non-empty text or title".to_string(),
        ));
    };

    let actor_id = ActorId::from_uuid(me.id.as_uuid());
    let actor_type = me.actor_type.unwrap_or(ActorType::Human);
    let now_ms = now_timestamp();
    let mut seq = 1u64;
    let mut ops = Vec::new();
    let mut tag_ids = Vec::new();

    if let Some(ref p) = parsed {
        for tag_name in &p.tags {
            let tag_id = TagId::new();
            ops.push(OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: OpId::new(),
                actor_id,
                actor_type,
                timestamp_ms: now_ms,
                client_seq: seq,
                action: DomainAction::UpsertTag {
                    tag_id,
                    name: tag_name.clone(),
                    parent_id: None,
                    shortcut_slot: None,
                },
            });
            seq += 1;
            tag_ids.push(tag_id);
        }
    }

    let task_id = TaskId::new();
    ops.push(OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id,
        actor_type,
        timestamp_ms: now_ms,
        client_seq: seq,
        action: DomainAction::CreateTask {
            task_id,
            title: title.clone(),
            notes: payload.notes.clone().unwrap_or_default(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: parsed.as_ref().and_then(|p| p.deadline),
            effort_minutes: parsed.as_ref().and_then(|p| p.effort_minutes),
            assignee_id: None,
            source_url: payload.source_url.clone(),
            tag_ids,
        },
    });
    seq += 1;

    if !payload.stay_in_inbox
        && let Some(when) = parsed.as_ref().and_then(|p| p.when.as_ref())
    {
        ops.push(OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id,
            actor_type,
            timestamp_ms: now_ms,
            client_seq: seq,
            action: DomainAction::AssignPersonalPlan {
                user_id: me.id,
                task_id,
                planning: when.planning,
                evening_intent: when.evening_intent,
                today_order: FieldPatch::Unchanged,
            },
        });
    }

    let push_url = format!("{base_trimmed}/api/v1/sync/push");
    let push_resp = client
        .post(&push_url)
        .bearer_auth(token)
        .json(&SyncPushBody {
            protocol_version: PROTOCOL_VERSION,
            device_id: "opending-cli".to_string(),
            ops,
        })
        .send()
        .map_err(|err| CliError::HttpFallback(format!("POST {push_url} failed: {err}")))?;

    if !push_resp.status().is_success() {
        return Err(CliError::HttpFallback(format!(
            "POST {push_url} returned HTTP {}",
            push_resp.status()
        )));
    }

    let body: SyncPushResp = push_resp
        .json()
        .map_err(|err| CliError::HttpFallback(format!("invalid /api/v1/sync/push JSON: {err}")))?;
    if let Some(first_rej) = body.rejected.first() {
        return Err(CliError::HttpFallback(format!(
            "server rejected capture ({}): {}",
            first_rej.code, first_rej.reason
        )));
    }

    Ok((task_id.to_string(), title))
}

fn current_utc_date() -> CalendarDate {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Howard Hinnant's civil-from-days algorithm (UTC).
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    CalendarDate::new(year, m, d).unwrap_or_else(|_| CalendarDate::new(2026, 1, 1).unwrap())
}

fn now_timestamp() -> Timestamp {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    Timestamp::from_millis(ms)
}

fn send_ipc_request(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, CliError> {
    let mut encoded = serde_json::to_string(req)
        .map_err(|err| CliError::Protocol(format!("failed to serialize request: {err}")))?;
    encoded.push('\n');

    let response_line = send_raw_line(socket_path, &encoded)?;
    let response: IpcResponse = serde_json::from_str(response_line.trim())
        .map_err(|err| CliError::Protocol(format!("{err} (raw: {response_line:?})")))?;

    if response.ok {
        Ok(response)
    } else {
        Err(CliError::DesktopRejected(
            response
                .error
                .unwrap_or_else(|| "unknown desktop error".to_string()),
        ))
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

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::{Cli, Command};

    #[test]
    fn cli_arg_parsing_covers_quick_context_autostart_and_focus() {
        let parsed = Cli::try_parse_from([
            "opending",
            "capture",
            "--quick",
            "Buy milk tomorrow #home",
            "--url",
            "https://shop.example.com",
            "--title",
            "Milk run",
            "--notes",
            "2% organic",
            "--stay-in-inbox",
            "--autostart",
        ])
        .unwrap();

        match parsed.command {
            Command::Capture(args) => {
                assert_eq!(args.quick.as_deref(), Some("Buy milk tomorrow #home"));
                assert_eq!(args.url.as_deref(), Some("https://shop.example.com"));
                assert_eq!(args.title.as_deref(), Some("Milk run"));
                assert_eq!(args.notes.as_deref(), Some("2% organic"));
                assert!(args.stay_in_inbox);
                assert!(args.autostart);
                assert!(!args.focus);
            }
            other => panic!("expected Capture command, got {other:?}"),
        }

        let focus_sub = Cli::try_parse_from(["opending", "focus", "--autostart"]).unwrap();
        match focus_sub.command {
            Command::Focus(args) => assert!(args.autostart),
            other => panic!("expected Focus command, got {other:?}"),
        }

        let capture_focus = Cli::try_parse_from(["opending", "capture", "--focus"]).unwrap();
        match capture_focus.command {
            Command::Capture(args) => assert!(args.focus),
            other => panic!("expected Capture --focus, got {other:?}"),
        }
    }

    #[test]
    fn url_validation_rejects_unsafe_schemes() {
        assert_eq!(
            validate_safe_url("https://opending.dev/capture").unwrap(),
            "https://opending.dev/capture"
        );
        assert!(validate_safe_url("http://127.0.0.1:8080/x").is_ok());
        assert!(matches!(
            validate_safe_url("javascript:alert(1)"),
            Err(CliError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_safe_url("file:///etc/passwd"),
            Err(CliError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_safe_url("not a url"),
            Err(CliError::InvalidArgument(_))
        ));
    }
}
