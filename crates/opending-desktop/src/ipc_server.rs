//! Expanded async local IPC server extending [`crate::ipc`] with:
//! - `open_quick_entry { prefill }` (100% wire-compatible with [`crate::ipc::IpcRequest`])
//! - `quick_commit { raw_text, title, notes, source_url, stay_in_inbox }` (`<10 ms` offline SQLite commit)
//! - `focus_main` (shows and focuses the `main` desktop window)

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use opending_core::parser::{ProjectRef, finalize_capture_tokens};
use opending_core::reducer::ActionContext;
use opending_core::{
    ActionMetadata, ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, OpId,
    ProcessingState, StoragePort, StorageTransaction, TagId, TaskId, TaskParent,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use url::Url;

use crate::DesktopState;
use crate::hud;
use crate::ipc::{IpcError, QuickEntryPrefill};
use crate::storage::SqliteStorage;
use crate::storage::sqlite::{current_utc_date, now_timestamp};
use crate::sync_worker::{StateChangeSource, StateChangedEvent};
use crate::tray;

/// Maximum accepted single-line IPC message size (64 KiB).
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

/// Maximum accepted `source_url` byte length.
const MAX_SOURCE_URL_LEN: usize = 2_048;

/// Maximum duration to wait for a client to send a complete request line.
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum duration to wait for writing and flushing a response line.
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Payload for an offline `quick_commit` IPC request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommitRequest {
    /// Natural-language shorthand capture input (e.g. `"Buy milk tomorrow #home ~15m"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Optional explicit task title (overrides parsed clean title if provided).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional Markdown notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional sanitized `http://` or `https://` source URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// When `true`, keeps the task in Inbox even if `@project` or a schedule date was parsed.
    #[serde(default)]
    pub stay_in_inbox: bool,
}

/// Structured result of a successful [`execute_quick_commit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommitOutcome {
    /// Newly created task UUID string.
    pub task_id: String,
    /// Final persisted task title.
    pub title: String,
}

/// Expanded newline-delimited JSON request envelope accepted by [`spawn_expanded_ipc_server`].
///
/// Backwards-compatible with [`crate::ipc::IpcRequest::OpenQuickEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ExpandedIpcRequest {
    /// Summons the pre-warmed Quick Entry HUD overlay with optional prefill data.
    OpenQuickEntry {
        /// Optional prefill payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefill: Option<QuickEntryPrefill>,
    },
    /// Parses natural-language shorthand and commits a task straight to local SQLite WAL.
    QuickCommit {
        /// Natural-language shorthand text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_text: Option<String>,
        /// Optional explicit task title override.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Optional Markdown notes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        /// Optional `http://` or `https://` source URL.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        /// Keep task in Inbox regardless of parsed `@project` / date shorthand.
        #[serde(default)]
        stay_in_inbox: bool,
    },
    /// Restores, shows, and focuses the `main` desktop window.
    FocusMain,
}

/// Expanded newline-delimited JSON response returned by [`spawn_expanded_ipc_server`].
///
/// Wire-compatible with [`crate::ipc::IpcResponse`]: `task_id` and `title` are omitted when `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpandedIpcResponse {
    /// Whether the request succeeded.
    pub ok: bool,
    /// Optional human-readable error message when `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Newly created task ID for `quick_commit` responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Final persisted task title for `quick_commit` responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl ExpandedIpcResponse {
    /// Constructs a successful `{"ok":true}` response.
    #[must_use]
    pub const fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            task_id: None,
            title: None,
        }
    }

    /// Constructs a successful `quick_commit` response carrying `task_id` and `title`.
    #[must_use]
    pub fn committed(task_id: String, title: String) -> Self {
        Self {
            ok: true,
            error: None,
            task_id: Some(task_id),
            title: Some(title),
        }
    }

    /// Constructs a failure `{"ok":false,"error":"..."}` response.
    #[must_use]
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            task_id: None,
            title: None,
        }
    }
}

/// Async handler invoked for each validated [`ExpandedIpcRequest`].
pub type ExpandedIpcHandler = Arc<
    dyn Fn(ExpandedIpcRequest) -> Pin<Box<dyn Future<Output = ExpandedIpcResponse> + Send>>
        + Send
        + Sync,
>;

/// Validates that an optional external URL uses only `http://` or `https://` and stays bounded.
pub fn validate_safe_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty".to_string());
    }
    if trimmed.len() > MAX_SOURCE_URL_LEN {
        return Err(format!(
            "URL exceeds maximum length of {MAX_SOURCE_URL_LEN} bytes"
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| format!("invalid URL '{trimmed}': {err}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(format!(
            "unsupported URL scheme '{scheme}': only http:// and https:// are allowed"
        )),
    }
}

/// Parses natural-language shorthand via [`finalize_capture_tokens`], commits the resulting task
/// directly into local SQLite WAL, and invokes `on_local_mutation` to wake background sync.
pub async fn execute_quick_commit<F>(
    storage: &SqliteStorage,
    request: QuickCommitRequest,
    today: Option<CalendarDate>,
    on_local_mutation: F,
) -> Result<QuickCommitOutcome, String>
where
    F: Fn(&StateChangedEvent),
{
    let sanitized_url = match request.source_url.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => Some(validate_safe_url(raw)?),
        _ => None,
    };

    let today_date = today.unwrap_or_else(current_utc_date);
    let user_id = storage
        .ensure_user_id(None)
        .await
        .map_err(|err| err.to_string())?;
    let actor_id = ActorId::from_uuid(user_id.as_uuid());

    // Load active projects & existing tags once from local SQLite for parser resolution.
    let (known_projects, existing_tags) = {
        let tx = storage.begin().await.map_err(|err| err.to_string())?;
        let projects = tx
            .list_projects()
            .await
            .map_err(|err| err.to_string())?
            .into_iter()
            .filter(|p| p.trashed_at.is_none() && p.logged_at.is_none())
            .map(|p| ProjectRef {
                id: p.id,
                title: p.title,
            })
            .collect::<Vec<_>>();
        let tags = tx.list_tags().await.map_err(|err| err.to_string())?;
        (projects, tags)
    };

    let raw_input = request
        .raw_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let parsed = raw_input.map(|raw| finalize_capture_tokens(raw, today_date, &known_projects));

    let final_title = if let Some(t) = explicit_title {
        t.to_string()
    } else if let Some(ref p) = parsed {
        let cleaned = p.clean_title.trim();
        if !cleaned.is_empty() {
            cleaned.to_string()
        } else {
            raw_input.unwrap_or_default().to_string()
        }
    } else {
        return Err("quick_commit requires non-empty raw_text or title".to_string());
    };

    if final_title.trim().is_empty() {
        return Err("task title cannot be empty".to_string());
    }

    // Resolve or create extracted tags.
    let mut tag_ids: Vec<TagId> = Vec::new();
    let mut affected_ids: Vec<String> = Vec::new();

    if let Some(ref p) = parsed {
        for tag_name in &p.tags {
            if let Some(existing) = existing_tags
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(tag_name))
            {
                if !tag_ids.contains(&existing.id) {
                    tag_ids.push(existing.id);
                }
            } else {
                let tag_id = TagId::new();
                let meta = ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: now_timestamp(),
                };
                let res = storage
                    .dispatch_local_action(
                        DomainAction::UpsertTag {
                            tag_id,
                            name: tag_name.clone(),
                            parent_id: None,
                            shortcut_slot: None,
                        },
                        meta,
                        ActionContext {
                            today: Some(today_date),
                            ..ActionContext::default()
                        },
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                affected_ids.extend(res.affected_ids);
                tag_ids.push(tag_id);
            }
        }
    }

    let (processing, parent) = if request.stay_in_inbox {
        (ProcessingState::Inbox, None)
    } else if let Some(project_id) = parsed.as_ref().and_then(|p| p.project_id) {
        (
            ProcessingState::Processed,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
        )
    } else {
        (ProcessingState::Inbox, None)
    };

    let task_id = TaskId::new();
    let create_meta = ActionMetadata {
        op_id: OpId::new(),
        actor_id,
        actor_type: ActorType::Human,
        timestamp_ms: now_timestamp(),
    };

    let create_result = storage
        .dispatch_local_action(
            DomainAction::CreateTask {
                task_id,
                title: final_title.clone(),
                notes: request.notes.unwrap_or_default(),
                processing,
                parent,
                deadline: parsed.as_ref().and_then(|p| p.deadline),
                effort_minutes: parsed.as_ref().and_then(|p| p.effort_minutes),
                assignee_id: None,
                source_url: sanitized_url,
                tag_ids,
            },
            create_meta,
            ActionContext {
                today: Some(today_date),
                ..ActionContext::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;

    let mut last_op_id = Some(create_result.op.meta.op_id);
    affected_ids.extend(create_result.affected_ids);

    // Apply parsed natural-language schedule (`when`) unless `stay_in_inbox` is requested.
    if !request.stay_in_inbox
        && let Some(when) = parsed.as_ref().and_then(|p| p.when.as_ref())
    {
        let plan_meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: now_timestamp(),
        };
        let plan_res = storage
            .dispatch_local_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: when.planning,
                    evening_intent: when.evening_intent,
                    today_order: FieldPatch::Unchanged,
                },
                plan_meta,
                ActionContext {
                    today: Some(today_date),
                    ..ActionContext::default()
                },
            )
            .await
            .map_err(|err| err.to_string())?;
        last_op_id = Some(plan_res.op.meta.op_id);
        affected_ids.extend(plan_res.affected_ids);
    }

    let cursor = storage.get_sync_meta().await.map(|m| m.cursor).unwrap_or(0);
    on_local_mutation(&StateChangedEvent {
        source: StateChangeSource::Local,
        op_id: last_op_id,
        affected_ids,
        cursor,
        timestamp_ms: now_timestamp(),
    });

    Ok(QuickCommitOutcome {
        task_id: task_id.to_string(),
        title: final_title,
    })
}

/// Builds the production desktop [`ExpandedIpcHandler`] bound to a live Tauri [`AppHandle`].
#[must_use]
pub fn build_desktop_ipc_handler(app_handle: AppHandle) -> ExpandedIpcHandler {
    Arc::new(move |req: ExpandedIpcRequest| {
        let app = app_handle.clone();
        Box::pin(async move {
            match req {
                ExpandedIpcRequest::OpenQuickEntry { prefill } => {
                    if let Some(ref pf) = prefill
                        && let Some(ref raw_url) = pf.url
                        && !raw_url.trim().is_empty()
                        && let Err(err) = validate_safe_url(raw_url)
                    {
                        return ExpandedIpcResponse::err(err);
                    }
                    match hud::show_quick_entry_on_main_thread(&app, prefill) {
                        Ok(()) => ExpandedIpcResponse::ok(),
                        Err(err) => ExpandedIpcResponse::err(err),
                    }
                }
                ExpandedIpcRequest::QuickCommit {
                    raw_text,
                    title,
                    notes,
                    source_url,
                    stay_in_inbox,
                } => {
                    let Some(state) = app.try_state::<DesktopState>() else {
                        return ExpandedIpcResponse::err("desktop state unavailable");
                    };
                    let req_payload = QuickCommitRequest {
                        raw_text,
                        title,
                        notes,
                        source_url,
                        stay_in_inbox,
                    };
                    match execute_quick_commit(state.storage(), req_payload, None, |event| {
                        state.notify_local_mutation(event);
                    })
                    .await
                    {
                        Ok(outcome) => {
                            ExpandedIpcResponse::committed(outcome.task_id, outcome.title)
                        }
                        Err(err) => ExpandedIpcResponse::err(err),
                    }
                }
                ExpandedIpcRequest::FocusMain => focus_main_window_on_main_thread(&app),
            }
        })
    })
}

fn focus_main_window_on_main_thread(app: &AppHandle) -> ExpandedIpcResponse {
    let app_clone = app.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    if let Err(err) = app.run_on_main_thread(move || {
        tray::show_main_window(&app_clone);
        let _ = tx.send(Ok(()));
    }) {
        return ExpandedIpcResponse::err(format!("failed to dispatch focus_main: {err}"));
    }
    match rx.recv() {
        Ok(Ok(())) => ExpandedIpcResponse::ok(),
        Ok(Err(err)) => ExpandedIpcResponse::err(err),
        Err(err) => ExpandedIpcResponse::err(format!("focus_main channel closed: {err}")),
    }
}

/// Running expanded local IPC server handle. Cleans up Unix sockets cleanly on shutdown/drop.
pub struct ExpandedIpcServerHandle {
    socket_path: PathBuf,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl fmt::Debug for ExpandedIpcServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpandedIpcServerHandle")
            .field("socket_path", &self.socket_path)
            .finish_non_exhaustive()
    }
}

impl ExpandedIpcServerHandle {
    /// Returns the bound local IPC socket/pipe path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Gracefully stops the IPC server and removes the Unix socket file.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        cleanup_socket_file(&self.socket_path);
    }
}

impl Drop for ExpandedIpcServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        cleanup_socket_file(&self.socket_path);
    }
}

fn cleanup_socket_file(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            use std::os::unix::fs::FileTypeExt;
            if meta.file_type().is_socket() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Spawns the expanded async local IPC server on `socket_path` (`0600` Unix socket on Unix,
/// Named Pipe on Windows).
pub fn spawn_expanded_ipc_server(
    socket_path: PathBuf,
    handler: ExpandedIpcHandler,
) -> Result<ExpandedIpcServerHandle, IpcError> {
    #[cfg(unix)]
    {
        spawn_unix_server(socket_path, handler)
    }

    #[cfg(windows)]
    {
        spawn_windows_server(socket_path, handler)
    }
}

#[cfg(unix)]
struct StagingDirGuard {
    dir: PathBuf,
    sock: PathBuf,
}

#[cfg(unix)]
impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[cfg(unix)]
fn ensure_replaceable_socket_path(socket_path: &Path) -> Result<(), IpcError> {
    use std::os::unix::fs::FileTypeExt;

    if let Ok(meta) = std::fs::symlink_metadata(socket_path)
        && !meta.file_type().is_socket()
    {
        return Err(IpcError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "refusing to replace non-socket path at {}",
                socket_path.display()
            ),
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn spawn_unix_server(
    socket_path: PathBuf,
    handler: ExpandedIpcHandler,
) -> Result<ExpandedIpcServerHandle, IpcError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use tokio::net::UnixListener;

    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    ensure_replaceable_socket_path(&socket_path)?;

    let short_id = &uuid::Uuid::now_v7().simple().to_string()[..10];
    let staging_dir = parent.join(format!("odx-{short_id}"));
    let staging_sock = staging_dir.join("s");

    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging_dir)?;
    let _staging_guard = StagingDirGuard {
        dir: staging_dir.clone(),
        sock: staging_sock.clone(),
    };

    let dir_mode = std::fs::symlink_metadata(&staging_dir)?
        .permissions()
        .mode()
        & 0o777;
    if dir_mode & 0o077 != 0 {
        return Err(IpcError::InvalidSocketPermissions {
            path: staging_dir,
            mode: dir_mode,
        });
    }

    let listener = UnixListener::bind(&staging_sock)?;
    std::fs::set_permissions(&staging_sock, std::fs::Permissions::from_mode(0o600))?;
    let actual_mode = std::fs::symlink_metadata(&staging_sock)?
        .permissions()
        .mode()
        & 0o777;
    if actual_mode != 0o600 {
        return Err(IpcError::InvalidSocketPermissions {
            path: staging_sock,
            mode: actual_mode,
        });
    }

    ensure_replaceable_socket_path(&socket_path)?;
    std::fs::rename(&staging_sock, &socket_path)?;
    drop(_staging_guard);

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _addr)) => {
                            let handler = Arc::clone(&handler);
                            tokio::spawn(async move {
                                let _ = handle_stream(stream, handler).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    });

    Ok(ExpandedIpcServerHandle {
        socket_path,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

#[cfg(windows)]
fn spawn_windows_server(
    socket_path: PathBuf,
    handler: ExpandedIpcHandler,
) -> Result<ExpandedIpcServerHandle, IpcError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let pipe_name = socket_path.to_string_lossy().into_owned();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&pipe_name)?;

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                connected = server.connect() => {
                    if connected.is_err() {
                        break;
                    }
                    let connected_pipe = server;
                    match ServerOptions::new().create(&pipe_name) {
                        Ok(next) => server = next,
                        Err(_) => {
                            let _ = handle_stream(connected_pipe, Arc::clone(&handler)).await;
                            break;
                        }
                    }
                    let handler = Arc::clone(&handler);
                    tokio::spawn(async move {
                        let _ = handle_stream(connected_pipe, handler).await;
                    });
                }
            }
        }
    });

    Ok(ExpandedIpcServerHandle {
        socket_path,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

async fn handle_stream<S>(stream: S, handler: ExpandedIpcHandler) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut limited = tokio::io::AsyncReadExt::take(reader, (MAX_IPC_LINE_BYTES + 1) as u64);
    let mut buf_reader = BufReader::new(&mut limited);
    let mut line = String::new();
    let bytes = tokio::time::timeout(IPC_READ_TIMEOUT, buf_reader.read_line(&mut line))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC read timed out"))??;

    let response = if bytes == 0 {
        ExpandedIpcResponse::err("empty IPC request")
    } else if bytes > MAX_IPC_LINE_BYTES {
        ExpandedIpcResponse::err("IPC request exceeds maximum size limit")
    } else {
        match serde_json::from_str::<ExpandedIpcRequest>(line.trim()) {
            Ok(req) => handler(req).await,
            Err(err) => ExpandedIpcResponse::err(format!("invalid IPC JSON request: {err}")),
        }
    };

    let mut encoded = serde_json::to_string(&response)
        .unwrap_or_else(|_| r#"{"ok":false,"error":"failed to serialize response"}"#.to_string());
    encoded.push('\n');
    tokio::time::timeout(IPC_WRITE_TIMEOUT, async {
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC write timed out"))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use opending_core::{PlanningBucket, ProjectId};

    use super::*;
    use crate::ipc::{IpcRequest, IpcResponse};

    #[test]
    fn protocol_is_backwards_compatible_with_legacy_ipc_messages() {
        let legacy_json = serde_json::to_string(&IpcRequest::OpenQuickEntry {
            prefill: Some(QuickEntryPrefill {
                title: Some("Legacy capture".to_string()),
                notes: None,
                url: Some("https://opending.dev".to_string()),
            }),
        })
        .unwrap();
        let decoded: ExpandedIpcRequest = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(
            decoded,
            ExpandedIpcRequest::OpenQuickEntry {
                prefill: Some(QuickEntryPrefill {
                    title: Some("Legacy capture".to_string()),
                    notes: None,
                    url: Some("https://opending.dev".to_string()),
                }),
            }
        );

        // Simple ok response deserializes cleanly as legacy IpcResponse.
        let ok_json = serde_json::to_string(&ExpandedIpcResponse::ok()).unwrap();
        assert_eq!(ok_json, r#"{"ok":true}"#);
        let legacy_resp: IpcResponse = serde_json::from_str(&ok_json).unwrap();
        assert_eq!(legacy_resp, IpcResponse::ok());

        // FocusMain & QuickCommit roundtrip.
        let focus: ExpandedIpcRequest = serde_json::from_str(r#"{"cmd":"focus_main"}"#).unwrap();
        assert_eq!(focus, ExpandedIpcRequest::FocusMain);

        let qc: ExpandedIpcRequest = serde_json::from_str(
            r#"{"cmd":"quick_commit","raw_text":"Buy milk tomorrow #home","stay_in_inbox":false}"#,
        )
        .unwrap();
        assert!(matches!(qc, ExpandedIpcRequest::QuickCommit { .. }));
    }

    #[test]
    fn url_validation_allows_http_https_and_rejects_unsafe_schemes() {
        assert!(validate_safe_url("https://opending.dev/docs").is_ok());
        assert!(validate_safe_url("http://localhost:8080/test").is_ok());
        assert!(validate_safe_url("javascript:alert(1)").is_err());
        assert!(validate_safe_url("file:///etc/passwd").is_err());
        assert!(validate_safe_url("data:text/html,hi").is_err());
        assert!(validate_safe_url("").is_err());
    }

    #[tokio::test]
    async fn quick_commit_parses_shorthand_commits_to_sqlite_offline_and_notifies_sync() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        let today = CalendarDate::from_str("2026-11-28").unwrap();
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        // Create a project so `@Home` matching is also exercised.
        let project_id = ProjectId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateProject {
                    project_id,
                    title: "Home".to_string(),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: now_timestamp(),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        let notify_count = Arc::new(AtomicUsize::new(0));
        let notify_cb = Arc::clone(&notify_count);

        let started = Instant::now();
        let outcome = execute_quick_commit(
            &storage,
            QuickCommitRequest {
                raw_text: Some("Buy milk tomorrow #groceries ~15m !2026-12-02 @Home".to_string()),
                title: None,
                notes: Some("Organic whole milk".to_string()),
                source_url: Some("https://shop.example.com/milk".to_string()),
                stay_in_inbox: false,
            },
            Some(today),
            move |event| {
                assert_eq!(event.source, StateChangeSource::Local);
                notify_cb.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .expect("quick_commit should succeed offline");
        let elapsed = started.elapsed();

        assert_eq!(outcome.title, "Buy milk");
        assert_eq!(notify_count.load(Ordering::SeqCst), 1);
        assert!(
            elapsed < Duration::from_millis(50),
            "offline SQLite quick_commit took unexpectedly long: {elapsed:?}"
        );

        let tx = storage.begin().await.unwrap();
        let tasks = tx.list_tasks().await.unwrap();
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.id.to_string(), outcome.task_id);
        assert_eq!(task.title, "Buy milk");
        assert_eq!(task.notes, "Organic whole milk");
        assert_eq!(task.effort_minutes, Some(15));
        assert_eq!(
            task.deadline,
            Some(CalendarDate::from_str("2026-12-02").unwrap())
        );
        assert_eq!(
            task.source_url.as_deref(),
            Some("https://shop.example.com/milk")
        );
        assert_eq!(task.processing, ProcessingState::Processed);
        assert_eq!(
            task.parent,
            Some(TaskParent::Project {
                project_id,
                heading_id: None
            })
        );
        assert_eq!(task.tag_ids.len(), 1);

        let tags = tx.list_tags().await.unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].name, "groceries");

        let unsynced = tx.list_unsynced_oplog().await.unwrap();
        assert!(
            unsynced.len() >= 3,
            "expected CreateProject + UpsertTag + CreateTask + AssignPersonalPlan in local outbox"
        );
        drop(tx);

        // Verify `stay_in_inbox: true` keeps task in Inbox even with @Home and tomorrow.
        let inbox_outcome = execute_quick_commit(
            &storage,
            QuickCommitRequest {
                raw_text: Some("Check mail tomorrow @Home".to_string()),
                title: None,
                notes: None,
                source_url: None,
                stay_in_inbox: true,
            },
            Some(today),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(inbox_outcome.title, "Check mail");
        let tx = storage.begin().await.unwrap();
        let inbox_task = tx
            .list_tasks()
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.id.to_string() == inbox_outcome.task_id)
            .unwrap();
        assert_eq!(inbox_task.processing, ProcessingState::Inbox);
        assert_eq!(inbox_task.parent, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expanded_unix_ipc_server_handles_open_quick_commit_and_focus_main() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixStream;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let opened = Arc::new(AtomicUsize::new(0));
        let focused = Arc::new(AtomicUsize::new(0));
        let notified = Arc::new(AtomicUsize::new(0));

        let storage_cb = storage.clone();
        let opened_cb = Arc::clone(&opened);
        let focused_cb = Arc::clone(&focused);
        let notified_cb = Arc::clone(&notified);

        let short_id = &uuid::Uuid::now_v7().simple().to_string()[..12];
        let socket_path = std::env::temp_dir().join(format!("od-exp-{short_id}.sock"));

        let server = spawn_expanded_ipc_server(
            socket_path.clone(),
            Arc::new(move |req| {
                let storage = storage_cb.clone();
                let opened = Arc::clone(&opened_cb);
                let focused = Arc::clone(&focused_cb);
                let notified = Arc::clone(&notified_cb);
                Box::pin(async move {
                    match req {
                        ExpandedIpcRequest::OpenQuickEntry { .. } => {
                            opened.fetch_add(1, Ordering::SeqCst);
                            ExpandedIpcResponse::ok()
                        }
                        ExpandedIpcRequest::QuickCommit {
                            raw_text,
                            title,
                            notes,
                            source_url,
                            stay_in_inbox,
                        } => {
                            let payload = QuickCommitRequest {
                                raw_text,
                                title,
                                notes,
                                source_url,
                                stay_in_inbox,
                            };
                            match execute_quick_commit(&storage, payload, None, |event| {
                                let _ = event;
                                notified.fetch_add(1, Ordering::SeqCst);
                            })
                            .await
                            {
                                Ok(out) => ExpandedIpcResponse::committed(out.task_id, out.title),
                                Err(err) => ExpandedIpcResponse::err(err),
                            }
                        }
                        ExpandedIpcRequest::FocusMain => {
                            focused.fetch_add(1, Ordering::SeqCst);
                            ExpandedIpcResponse::ok()
                        }
                    }
                })
            }),
        )
        .expect("spawn expanded IPC server");

        async fn send(path: &Path, req: &ExpandedIpcRequest) -> ExpandedIpcResponse {
            let stream = UnixStream::connect(path).await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut line = serde_json::to_string(req).unwrap();
            line.push('\n');
            writer.write_all(line.as_bytes()).await.unwrap();
            writer.flush().await.unwrap();
            let mut resp_line = String::new();
            let mut buf_reader = BufReader::new(reader);
            buf_reader.read_line(&mut resp_line).await.unwrap();
            serde_json::from_str(resp_line.trim()).unwrap()
        }

        let r1 = send(
            &socket_path,
            &ExpandedIpcRequest::OpenQuickEntry { prefill: None },
        )
        .await;
        assert!(r1.ok);
        assert_eq!(opened.load(Ordering::SeqCst), 1);

        let r2 = send(
            &socket_path,
            &ExpandedIpcRequest::QuickCommit {
                raw_text: Some("Ship M3-3 #desktop".to_string()),
                title: None,
                notes: None,
                source_url: None,
                stay_in_inbox: false,
            },
        )
        .await;
        assert!(r2.ok);
        assert_eq!(r2.title.as_deref(), Some("Ship M3-3"));
        assert!(r2.task_id.is_some());
        assert_eq!(notified.load(Ordering::SeqCst), 1);

        let r3 = send(&socket_path, &ExpandedIpcRequest::FocusMain).await;
        assert!(r3.ok);
        assert_eq!(focused.load(Ordering::SeqCst), 1);

        server.shutdown().await;
        assert!(!socket_path.exists());
    }
}
