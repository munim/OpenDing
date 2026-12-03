//! Persistent background synchronization daemon for OpenDing Desktop.
//!
//! Runs as an independent `tokio` task inside the resident desktop process so offline
//! commits from Quick Entry or Main flush to the server even when the Main window is
//! closed to the system tray. Uses `reqwest` for `/api/v1/sync/{push,pull,snapshot}` and
//! `tokio-tungstenite` for `/api/v1/realtime/ws`, applying incoming remote ops
//! deterministically via `opending_core::sync::apply_remote_op` and notifying open
//! Tauri webviews over `opending://state-changed` and `opending://sync-status`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use opending_core::wire::{
    OpEnvelope, PROTOCOL_VERSION, PushOpStatus, ServerOpRecord, SyncPushAck, SyncPushRequest,
    TagSyncMetadata,
};
use opending_core::{
    Area, ChecklistItem, DomainAction, ExternalRef, Heading, HeadingId, OpId, OrderEntry, Project,
    Reminder, RepeatTemplate, ShareGrant, Snapshot, Tag, Task, TaskId, Timestamp, UserId,
    UserTaskPlan,
};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::storage::sqlite::now_timestamp;
use crate::storage::{CredentialStore, RejectedOpError, SYNC_TOKEN_ACCOUNT, SqliteStorage};

/// Tauri event emitted whenever local or remote mutations update SQLite workspace state.
pub const EVENT_STATE_CHANGED: &str = "opending://state-changed";
/// Tauri event emitted whenever background sync state, cursor, or transport status changes.
pub const EVENT_SYNC_STATUS: &str = "opending://sync-status";

/// Maximum operations sent in a single `POST /api/v1/sync/push` batch.
pub const MAX_PUSH_BATCH_SIZE: usize = 200;
/// Default page size for `GET /api/v1/sync/pull`.
pub const DEFAULT_PULL_LIMIT: u32 = 500;
// Retry discovery on a legacy server without fetching its full snapshot every cycle.
const LEGACY_TAG_SYNC_RECHECK_MS: i64 = 15 * 60 * 1000;

/// Origin of a workspace state change emitted on [`EVENT_STATE_CHANGED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateChangeSource {
    /// Local user action committed via `engine_dispatch`.
    Local,
    /// Remote delta applied via `/api/v1/sync/pull` or `/api/v1/realtime/ws`.
    Remote,
    /// Full JSON snapshot imported by the user.
    Import,
    /// Full snapshot recovery triggered by `410 Gone` or `resync_required`.
    SnapshotRecovery,
}

/// Event payload emitted on [`EVENT_STATE_CHANGED`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChangedEvent {
    /// Origin of this state transition.
    pub source: StateChangeSource,
    /// Optional local operation ID for deduplicating self-dispatched UI notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<OpId>,
    /// Affected entity IDs (best-effort summary for incremental UI refresh).
    pub affected_ids: Vec<String>,
    /// Current durable server cursor after the change.
    pub cursor: u64,
    /// UTC epoch ms timestamp when the notification was emitted.
    pub timestamp_ms: Timestamp,
}

/// High-level sync lifecycle state mirroring the web sync runtime contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncLifecycleState {
    /// No remote server configured (local-only SQLite mode).
    LocalOnly,
    /// Actively pushing or pulling operations with the server.
    Syncing {
        /// Pending operations waiting in `op_outbox`.
        pending_ops: usize,
        /// Last successful sync UTC epoch ms, if any.
        last_synced_at: Option<Timestamp>,
    },
    /// All pending operations flushed and up-to-date with the server.
    Synced {
        /// Last successful sync UTC epoch ms.
        last_synced_at: Timestamp,
    },
    /// Server unreachable; backing off exponentially while local commits remain instant.
    Offline {
        /// Pending operations waiting in `op_outbox`.
        pending_ops: usize,
        /// Last successful sync UTC epoch ms, if any.
        last_synced_at: Option<Timestamp>,
    },
    /// Server returned `401 Unauthorized`; credentials need refresh.
    AuthExpired {
        /// Pending operations waiting in `op_outbox`.
        pending_ops: usize,
        /// Last successful sync UTC epoch ms, if any.
        last_synced_at: Option<Timestamp>,
        /// Diagnostic error message.
        message: String,
    },
    /// Transient server/protocol error with scheduled backoff retry.
    Error {
        /// Diagnostic error message.
        message: String,
        /// UTC epoch ms when the next retry is scheduled, if any.
        retry_at: Option<Timestamp>,
        /// Pending operations waiting in `op_outbox`.
        pending_ops: usize,
        /// Last successful sync UTC epoch ms, if any.
        last_synced_at: Option<Timestamp>,
    },
}

/// Live WebSocket transport connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeTransportState {
    /// No active realtime connection.
    Disconnected,
    /// Establishing WebSocket handshake.
    Connecting,
    /// Connected to `/api/v1/realtime/ws`.
    Websocket,
}

/// Public summary of a permanently rejected outbox operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedOpSummary {
    /// Rejected operation ID.
    pub op_id: OpId,
    /// Machine-readable rejection code.
    pub code: String,
    /// Human-readable rejection reason.
    pub reason: String,
    /// UTC epoch ms when recorded.
    pub rejected_at: Timestamp,
}

/// Snapshot of desktop background sync status emitted on [`EVENT_SYNC_STATUS`] and returned by `sync_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusSnapshot {
    /// High-level sync lifecycle state.
    pub state: SyncLifecycleState,
    /// Number of pending operations in SQLite `op_outbox`.
    pub pending_ops: usize,
    /// UTC epoch ms of the last successful sync cycle.
    pub last_synced_at: Option<Timestamp>,
    /// Current durable server cursor.
    pub cursor: u64,
    /// Persistent desktop device identifier.
    pub device_id: String,
    /// Current realtime WebSocket transport state.
    pub transport: RealtimeTransportState,
    /// Permanently rejected operations recorded in SQLite `op_outbox`.
    pub rejected_ops: Vec<RejectedOpSummary>,
    /// Whether a remote sync server URL is currently configured.
    pub remote_configured: bool,
    /// Configured remote server base URL (never includes credentials/tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
}

/// Configuration payload accepted by `sync_configure` / [`SyncWorkerHandle::configure`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    /// Remote OpenDing server base URL (e.g. `"https://sync.example.com"`).
    /// Omit or set `disconnect = true` to return to local-only mode.
    #[serde(default, alias = "baseUrl", alias = "base_url")]
    pub server_url: Option<String>,
    /// Optional PAT / bearer token stored exclusively in the OS [`CredentialStore`].
    #[serde(default, alias = "accessToken")]
    pub access_token: Option<String>,
    /// Optional authenticated user ID persisted into `sync_meta`.
    #[serde(default, alias = "userId")]
    pub user_id: Option<UserId>,
    /// When `true`, clears server URL and deletes any stored token from [`CredentialStore`].
    #[serde(default)]
    pub disconnect: bool,
}

impl SyncConfig {
    pub(crate) async fn persist(
        self,
        storage: &SqliteStorage,
        credentials: &dyn CredentialStore,
    ) -> Result<(), String> {
        if self.disconnect || self.server_url.is_some() {
            let url = self
                .server_url
                .as_deref()
                .map(normalize_base_url)
                .unwrap_or_default();
            storage
                .set_server_url((!self.disconnect && !url.is_empty()).then_some(url.as_str()))
                .await
                .map_err(|err| err.to_string())?;
        }
        if !self.disconnect
            && let Some(uid) = self.user_id
        {
            storage
                .ensure_user_id(Some(uid))
                .await
                .map_err(|err| err.to_string())?;
        }
        if self.disconnect || self.access_token.is_some() {
            let token = self
                .access_token
                .as_deref()
                .map(str::trim)
                .filter(|t| !self.disconnect && !t.is_empty());
            if credentials
                .get_secret(SYNC_TOKEN_ACCOUNT)
                .as_ref()
                .ok()
                .map(|t| t.as_deref())
                != Some(token)
            {
                storage
                    .reset_tag_sync_negotiation()
                    .await
                    .map_err(|err| err.to_string())?;
            }
            match token {
                Some(token) => credentials.set_secret(SYNC_TOKEN_ACCOUNT, token),
                None => credentials.delete_secret(SYNC_TOKEN_ACCOUNT),
            }
            .map_err(|err| err.to_string())?;
        }
        Ok(())
    }
}

/// Tuning knobs for background sync backoff and polling intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncWorkerOptions {
    /// Initial exponential backoff delay after offline / 5xx error.
    pub base_backoff: Duration,
    /// Maximum exponential backoff cap.
    pub max_backoff: Duration,
    /// Periodic fallback reconciliation interval even when idle.
    pub periodic_interval: Duration,
    /// HTTP request timeout.
    pub request_timeout: Duration,
}

impl Default for SyncWorkerOptions {
    fn default() -> Self {
        Self {
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            periodic_interval: Duration::from_secs(60),
            request_timeout: Duration::from_secs(20),
        }
    }
}

/// Event notification sink bridging [`SyncWorkerHandle`] to Tauri windows or test spies.
pub trait SyncEventSink: Send + Sync + fmt::Debug {
    /// Notifies listeners that SQLite workspace state changed.
    fn emit_state_changed(&self, event: &StateChangedEvent);
    /// Notifies listeners that sync status changed.
    fn emit_sync_status(&self, status: &SyncStatusSnapshot);
}

/// No-op [`SyncEventSink`] for headless operation without observers.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSyncEventSink;

impl SyncEventSink for NoopSyncEventSink {
    fn emit_state_changed(&self, _event: &StateChangedEvent) {}
    fn emit_sync_status(&self, _status: &SyncStatusSnapshot) {}
}

/// Callback-backed [`SyncEventSink`] for integration tests and custom hosts.
pub struct CallbackSyncEventSink {
    on_state_changed: Box<dyn Fn(&StateChangedEvent) + Send + Sync>,
    on_sync_status: Box<dyn Fn(&SyncStatusSnapshot) + Send + Sync>,
}

impl fmt::Debug for CallbackSyncEventSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallbackSyncEventSink")
            .finish_non_exhaustive()
    }
}

impl CallbackSyncEventSink {
    /// Creates a [`CallbackSyncEventSink`] invoking the provided closures on each event.
    #[must_use]
    pub fn new(
        on_state_changed: impl Fn(&StateChangedEvent) + Send + Sync + 'static,
        on_sync_status: impl Fn(&SyncStatusSnapshot) + Send + Sync + 'static,
    ) -> Self {
        Self {
            on_state_changed: Box::new(on_state_changed),
            on_sync_status: Box::new(on_sync_status),
        }
    }
}

impl SyncEventSink for CallbackSyncEventSink {
    fn emit_state_changed(&self, event: &StateChangedEvent) {
        (self.on_state_changed)(event);
    }

    fn emit_sync_status(&self, status: &SyncStatusSnapshot) {
        (self.on_sync_status)(status);
    }
}

/// Tauri v2 [`SyncEventSink`] broadcasting events to all open webview windows.
#[derive(Clone)]
pub struct TauriSyncEventSink {
    app: AppHandle,
}

impl fmt::Debug for TauriSyncEventSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TauriSyncEventSink").finish_non_exhaustive()
    }
}

impl TauriSyncEventSink {
    /// Creates a [`TauriSyncEventSink`] wrapping `app`.
    #[must_use]
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl SyncEventSink for TauriSyncEventSink {
    fn emit_state_changed(&self, event: &StateChangedEvent) {
        let _ = self.app.emit(EVENT_STATE_CHANGED, event);
    }

    fn emit_sync_status(&self, status: &SyncStatusSnapshot) {
        let _ = self.app.emit(EVENT_SYNC_STATUS, status);
    }
}

enum WorkerCommand {
    TriggerSync {
        reply: Option<oneshot::Sender<SyncStatusSnapshot>>,
    },
    Reconfigure,
}

/// Handle to the resident background sync worker task.
pub struct SyncWorkerHandle {
    storage: SqliteStorage,
    credentials: Arc<dyn CredentialStore>,
    sink: Arc<dyn SyncEventSink>,
    status: Arc<RwLock<SyncStatusSnapshot>>,
    remote_gate: Arc<Mutex<()>>,
    cmd_tx: mpsc::UnboundedSender<WorkerCommand>,
    local_notify: Arc<Notify>,
    shutdown_tx: watch::Sender<bool>,
    task: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for SyncWorkerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncWorkerHandle")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Drop for SyncWorkerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(mut slot) = self.task.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
    }
}

impl SyncWorkerHandle {
    /// Spawns a persistent background sync worker task on the current Tokio runtime.
    #[must_use]
    pub fn spawn(
        storage: SqliteStorage,
        credentials: Arc<dyn CredentialStore>,
        sink: Arc<dyn SyncEventSink>,
        options: SyncWorkerOptions,
    ) -> Self {
        let initial_status = SyncStatusSnapshot {
            state: SyncLifecycleState::LocalOnly,
            pending_ops: 0,
            last_synced_at: None,
            cursor: 0,
            device_id: String::new(),
            transport: RealtimeTransportState::Disconnected,
            rejected_ops: Vec::new(),
            remote_configured: false,
            server_url: None,
        };
        let status = Arc::new(RwLock::new(initial_status));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let local_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let remote_gate = Arc::new(Mutex::new(()));
        let runner = SyncWorkerRunner {
            storage: storage.clone(),
            credentials: credentials.clone(),
            sink: sink.clone(),
            status: status.clone(),
            remote_gate: remote_gate.clone(),
            options,
            http: Client::builder()
                .timeout(options.request_timeout)
                .build()
                .unwrap_or_else(|_| Client::new()),
            consecutive_failures: 0,
            auth_paused: false,
        };

        let handle = tokio::spawn(runner.run(cmd_rx, local_notify.clone(), shutdown_rx));

        Self {
            storage,
            credentials,
            sink,
            status,
            remote_gate,
            cmd_tx,
            local_notify,
            shutdown_tx,
            task: std::sync::Mutex::new(Some(handle)),
        }
    }

    /// Signals the background worker without blocking that a new local mutation was committed.
    pub fn notify_local_mutation(&self) {
        self.local_notify.notify_one();
    }

    /// Returns the latest cached [`SyncStatusSnapshot`].
    #[must_use]
    pub fn status(&self) -> SyncStatusSnapshot {
        self.status
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    /// Emits a [`StateChangedEvent`] to registered UI/test listeners.
    pub fn emit_state_changed(&self, event: &StateChangedEvent) {
        self.sink.emit_state_changed(event);
    }

    /// Configures or disconnects remote synchronization.
    ///
    /// Persists `server_url` and `user_id` into SQLite `sync_meta` and writes `access_token`
    /// exclusively to the OS [`CredentialStore`] (never SQLite or `localStorage`).
    pub async fn configure(&self, config: SyncConfig) -> Result<SyncStatusSnapshot, String> {
        {
            // Do not let an in-flight response authorize a different server or token.
            let _gate = self.remote_gate.lock().await;
            config
                .persist(&self.storage, self.credentials.as_ref())
                .await?;
        }

        let _ = self.cmd_tx.send(WorkerCommand::Reconfigure);
        Ok(self.sync_now().await)
    }

    /// Requests an immediate background sync cycle without blocking the caller.
    pub fn trigger_sync(&self) -> SyncStatusSnapshot {
        let _ = self.cmd_tx.send(WorkerCommand::TriggerSync { reply: None });
        self.status()
    }

    /// Requests an immediate sync cycle and waits for that cycle to finish.
    pub async fn sync_now(&self) -> SyncStatusSnapshot {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(WorkerCommand::TriggerSync { reply: Some(tx) })
            .is_err()
        {
            return self.status();
        }
        rx.await.unwrap_or_else(|_| self.status())
    }

    /// Gracefully stops the background sync worker task.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let handle = self.task.lock().ok().and_then(|mut slot| slot.take());
        if let Some(handle) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
    }
}

// ============================================================================
// Wire DTOs compatible with `opending-server` & `opending-core::wire`
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
struct WireRejectedOp {
    op_id: OpId,
    code: String,
    reason: String,
}

#[derive(Debug, Clone, Deserialize)]
struct WirePushResponse {
    #[allow(dead_code)]
    protocol_version: u32,
    #[serde(default)]
    accepted_op_ids: Vec<OpId>,
    #[serde(default)]
    duplicate_op_ids: Vec<OpId>,
    #[serde(default)]
    rejected: Vec<WireRejectedOp>,
    #[serde(default)]
    acks: Vec<SyncPushAck>,
    #[allow(dead_code)]
    #[serde(default)]
    latest_seq: u64,
    #[allow(dead_code)]
    #[serde(default)]
    server_cursor: u64,
    #[allow(dead_code)]
    #[serde(default)]
    server_time_ms: Option<Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
struct WirePullResponse {
    #[allow(dead_code)]
    protocol_version: u32,
    #[serde(default)]
    ops: Vec<ServerOpRecord>,
    #[serde(default)]
    revoked_scopes: Vec<serde_json::Value>,
    #[serde(default)]
    next_seq: Option<u64>,
    #[serde(default)]
    next_cursor: Option<u64>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    latest_seq: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WireSnapshotEntities {
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    projects: Vec<Project>,
    #[serde(default)]
    areas: Vec<Area>,
    #[serde(default)]
    headings: Vec<Heading>,
    #[serde(default)]
    checklist_items: Vec<ChecklistItem>,
    #[serde(default)]
    tags: Vec<Tag>,
    #[serde(default)]
    reminders: Vec<Reminder>,
    #[serde(default)]
    repeat_templates: Vec<RepeatTemplate>,
    #[serde(default)]
    external_refs: Vec<ExternalRef>,
}

#[derive(Debug, Clone, Deserialize)]
struct WireSnapshotResponse {
    #[allow(dead_code)]
    protocol_version: u32,
    #[serde(default)]
    entities: WireSnapshotEntities,
    #[serde(default)]
    user_task_plans: Vec<UserTaskPlan>,
    #[serde(default)]
    order_entries: Vec<OrderEntry>,
    #[serde(default)]
    shares: Vec<ShareGrant>,
    #[serde(default)]
    heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
    #[serde(default)]
    tag_sync: Option<TagSyncMetadata>,
    #[serde(default)]
    latest_seq: u64,
}

impl WireSnapshotResponse {
    fn into_core_snapshot_and_links(self) -> (Snapshot, BTreeMap<HeadingId, Vec<TaskId>>) {
        (
            Snapshot {
                tasks: self.entities.tasks,
                user_task_plans: self.user_task_plans,
                projects: self.entities.projects,
                areas: self.entities.areas,
                headings: self.entities.headings,
                checklist_items: self.entities.checklist_items,
                tags: self.entities.tags,
                reminders: self.entities.reminders,
                repeat_templates: self.entities.repeat_templates,
                order_entries: self.order_entries,
                external_refs: self.entities.external_refs,
                share_grants: self.shares,
            },
            self.heading_trash_links,
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireLiveDeltaEvent {
    OpsAvailable {
        latest_seq: u64,
        #[serde(default)]
        ops: Vec<ServerOpRecord>,
    },
    OpBatch {
        cursor: u64,
        #[serde(default)]
        ops: Vec<ServerOpRecord>,
    },
    ScopeRevoked {
        #[allow(dead_code)]
        resource_type: Option<String>,
        #[allow(dead_code)]
        resource_id: Option<String>,
    },
    ResyncRequired {
        #[allow(dead_code)]
        reason: Option<String>,
    },
    Hello {
        server_cursor: u64,
    },
    Heartbeat {
        #[allow(dead_code)]
        server_time_ms: Option<Timestamp>,
    },
    Error {
        #[allow(dead_code)]
        error: Option<serde_json::Value>,
    },
}

#[derive(Debug)]
enum SyncCycleError {
    NotConfigured,
    AuthExpired(String),
    Gone,
    Network(String),
    Server { message: String },
    Storage(String),
}

#[derive(Debug)]
enum WsEvent {
    TransportChanged(RealtimeTransportState),
    Delta(WireLiveDeltaEvent),
    Disconnected(String),
}

// ============================================================================
// Worker Runner Loop
// ============================================================================

struct SyncWorkerRunner {
    storage: SqliteStorage,
    credentials: Arc<dyn CredentialStore>,
    sink: Arc<dyn SyncEventSink>,
    status: Arc<RwLock<SyncStatusSnapshot>>,
    remote_gate: Arc<Mutex<()>>,
    options: SyncWorkerOptions,
    http: Client,
    consecutive_failures: u32,
    auth_paused: bool,
}

impl SyncWorkerRunner {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::UnboundedReceiver<WorkerCommand>,
        local_notify: Arc<Notify>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        self.refresh_idle_status().await;

        let (ws_evt_tx, mut ws_evt_rx) = mpsc::unbounded_channel::<WsEvent>();
        let mut ws_task: Option<JoinHandle<()>> = None;
        let mut ws_shutdown_tx: Option<watch::Sender<bool>> = None;

        let mut retry_deadline: Option<tokio::time::Instant> = None;

        // If already configured on startup, run an initial sync and connect WebSocket if authenticated.
        if self.current_remote_config().await.is_some() {
            retry_deadline = self.execute_cycle_and_schedule_backoff().await;
            self.restart_ws_task(&mut ws_task, &mut ws_shutdown_tx, &ws_evt_tx)
                .await;
        }

        let mut periodic = tokio::time::interval(self.options.periodic_interval);
        periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        periodic.tick().await; // skip immediate t=0 tick

        loop {
            let current_deadline = retry_deadline;
            let sleep_fut = async move {
                match current_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(sleep_fut);

            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                () = local_notify.notified() => {
                    if !self.auth_paused && self.current_remote_config().await.is_some() {
                        retry_deadline = self.execute_cycle_and_schedule_backoff().await;
                        if self.auth_paused {
                            self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
                        }
                    } else {
                        self.refresh_idle_status().await;
                    }
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    match cmd {
                        WorkerCommand::Reconfigure => {
                            self.auth_paused = false;
                            self.consecutive_failures = 0;
                            retry_deadline = None;
                            self.restart_ws_task(&mut ws_task, &mut ws_shutdown_tx, &ws_evt_tx).await;
                            self.refresh_idle_status().await;
                        }
                        WorkerCommand::TriggerSync { reply } => {
                            self.auth_paused = false;
                            retry_deadline = self.execute_cycle_and_schedule_backoff().await;
                            if self.auth_paused {
                                self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
                            } else if ws_task.is_none()
                                && self.current_remote_config().await.is_some_and(|(_, t)| t.is_some())
                            {
                                self.restart_ws_task(&mut ws_task, &mut ws_shutdown_tx, &ws_evt_tx).await;
                            }
                            if let Some(tx) = reply {
                                let _ = tx.send(self.snapshot_status());
                            }
                        }
                    }
                }
                maybe_ws = ws_evt_rx.recv() => {
                    if let Some(evt) = maybe_ws {
                        match evt {
                            WsEvent::TransportChanged(transport) => {
                                self.update_transport(transport);
                            }
                            WsEvent::Delta(delta) => {
                                if let Some(next_backoff) = self.handle_ws_delta(delta).await {
                                    retry_deadline = Some(next_backoff);
                                }
                                if self.auth_paused {
                                    self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
                                }
                            }
                            WsEvent::Disconnected(_reason) => {
                                self.update_transport(RealtimeTransportState::Disconnected);
                                // Catch up via HTTP pull when WS reconnects or on retry.
                            }
                        }
                    }
                }
                () = &mut sleep_fut => {
                    retry_deadline = None;
                    if !self.auth_paused && self.current_remote_config().await.is_some() {
                        retry_deadline = self.execute_cycle_and_schedule_backoff().await;
                        if self.auth_paused {
                            self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
                        }
                    }
                }
                _ = periodic.tick() => {
                    if !self.auth_paused && retry_deadline.is_none() && self.current_remote_config().await.is_some() {
                        retry_deadline = self.execute_cycle_and_schedule_backoff().await;
                        if self.auth_paused {
                            self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
                        }
                    }
                }
            }
        }

        self.stop_ws_task(&mut ws_task, &mut ws_shutdown_tx);
    }

    fn stop_ws_task(
        &mut self,
        ws_task: &mut Option<JoinHandle<()>>,
        ws_shutdown_tx: &mut Option<watch::Sender<bool>>,
    ) {
        if let Some(tx) = ws_shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = ws_task.take() {
            handle.abort();
        }
        self.update_transport(RealtimeTransportState::Disconnected);
    }

    async fn restart_ws_task(
        &mut self,
        ws_task: &mut Option<JoinHandle<()>>,
        ws_shutdown_tx: &mut Option<watch::Sender<bool>>,
        ws_evt_tx: &mpsc::UnboundedSender<WsEvent>,
    ) {
        self.stop_ws_task(ws_task, ws_shutdown_tx);

        if self.auth_paused {
            return;
        }
        let Some((base_url, Some(token))) = self.current_remote_config().await else {
            return;
        };
        let (tx, rx) = watch::channel(false);
        *ws_shutdown_tx = Some(tx);
        let evt_tx = ws_evt_tx.clone();
        let base_backoff = self.options.base_backoff;
        let max_backoff = self.options.max_backoff;

        *ws_task = Some(tokio::spawn(run_websocket_loop(
            base_url,
            Some(token),
            evt_tx,
            rx,
            base_backoff,
            max_backoff,
        )));
    }

    async fn handle_ws_delta(&mut self, delta: WireLiveDeltaEvent) -> Option<tokio::time::Instant> {
        match delta {
            WireLiveDeltaEvent::OpsAvailable { latest_seq, ops } => {
                self.apply_ws_op_batch(latest_seq, ops).await
            }
            WireLiveDeltaEvent::OpBatch { cursor, ops } => {
                self.apply_ws_op_batch(cursor, ops).await
            }
            WireLiveDeltaEvent::ScopeRevoked { .. } | WireLiveDeltaEvent::ResyncRequired { .. } => {
                self.execute_cycle(true).await
            }
            WireLiveDeltaEvent::Hello { server_cursor } => {
                let local_cursor = self
                    .storage
                    .get_sync_meta()
                    .await
                    .map(|m| m.cursor)
                    .unwrap_or(0);
                if server_cursor > local_cursor {
                    return self.execute_cycle_and_schedule_backoff().await;
                }
                None
            }
            WireLiveDeltaEvent::Heartbeat { .. } | WireLiveDeltaEvent::Error { .. } => None,
        }
    }

    async fn apply_ws_op_batch(
        &mut self,
        advertised_seq: u64,
        mut ops: Vec<ServerOpRecord>,
    ) -> Option<tokio::time::Instant> {
        let local_cursor = self
            .storage
            .get_sync_meta()
            .await
            .map(|m| m.cursor)
            .unwrap_or(0);

        ops.sort_by_key(|op| op.server_seq);

        let mut contiguous_cursor = local_cursor;
        let mut contiguous_ops: Vec<ServerOpRecord> = Vec::new();
        let mut has_gap = false;

        for op in ops {
            if op.server_seq <= contiguous_cursor {
                // Already covered by our durable cursor; safe to ignore.
                continue;
            }
            if op.server_seq == contiguous_cursor + 1 {
                contiguous_cursor = op.server_seq;
                contiguous_ops.push(op);
            } else {
                // Non-contiguous jump: stop before the gap and catch up via HTTP /sync/pull
                // so intermediate ops are never skipped.
                has_gap = true;
                break;
            }
        }

        if !contiguous_ops.is_empty()
            && let Ok(summary) = self
                .storage
                .apply_remote_records(&contiguous_ops, Some(contiguous_cursor))
                .await
        {
            if summary.applied_count > 0 {
                self.sink.emit_state_changed(&StateChangedEvent {
                    source: StateChangeSource::Remote,
                    op_id: None,
                    affected_ids: summary.affected_ids,
                    cursor: summary.cursor,
                    timestamp_ms: now_timestamp(),
                });
            }
            self.refresh_synced_status().await;
        }

        if has_gap || advertised_seq > contiguous_cursor {
            return self.execute_cycle_and_schedule_backoff().await;
        }
        None
    }

    async fn execute_cycle_and_schedule_backoff(&mut self) -> Option<tokio::time::Instant> {
        self.execute_cycle(false).await
    }

    async fn execute_cycle(&mut self, snapshot_required: bool) -> Option<tokio::time::Instant> {
        match self.run_sync_cycle(snapshot_required).await {
            Ok(()) => {
                self.consecutive_failures = 0;
                self.auth_paused = false;
                None
            }
            Err(SyncCycleError::NotConfigured) => {
                self.consecutive_failures = 0;
                self.refresh_idle_status().await;
                None
            }
            Err(SyncCycleError::AuthExpired(msg)) => {
                self.auth_paused = true;
                self.publish_status(SyncLifecycleState::AuthExpired {
                    pending_ops: self.storage.count_pending_outbox().await.unwrap_or(0),
                    last_synced_at: self.last_synced_at().await,
                    message: msg,
                })
                .await;
                None
            }
            Err(SyncCycleError::Network(_msg)) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                let delay = compute_backoff(
                    self.options.base_backoff,
                    self.options.max_backoff,
                    self.consecutive_failures,
                );
                self.publish_status(SyncLifecycleState::Offline {
                    pending_ops: self.storage.count_pending_outbox().await.unwrap_or(0),
                    last_synced_at: self.last_synced_at().await,
                })
                .await;
                Some(tokio::time::Instant::now() + delay)
            }
            Err(SyncCycleError::Server { message }) | Err(SyncCycleError::Storage(message)) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                let delay = compute_backoff(
                    self.options.base_backoff,
                    self.options.max_backoff,
                    self.consecutive_failures,
                );
                let retry_at = Timestamp::from_millis(
                    now_timestamp()
                        .as_millis()
                        .saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX)),
                );
                self.publish_status(SyncLifecycleState::Error {
                    message,
                    retry_at: Some(retry_at),
                    pending_ops: self.storage.count_pending_outbox().await.unwrap_or(0),
                    last_synced_at: self.last_synced_at().await,
                })
                .await;
                Some(tokio::time::Instant::now() + delay)
            }
            Err(SyncCycleError::Gone) => {
                // Already handled inside run_sync_cycle; retry quickly if repeated.
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                let delay = compute_backoff(
                    self.options.base_backoff,
                    self.options.max_backoff,
                    self.consecutive_failures,
                );
                Some(tokio::time::Instant::now() + delay)
            }
        }
    }

    async fn run_sync_cycle(&self, snapshot_required: bool) -> Result<(), SyncCycleError> {
        let _gate = self.remote_gate.lock().await;
        let Some((base_url, token)) = self.current_remote_config().await else {
            return Err(SyncCycleError::NotConfigured);
        };

        let pending_ops = self
            .storage
            .count_pending_outbox()
            .await
            .map_err(|e| SyncCycleError::Storage(e.to_string()))?;
        let last_synced_at = self.last_synced_at().await;

        self.publish_status(SyncLifecycleState::Syncing {
            pending_ops,
            last_synced_at,
        })
        .await;

        let token = token.as_deref();
        let meta = self.storage.get_sync_meta().await.map_err(storage_error)?;
        let pending_delete = self
            .storage
            .has_pending_tag_delete()
            .await
            .map_err(storage_error)?;
        let probe_due = meta.tag_sync.is_none_or(|check| {
            if check.owner_id.is_some() {
                pending_delete
            } else {
                now_timestamp()
                    .as_millis()
                    .saturating_sub(check.checked_at.as_millis())
                    >= LEGACY_TAG_SYNC_RECHECK_MS
            }
        });
        // A persisted positive check enables offline dispatch, but is not sufficient to
        // send a delete: the same URL can now point at an older deployment.
        let owner = if snapshot_required || probe_due {
            match self
                .recover_from_snapshot(&base_url, token, snapshot_required)
                .await
            {
                Ok(owner) => owner,
                Err(err) if snapshot_required => {
                    // A legacy or broken snapshot must not hold up compatible writes.
                    self.push_pending_outbox(&base_url, token, None).await?;
                    return Err(err);
                }
                Err(_) => None,
            }
        } else {
            None
        };
        if self.push_pending_outbox(&base_url, token, owner).await? {
            self.recover_from_snapshot(&base_url, token, true).await?;
        }

        match self.pull_remote_deltas(&base_url, token).await {
            Ok(()) => {}
            Err(SyncCycleError::Gone) => {
                let owner = self.recover_from_snapshot(&base_url, token, true).await?;
                if self.push_pending_outbox(&base_url, token, owner).await? {
                    self.recover_from_snapshot(&base_url, token, true).await?;
                }
            }
            Err(err) => return Err(err),
        }
        if self
            .storage
            .has_pending_tag_delete()
            .await
            .map_err(storage_error)?
        {
            return Err(SyncCycleError::Server {
                message: "pending tag deletion requires current server support".into(),
            });
        }
        self.refresh_synced_status().await;
        Ok(())
    }

    async fn push_pending_outbox(
        &self,
        base_url: &str,
        token: Option<&str>,
        tag_sync_owner: Option<UserId>,
    ) -> Result<bool, SyncCycleError> {
        let meta = self.storage.get_sync_meta().await.map_err(storage_error)?;
        let mut delete_resolved = false;

        loop {
            let batch = self
                .storage
                .list_pushable_outbox(MAX_PUSH_BATCH_SIZE, tag_sync_owner)
                .await
                .map_err(storage_error)?;
            if batch.is_empty() {
                break;
            }
            let ops: Vec<OpEnvelope> = batch.iter().map(|entry| entry.envelope.clone()).collect();
            let req_body = SyncPushRequest {
                protocol_version: PROTOCOL_VERSION,
                device_id: meta.device_id.clone(),
                ops,
            };

            let url = format!("{base_url}/api/v1/sync/push");
            let response = self
                .http
                .post(&url)
                .headers(build_auth_headers(token))
                .json(&req_body)
                .send()
                .await
                .map_err(|err| SyncCycleError::Network(err.to_string()))?;

            let push_resp: WirePushResponse = parse_json_response(response).await?;

            let mut acked: Vec<OpId> = Vec::new();
            let mut rejected: Vec<(OpId, RejectedOpError)> = Vec::new();
            let now = now_timestamp();

            if !push_resp.acks.is_empty() {
                for ack in &push_resp.acks {
                    match ack.status {
                        PushOpStatus::Applied | PushOpStatus::Duplicate => {
                            acked.push(ack.op_id);
                        }
                        PushOpStatus::Rejected => {
                            let (code, reason) = ack
                                .error
                                .as_ref()
                                .map(|e| (e.code.clone(), e.message.clone()))
                                .unwrap_or_else(|| {
                                    (
                                        "rejected".to_string(),
                                        "operation rejected by server".to_string(),
                                    )
                                });
                            rejected.push((
                                ack.op_id,
                                RejectedOpError {
                                    code,
                                    reason,
                                    rejected_at: now,
                                },
                            ));
                        }
                    }
                }
            } else {
                acked.extend(push_resp.accepted_op_ids.iter().copied());
                acked.extend(push_resp.duplicate_op_ids.iter().copied());
                for rej in &push_resp.rejected {
                    rejected.push((
                        rej.op_id,
                        RejectedOpError {
                            code: rej.code.clone(),
                            reason: rej.reason.clone(),
                            rejected_at: now,
                        },
                    ));
                }
            }

            delete_resolved |= batch.iter().any(|entry| {
                matches!(entry.envelope.action, DomainAction::DeleteTag { .. })
                    && (acked.contains(&entry.op_id)
                        || rejected.iter().any(|(id, _)| *id == entry.op_id))
            });
            self.storage
                .ack_outbox_ops(&acked, &rejected)
                .await
                .map_err(|e| SyncCycleError::Storage(e.to_string()))?;

            // Do NOT advance `sync_meta.cursor` from `PushResponse.latest_seq`: another device
            // may have committed ops at sequences prior to `latest_seq`. `pull_remote_deltas`
            // runs immediately afterward from the pre-push cursor and advances `cursor` safely.

            if batch.len() < MAX_PUSH_BATCH_SIZE || (acked.is_empty() && rejected.is_empty()) {
                break;
            }
        }

        Ok(delete_resolved)
    }

    async fn pull_remote_deltas(
        &self,
        base_url: &str,
        token: Option<&str>,
    ) -> Result<(), SyncCycleError> {
        let mut cursor = self
            .storage
            .get_sync_meta()
            .await
            .map_err(|e| SyncCycleError::Storage(e.to_string()))?
            .cursor;

        loop {
            let url =
                format!("{base_url}/api/v1/sync/pull?since={cursor}&limit={DEFAULT_PULL_LIMIT}");
            let response = self
                .http
                .get(&url)
                .headers(build_auth_headers(token))
                .send()
                .await
                .map_err(|err| SyncCycleError::Network(err.to_string()))?;

            let pull_resp: WirePullResponse = parse_json_response(response).await?;

            if !pull_resp.revoked_scopes.is_empty() {
                return Err(SyncCycleError::Gone);
            }

            let next_cursor = pull_resp
                .next_seq
                .or(pull_resp.next_cursor)
                .or(pull_resp.latest_seq)
                .unwrap_or(cursor)
                .max(cursor);

            let summary = self
                .storage
                .apply_remote_records(&pull_resp.ops, Some(next_cursor))
                .await
                .map_err(|e| SyncCycleError::Storage(e.to_string()))?;

            if summary.applied_count > 0 {
                self.sink.emit_state_changed(&StateChangedEvent {
                    source: StateChangeSource::Remote,
                    op_id: None,
                    affected_ids: summary.affected_ids,
                    cursor: summary.cursor,
                    timestamp_ms: now_timestamp(),
                });
            }

            if !pull_resp.has_more || next_cursor <= cursor {
                break;
            }
            cursor = next_cursor;
        }

        Ok(())
    }

    async fn recover_from_snapshot(
        &self,
        base_url: &str,
        token: Option<&str>,
        required: bool,
    ) -> Result<Option<UserId>, SyncCycleError> {
        let meta = self.storage.get_sync_meta().await.map_err(storage_error)?;
        let url = format!("{base_url}/api/v1/sync/snapshot");
        let response = self
            .http
            .get(&url)
            .headers(build_auth_headers(token))
            .send()
            .await
            .map_err(|err| SyncCycleError::Network(err.to_string()))?;

        let mut snap_resp: WireSnapshotResponse = parse_json_response(response).await?;
        let latest_seq = snap_resp.latest_seq;
        let metadata = snap_resp.tag_sync.take();
        let owner = metadata.as_ref().map(|m| m.owner_id);
        let synced_at = now_timestamp();
        if metadata.is_none() {
            self.storage
                .record_legacy_tag_sync_check(&meta, synced_at)
                .await
                .map_err(storage_error)?;
            if !required {
                return Ok(None); // A legacy discovery response is not a recovery request.
            }
        }
        let (core_snapshot, heading_trash_links) = snap_resp.into_core_snapshot_and_links();
        if let Some(metadata) = metadata {
            self.storage
                .replace_negotiated_snapshot(
                    core_snapshot,
                    heading_trash_links,
                    metadata,
                    latest_seq,
                    synced_at,
                    &meta,
                )
                .await
                .map_err(storage_error)?;
        } else {
            self.storage
                .replace_snapshot_with_trash_links_preserving_outbox(
                    core_snapshot,
                    heading_trash_links,
                    latest_seq,
                    synced_at,
                )
                .await
                .map_err(storage_error)?;
        }

        self.sink.emit_state_changed(&StateChangedEvent {
            source: StateChangeSource::SnapshotRecovery,
            op_id: None,
            affected_ids: Vec::new(),
            cursor: latest_seq,
            timestamp_ms: synced_at,
        });
        Ok(owner)
    }

    async fn current_remote_config(&self) -> Option<(String, Option<String>)> {
        let meta = self.storage.get_sync_meta().await.ok()?;
        let url = meta
            .server_url
            .as_deref()
            .map(normalize_base_url)
            .filter(|s| !s.is_empty())?;
        let token = self
            .credentials
            .get_secret(SYNC_TOKEN_ACCOUNT)
            .ok()
            .flatten()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        Some((url, token))
    }

    async fn last_synced_at(&self) -> Option<Timestamp> {
        self.storage
            .get_sync_meta()
            .await
            .ok()
            .and_then(|m| m.last_synced_at)
    }

    async fn refresh_idle_status(&self) {
        let remote = self.current_remote_config().await.is_some();
        let pending_ops = self.storage.count_pending_outbox().await.unwrap_or(0);
        let last_synced_at = self.last_synced_at().await;
        let state = if !remote {
            SyncLifecycleState::LocalOnly
        } else if let Some(ts) = last_synced_at
            && pending_ops == 0
        {
            SyncLifecycleState::Synced { last_synced_at: ts }
        } else {
            SyncLifecycleState::Offline {
                pending_ops,
                last_synced_at,
            }
        };
        self.publish_status(state).await;
    }

    async fn refresh_synced_status(&self) {
        let now = now_timestamp();
        let synced_at = self.last_synced_at().await.unwrap_or(now);
        self.publish_status(SyncLifecycleState::Synced {
            last_synced_at: synced_at,
        })
        .await;
    }

    async fn publish_status(&self, state: SyncLifecycleState) {
        let meta = self.storage.get_sync_meta().await.ok();
        let pending_ops = self.storage.count_pending_outbox().await.unwrap_or(0);
        let rejected_ops: Vec<RejectedOpSummary> = self
            .storage
            .list_rejected_outbox()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let err = entry.error.unwrap_or(RejectedOpError {
                    code: "rejected".to_string(),
                    reason: "operation rejected".to_string(),
                    rejected_at: entry.created_at,
                });
                RejectedOpSummary {
                    op_id: entry.op_id,
                    code: err.code,
                    reason: err.reason,
                    rejected_at: err.rejected_at,
                }
            })
            .collect();

        let transport = self.snapshot_status().transport;
        let server_url = meta
            .as_ref()
            .and_then(|m| m.server_url.clone())
            .filter(|s| !s.is_empty());

        let snapshot = SyncStatusSnapshot {
            state,
            pending_ops,
            last_synced_at: meta.as_ref().and_then(|m| m.last_synced_at),
            cursor: meta.as_ref().map_or(0, |m| m.cursor),
            device_id: meta.map(|m| m.device_id).unwrap_or_default(),
            transport,
            rejected_ops,
            remote_configured: server_url.is_some(),
            server_url,
        };

        if let Ok(mut guard) = self.status.write() {
            *guard = snapshot.clone();
        }
        self.sink.emit_sync_status(&snapshot);
    }

    fn update_transport(&self, transport: RealtimeTransportState) {
        let updated = {
            let Ok(mut guard) = self.status.write() else {
                return;
            };
            if guard.transport == transport {
                return;
            }
            guard.transport = transport;
            guard.clone()
        };
        self.sink.emit_sync_status(&updated);
    }

    fn snapshot_status(&self) -> SyncStatusSnapshot {
        self.status
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }
}

async fn run_websocket_loop(
    base_url: String,
    token: Option<String>,
    evt_tx: mpsc::UnboundedSender<WsEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    base_backoff: Duration,
    max_backoff: Duration,
) {
    let mut attempt: u32 = 0;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let ws_url = build_ws_url(&base_url);
        let Ok(mut request) = ws_url.into_client_request() else {
            break;
        };
        if let Some(tok) = token.as_deref()
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}"))
        {
            request.headers_mut().insert(AUTHORIZATION, val);
        }

        let _ = evt_tx.send(WsEvent::TransportChanged(
            RealtimeTransportState::Connecting,
        ));

        let connect_res = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = connect_async(request) => res,
        };

        match connect_res {
            Ok((ws_stream, _)) => {
                attempt = 0;
                let _ = evt_tx.send(WsEvent::TransportChanged(RealtimeTransportState::Websocket));
                let (mut sink, mut stream) = ws_stream.split();

                loop {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                let _ = sink.send(WsMessage::Close(None)).await;
                                let _ = evt_tx.send(WsEvent::TransportChanged(RealtimeTransportState::Disconnected));
                                return;
                            }
                        }
                        frame = stream.next() => {
                            match frame {
                                Some(Ok(WsMessage::Text(text))) => {
                                    if let Ok(delta) = serde_json::from_str::<WireLiveDeltaEvent>(&text) {
                                        let _ = evt_tx.send(WsEvent::Delta(delta));
                                    }
                                }
                                Some(Ok(WsMessage::Ping(data))) => {
                                    if sink.send(WsMessage::Pong(data)).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(WsMessage::Pong(_) | WsMessage::Binary(_) | WsMessage::Frame(_))) => {}
                                Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => {
                                    break;
                                }
                            }
                        }
                    }
                }
                let _ = evt_tx.send(WsEvent::Disconnected("websocket closed".to_string()));
            }
            Err(err) => {
                let _ = evt_tx.send(WsEvent::Disconnected(err.to_string()));
            }
        }

        attempt = attempt.saturating_add(1);
        let delay = compute_backoff(base_backoff, max_backoff, attempt);
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            () = tokio::time::sleep(delay) => {}
        }
    }

    let _ = evt_tx.send(WsEvent::TransportChanged(
        RealtimeTransportState::Disconnected,
    ));
}

fn build_auth_headers(token: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}"))
    {
        headers.insert(AUTHORIZATION, val);
    }
    headers
}

fn storage_error(err: opending_core::DomainError) -> SyncCycleError {
    SyncCycleError::Storage(err.to_string())
}

async fn parse_json_response<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, SyncCycleError> {
    let status = response.status();
    if status.is_success() {
        return response
            .json::<T>()
            .await
            .map_err(|err| SyncCycleError::Server {
                message: format!("invalid sync JSON response: {err}"),
            });
    }

    let body = response.text().await.unwrap_or_default();
    match status {
        StatusCode::UNAUTHORIZED => Err(SyncCycleError::AuthExpired(if body.is_empty() {
            "session expired or unauthorized".to_string()
        } else {
            body
        })),
        StatusCode::GONE => Err(SyncCycleError::Gone),
        _ => Err(SyncCycleError::Server {
            message: if body.is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                body
            },
        }),
    }
}

/// Normalizes a server base URL by trimming whitespace and trailing slashes.
#[must_use]
pub fn normalize_base_url(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

/// Derives the `/api/v1/realtime/ws` WebSocket URL from an HTTP(S) base URL.
#[must_use]
pub fn build_ws_url(base_url: &str) -> String {
    let trimmed = normalize_base_url(base_url);
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        trimmed
    };
    format!("{ws_base}/api/v1/realtime/ws")
}

/// Computes bounded exponential backoff (`base * 2^(attempt-1)` capped at `max`).
#[must_use]
pub fn compute_backoff(base: Duration, max: Duration, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(16);
    let multiplier = 1u32 << shift;
    base.saturating_mul(multiplier).min(max)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
    use axum::extract::{Query, State};
    use axum::http::{HeaderMap as AxumHeaders, StatusCode as AxumStatus};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use opending_core::reducer::ActionContext;
    use opending_core::sync::{EntityKind, FieldKey, FieldStamp};
    use opending_core::wire::{ApiError, SyncPushAck};
    use opending_core::{
        ActionMetadata, ActorId, ActorType, CalendarDate, DomainAction, ProcessingState,
        StoragePort, TagId, TaskId, UserId,
    };
    use serde_json::json;
    use tokio::net::TcpListener;
    use tokio::sync::broadcast;
    use uuid::Uuid;

    use super::*;
    use crate::storage::MemoryCredentialStore;

    struct MockTagSnapshot {
        tags: Vec<Tag>,
        metadata: TagSyncMetadata,
    }

    #[derive(Clone)]
    struct MockSyncServerState {
        expected_token: String,
        seq: Arc<AtomicU64>,
        pushed_ops: Arc<StdMutex<Vec<OpEnvelope>>>,
        server_log: Arc<StdMutex<Vec<ServerOpRecord>>>,
        seen_op_ids: Arc<StdMutex<HashSet<OpId>>>,
        reject_op_ids: Arc<StdMutex<HashSet<OpId>>>,
        force_gone_once: Arc<AtomicBool>,
        force_503: Arc<AtomicBool>,
        force_401: Arc<AtomicBool>,
        push_calls: Arc<AtomicUsize>,
        pull_calls: Arc<AtomicUsize>,
        ws_connect_attempts: Arc<AtomicUsize>,
        snapshot_tasks: Arc<StdMutex<Vec<Task>>>,
        tag_snapshot: Arc<StdMutex<Option<MockTagSnapshot>>>,
        ws_tx: broadcast::Sender<String>,
    }

    impl MockSyncServerState {
        fn new(token: &str) -> Self {
            let (ws_tx, _) = broadcast::channel(64);
            Self {
                expected_token: token.to_string(),
                seq: Arc::new(AtomicU64::new(0)),
                pushed_ops: Arc::new(StdMutex::new(Vec::new())),
                server_log: Arc::new(StdMutex::new(Vec::new())),
                seen_op_ids: Arc::new(StdMutex::new(HashSet::new())),
                reject_op_ids: Arc::new(StdMutex::new(HashSet::new())),
                force_gone_once: Arc::new(AtomicBool::new(false)),
                force_503: Arc::new(AtomicBool::new(false)),
                force_401: Arc::new(AtomicBool::new(false)),
                push_calls: Arc::new(AtomicUsize::new(0)),
                pull_calls: Arc::new(AtomicUsize::new(0)),
                ws_connect_attempts: Arc::new(AtomicUsize::new(0)),
                snapshot_tasks: Arc::new(StdMutex::new(Vec::new())),
                tag_snapshot: Arc::new(StdMutex::new(None)),
                ws_tx,
            }
        }

        fn append_remote_op(&self, envelope: OpEnvelope) -> ServerOpRecord {
            let s = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let rec = ServerOpRecord {
                server_seq: s,
                received_at_ms: now_timestamp(),
                envelope,
            };
            self.server_log.lock().unwrap().push(rec.clone());
            rec
        }

        fn check_auth(&self, headers: &AxumHeaders) -> bool {
            if self.force_401.load(Ordering::Relaxed) {
                return false;
            }
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|val| val == format!("Bearer {}", self.expected_token))
        }
    }

    #[derive(Deserialize)]
    struct MockPullQuery {
        #[serde(default)]
        since: u64,
    }

    async fn mock_push(
        State(state): State<MockSyncServerState>,
        headers: AxumHeaders,
        Json(req): Json<SyncPushRequest>,
    ) -> impl IntoResponse {
        if !state.check_auth(&headers) {
            return (
                AxumStatus::UNAUTHORIZED,
                Json(json!({"code": "unauthorized"})),
            )
                .into_response();
        }
        if state.force_503.load(Ordering::Relaxed) {
            return (
                AxumStatus::SERVICE_UNAVAILABLE,
                Json(json!({"code": "unavailable"})),
            )
                .into_response();
        }
        state.push_calls.fetch_add(1, Ordering::Relaxed);
        assert!(req.ops.len() <= MAX_PUSH_BATCH_SIZE);

        let mut acks = Vec::new();
        let mut accepted = Vec::new();
        let mut duplicates = Vec::new();
        let mut rejected = Vec::new();

        for env in req.ops {
            if state.reject_op_ids.lock().unwrap().contains(&env.op_id) {
                acks.push(SyncPushAck {
                    op_id: env.op_id,
                    server_seq: 0,
                    status: PushOpStatus::Rejected,
                    error: Some(ApiError::new("permission_denied", "mock reject")),
                });
                rejected.push(json!({
                    "op_id": env.op_id,
                    "code": "permission_denied",
                    "reason": "mock reject",
                }));
                continue;
            }
            let inserted = state.seen_op_ids.lock().unwrap().insert(env.op_id);
            if inserted {
                let s = state.seq.fetch_add(1, Ordering::SeqCst) + 1;
                state.pushed_ops.lock().unwrap().push(env.clone());
                if let DomainAction::DeleteTag { tag_id } = env.action {
                    let mut snapshot = state.tag_snapshot.lock().unwrap();
                    let snapshot = snapshot
                        .as_mut()
                        .expect("legacy peer received a delete_tag");
                    let index = snapshot
                        .tags
                        .iter()
                        .position(|tag| tag.id == tag_id)
                        .unwrap();
                    let parent = snapshot.tags.remove(index).parent_id;
                    snapshot.metadata.parent_sources.insert(tag_id, parent);
                    snapshot.metadata.deletion_clocks.insert(
                        tag_id,
                        FieldStamp::new(env.timestamp_ms, 0, env.actor_id, env.op_id),
                    );
                } else {
                    state.server_log.lock().unwrap().push(ServerOpRecord {
                        server_seq: s,
                        received_at_ms: now_timestamp(),
                        envelope: env.clone(),
                    });
                }
                acks.push(SyncPushAck {
                    op_id: env.op_id,
                    server_seq: s,
                    status: PushOpStatus::Applied,
                    error: None,
                });
                accepted.push(env.op_id);
            } else {
                let s = state.seq.load(Ordering::SeqCst);
                acks.push(SyncPushAck {
                    op_id: env.op_id,
                    server_seq: s,
                    status: PushOpStatus::Duplicate,
                    error: None,
                });
                duplicates.push(env.op_id);
            }
        }

        let latest = state.seq.load(Ordering::SeqCst);
        (
            AxumStatus::OK,
            Json(json!({
                "protocol_version": PROTOCOL_VERSION,
                "accepted_op_ids": accepted,
                "duplicate_op_ids": duplicates,
                "rejected": rejected,
                "acks": acks,
                "latest_seq": latest,
                "server_cursor": latest,
                "server_time_ms": now_timestamp().as_millis(),
            })),
        )
            .into_response()
    }

    async fn mock_pull(
        State(state): State<MockSyncServerState>,
        headers: AxumHeaders,
        Query(q): Query<MockPullQuery>,
    ) -> impl IntoResponse {
        if !state.check_auth(&headers) {
            return (
                AxumStatus::UNAUTHORIZED,
                Json(json!({"code": "unauthorized"})),
            )
                .into_response();
        }
        if state.force_503.load(Ordering::Relaxed) {
            return (
                AxumStatus::SERVICE_UNAVAILABLE,
                Json(json!({"code": "unavailable"})),
            )
                .into_response();
        }
        if state.force_gone_once.swap(false, Ordering::SeqCst) {
            return (
                AxumStatus::GONE,
                Json(json!({"code": "resync_required", "message": "cursor compacted"})),
            )
                .into_response();
        }
        state.pull_calls.fetch_add(1, Ordering::Relaxed);
        let latest = state.seq.load(Ordering::SeqCst);
        let ops: Vec<ServerOpRecord> = state
            .server_log
            .lock()
            .unwrap()
            .iter()
            .filter(|rec| rec.server_seq > q.since)
            .cloned()
            .collect();
        let next = ops
            .last()
            .map(|r| r.server_seq)
            .unwrap_or(latest)
            .max(q.since);
        (
            AxumStatus::OK,
            Json(json!({
                "protocol_version": PROTOCOL_VERSION,
                "ops": ops,
                "revoked_scopes": [],
                "next_seq": next,
                "next_cursor": next,
                "has_more": false,
                "latest_seq": latest,
                "server_time_ms": now_timestamp().as_millis(),
            })),
        )
            .into_response()
    }

    async fn mock_snapshot(
        State(state): State<MockSyncServerState>,
        headers: AxumHeaders,
    ) -> impl IntoResponse {
        if !state.check_auth(&headers) {
            return (
                AxumStatus::UNAUTHORIZED,
                Json(json!({"code": "unauthorized"})),
            )
                .into_response();
        }
        let latest = state.seq.load(Ordering::SeqCst);
        let tasks = state.snapshot_tasks.lock().unwrap().clone();
        let tag_snapshot = state.tag_snapshot.lock().unwrap();
        let mut body = json!({
            "protocol_version": PROTOCOL_VERSION,
            "entities": {
                "tasks": tasks,
                "projects": [],
                "areas": [],
                "headings": [],
                "checklist_items": [],
                "tags": tag_snapshot.as_ref().map(|snapshot| snapshot.tags.as_slice()).unwrap_or_default(),
                "reminders": [],
                "repeat_templates": [],
                "external_refs": []
            },
            "user_task_plans": [],
            "order_entries": [],
            "shares": [],
            "latest_seq": latest,
            "compaction_watermark": 0,
            "server_time_ms": now_timestamp().as_millis(),
        });
        if let Some(snapshot) = tag_snapshot.as_ref() {
            body["tag_sync"] = json!(snapshot.metadata);
        }
        (AxumStatus::OK, Json(body)).into_response()
    }

    async fn mock_ws(
        ws: WebSocketUpgrade,
        State(state): State<MockSyncServerState>,
        headers: AxumHeaders,
    ) -> impl IntoResponse {
        state.ws_connect_attempts.fetch_add(1, Ordering::Relaxed);
        if !state.check_auth(&headers) {
            return (AxumStatus::UNAUTHORIZED, "unauthorized").into_response();
        }
        let rx = state.ws_tx.subscribe();
        ws.on_upgrade(move |socket| handle_mock_ws(socket, rx))
    }

    async fn handle_mock_ws(mut socket: WebSocket, mut rx: broadcast::Receiver<String>) {
        loop {
            tokio::select! {
                Ok(msg) = rx.recv() => {
                    if socket.send(AxumWsMessage::Text(msg.into())).await.is_err() {
                        break;
                    }
                }
                incoming = socket.recv() => {
                    match incoming {
                        Some(Ok(AxumWsMessage::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
    }

    async fn spawn_mock_server(state: MockSyncServerState) -> String {
        let app = Router::new()
            .route("/api/v1/sync/push", post(mock_push))
            .route("/api/v1/sync/pull", get(mock_pull))
            .route("/api/v1/sync/snapshot", get(mock_snapshot))
            .route("/api/v1/realtime/ws", get(mock_ws))
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    async fn dispatch_tag_action(
        storage: &SqliteStorage,
        action: DomainAction,
        user: UserId,
    ) -> Result<OpId, opending_core::DomainError> {
        let op_id = OpId::new();
        storage
            .dispatch_local_action(
                action,
                ActionMetadata {
                    op_id,
                    actor_id: ActorId::from_uuid(user.as_uuid()),
                    actor_type: ActorType::Human,
                    timestamp_ms: now_timestamp(),
                },
                ActionContext::default(),
            )
            .await?;
        Ok(op_id)
    }

    #[tokio::test]
    async fn tag_delete_legacy_holds_offline_delete_without_blocking_ordinary_writes() {
        let server = MockSyncServerState::new("legacy");
        let base_url = spawn_mock_server(server.clone()).await;
        let folder = std::env::temp_dir().join(format!("opending-tag-legacy-{}", Uuid::now_v7()));
        let path = folder.join("local.db");
        let storage = SqliteStorage::open(&path).unwrap();
        let owner = storage.ensure_user_id(None).await.unwrap();
        let victim = TagId::new();
        let survivor = TagId::new();
        let upsert = |tag_id| DomainAction::UpsertTag {
            tag_id,
            parent_id: None,
            name: "label".into(),
            shortcut_slot: None,
        };
        dispatch_tag_action(&storage, upsert(victim), owner)
            .await
            .unwrap();
        let pending_delete =
            dispatch_tag_action(&storage, DomainAction::DeleteTag { tag_id: victim }, owner)
                .await
                .unwrap();
        let later_write = dispatch_tag_action(&storage, upsert(survivor), owner)
            .await
            .unwrap();
        drop(storage);

        let storage = SqliteStorage::open(&path).unwrap();
        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            Arc::new(MemoryCredentialStore::new()),
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions::default(),
        );
        server.force_gone_once.store(true, Ordering::SeqCst);
        let status = worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("legacy".into()),
                user_id: Some(owner),
                disconnect: false,
            })
            .await
            .unwrap();
        assert_eq!(status.pending_ops, 1);
        let pending = storage.list_pending_outbox(2).await.unwrap();
        assert_eq!(pending[0].op_id, pending_delete);
        assert_eq!(
            server.pushed_ops.lock().unwrap().last().unwrap().op_id,
            later_write
        );
        assert!(
            server
                .pushed_ops
                .lock()
                .unwrap()
                .iter()
                .all(|op| !matches!(op.action, DomainAction::DeleteTag { .. }))
        );
        let check = storage.get_sync_meta().await.unwrap().tag_sync.unwrap();
        assert_eq!(check.owner_id, None);
        let before = storage.export_snapshot_json().await.unwrap();
        assert_eq!(
            storage
                .load_snapshot()
                .await
                .unwrap()
                .tags
                .iter()
                .map(|tag| tag.id)
                .collect::<Vec<_>>(),
            vec![survivor]
        );
        let err = dispatch_tag_action(
            &storage,
            DomainAction::DeleteTag { tag_id: survivor },
            owner,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("negotiated sync support"));
        assert_eq!(storage.export_snapshot_json().await.unwrap(), before);
        assert_eq!(
            storage.list_pending_outbox(2).await.unwrap()[0].op_id,
            pending_delete
        );
        worker.shutdown().await;
        drop(storage);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn tag_sync_negotiates_and_reconciles_push_after_offline_restart() {
        let server = MockSyncServerState::new("supported");
        let base_url = spawn_mock_server(server.clone()).await;
        let folder = std::env::temp_dir().join(format!("opending-tag-sync-{}", Uuid::now_v7()));
        let path = folder.join("local.db");
        let storage = SqliteStorage::open(&path).unwrap();
        let owner = storage.ensure_user_id(None).await.unwrap();
        let (victim, denied, downgraded) = (TagId::new(), TagId::new(), TagId::new());
        let ts = Timestamp::from_millis(10);
        *server.tag_snapshot.lock().unwrap() = Some(MockTagSnapshot {
            tags: [victim, denied, downgraded]
                .into_iter()
                .map(|id| Tag {
                    id,
                    name: id.to_string(),
                    parent_id: None,
                    shortcut_slot: None,
                    created_at: ts,
                    updated_at: ts,
                })
                .collect(),
            metadata: TagSyncMetadata {
                owner_id: owner,
                deletion_clocks: BTreeMap::new(),
                parent_clocks: BTreeMap::new(),
                parent_sources: BTreeMap::new(),
            },
        });
        let creds = Arc::new(MemoryCredentialStore::new());
        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds.clone(),
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions::default(),
        );
        worker
            .configure(SyncConfig {
                server_url: Some(base_url.clone()),
                access_token: Some("supported".into()),
                user_id: Some(owner),
                disconnect: false,
            })
            .await
            .unwrap();
        let proven = storage.get_sync_meta().await.unwrap().tag_sync.unwrap();
        assert_eq!(proven.owner_id, Some(owner));
        worker.shutdown().await;
        drop(storage);

        let storage = SqliteStorage::open(&path).unwrap();
        assert_eq!(
            storage.get_sync_meta().await.unwrap().tag_sync,
            Some(proven)
        );
        let accepted =
            dispatch_tag_action(&storage, DomainAction::DeleteTag { tag_id: victim }, owner)
                .await
                .unwrap();
        let rejected =
            dispatch_tag_action(&storage, DomainAction::DeleteTag { tag_id: denied }, owner)
                .await
                .unwrap();
        server.reject_op_ids.lock().unwrap().insert(rejected);
        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions::default(),
        );
        let status = worker.sync_now().await;
        assert_eq!(status.cursor, 1);
        assert_eq!(status.pending_ops, 0);
        assert_eq!(status.rejected_ops[0].op_id, rejected);
        assert_eq!(server.pushed_ops.lock().unwrap()[0].op_id, accepted);
        assert!(server.server_log.lock().unwrap().is_empty());
        let clocks = storage.load_field_clocks().await.unwrap();
        assert_eq!(
            clocks[&(EntityKind::Tag, victim.as_uuid(), FieldKey::Deleted)].op_id,
            accepted
        );
        assert!(!clocks.contains_key(&(EntityKind::Tag, denied.as_uuid(), FieldKey::Deleted)));
        let snapshot = storage.load_snapshot().await.unwrap();
        assert!(snapshot.tags.iter().any(|tag| tag.id == denied));
        assert!(snapshot.tags.iter().all(|tag| tag.id != victim));

        // The same server URL may be running a legacy deployment by the next push.
        *server.tag_snapshot.lock().unwrap() = None;
        let queued = dispatch_tag_action(
            &storage,
            DomainAction::DeleteTag { tag_id: downgraded },
            owner,
        )
        .await
        .unwrap();
        let status = worker.sync_now().await;
        assert_eq!(status.pending_ops, 1);
        assert_eq!(
            storage.list_pending_outbox(1).await.unwrap()[0].op_id,
            queued
        );
        assert_eq!(server.pushed_ops.lock().unwrap().len(), 1);
        assert_eq!(
            storage
                .get_sync_meta()
                .await
                .unwrap()
                .tag_sync
                .unwrap()
                .owner_id,
            None
        );
        worker.shutdown().await;
        drop(storage);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn backoff_and_ws_url_helpers_behave_deterministically() {
        assert_eq!(
            build_ws_url("https://sync.opending.dev/"),
            "wss://sync.opending.dev/api/v1/realtime/ws"
        );
        assert_eq!(
            build_ws_url("http://127.0.0.1:8080"),
            "ws://127.0.0.1:8080/api/v1/realtime/ws"
        );
        let base = Duration::from_millis(100);
        let max = Duration::from_millis(500);
        assert_eq!(compute_backoff(base, max, 1), Duration::from_millis(100));
        assert_eq!(compute_backoff(base, max, 2), Duration::from_millis(200));
        assert_eq!(compute_backoff(base, max, 3), Duration::from_millis(400));
        assert_eq!(compute_backoff(base, max, 4), Duration::from_millis(500));
    }

    #[tokio::test]
    async fn offline_commit_flushes_in_background_and_receives_live_ws_delta() {
        let server_state = MockSyncServerState::new("pat_live_test_token");
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        let state_events = Arc::new(StdMutex::new(Vec::<StateChangedEvent>::new()));
        let status_events = Arc::new(StdMutex::new(Vec::<SyncStatusSnapshot>::new()));
        let se_clone = state_events.clone();
        let st_clone = status_events.clone();
        let sink = Arc::new(CallbackSyncEventSink::new(
            move |e| se_clone.lock().unwrap().push(e.clone()),
            move |s| st_clone.lock().unwrap().push(s.clone()),
        ));

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds.clone(),
            sink,
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(25),
                max_backoff: Duration::from_millis(100),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        // 1. Commit Quick Entry task + a rejected op OFFLINE before remote sync is configured.
        let local_task_id = TaskId::new();
        let accepted_op_id = OpId::new();
        let rejected_op_id = OpId::new();
        server_state
            .reject_op_ids
            .lock()
            .unwrap()
            .insert(rejected_op_id);

        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: local_task_id,
                    title: "Captured offline via Quick Entry".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: Some(15),
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: accepted_op_id,
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_100_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        storage
            .dispatch_local_action(
                DomainAction::UpdateTaskContent {
                    task_id: local_task_id,
                    title: Some("Will be rejected by mock server".to_string()),
                    notes: None,
                    assignee_id: opending_core::FieldPatch::Unchanged,
                    source_url: opending_core::FieldPatch::Unchanged,
                },
                ActionMetadata {
                    op_id: rejected_op_id,
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_101_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();
        assert_eq!(storage.count_pending_outbox().await.unwrap(), 2);

        // 2. Configure remote sync (token stored in CredentialStore, NOT SQLite!).
        let status = worker
            .configure(SyncConfig {
                server_url: Some(base_url.clone()),
                access_token: Some("pat_live_test_token".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();

        assert!(status.remote_configured);
        assert_eq!(
            creds.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some("pat_live_test_token")
        );
        assert_eq!(storage.count_pending_outbox().await.unwrap(), 0);
        assert_eq!(storage.list_rejected_outbox().await.unwrap().len(), 1);
        assert_eq!(server_state.pushed_ops.lock().unwrap().len(), 1);
        assert_eq!(
            server_state.pushed_ops.lock().unwrap()[0].op_id,
            accepted_op_id
        );

        // 3. Wait for WebSocket transport to connect.
        let mut ws_connected = false;
        for _ in 0..40 {
            if worker.status().transport == RealtimeTransportState::Websocket {
                ws_connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(ws_connected, "expected WebSocket transport to connect");

        // 4. Broadcast a contiguous remote delta (seq 2 after local cursor 1) over /api/v1/realtime/ws.
        let remote_task_id = TaskId::new();
        let remote_env = OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id: ActorId::new(),
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(1_764_288_200_000),
            client_seq: 1,
            action: DomainAction::CreateTask {
                task_id: remote_task_id,
                title: "Arrived live over WebSocket".to_string(),
                notes: "Remote device capture".to_string(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: Vec::new(),
            },
        };
        let rec = server_state.append_remote_op(remote_env);
        assert_eq!(rec.server_seq, 2);
        let ws_frame = json!({
            "type": "ops_available",
            "latest_seq": rec.server_seq,
            "ops": [rec]
        });
        server_state.ws_tx.send(ws_frame.to_string()).unwrap();

        // Wait for remote delta to be applied to SQLite and trigger state-changed callback.
        let mut received_remote = false;
        for _ in 0..40 {
            let snap = storage.load_snapshot().await.unwrap();
            if snap.tasks.iter().any(|t| t.id == remote_task_id) {
                received_remote = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(received_remote, "remote WS task must persist into SQLite");
        assert!(
            state_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.source == StateChangeSource::Remote
                    && e.affected_ids.contains(&remote_task_id.to_string())),
            "expected opending://state-changed callback for remote WS delta"
        );
        assert_eq!(storage.get_sync_meta().await.unwrap().cursor, 2);

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn gone_410_recovers_snapshot_while_preserving_unpushed_outbox() {
        let server_state = MockSyncServerState::new("pat_gone_test");
        server_state.seq.store(50, Ordering::SeqCst);
        let server_user = UserId::new();
        let server_task_id = TaskId::new();
        let now = Timestamp::from_millis(1_764_288_300_000);
        server_state.snapshot_tasks.lock().unwrap().push(Task {
            id: server_task_id,
            title: "Server snapshot task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            lifecycle: opending_core::LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: server_user,
            updated_by: server_user,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        });
        server_state.force_gone_once.store(true, Ordering::SeqCst);
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        let state_events = Arc::new(StdMutex::new(Vec::<StateChangedEvent>::new()));
        let se_clone = state_events.clone();
        let sink = Arc::new(CallbackSyncEventSink::new(
            move |e| se_clone.lock().unwrap().push(e.clone()),
            |_| {},
        ));

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            sink,
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(80),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        // Configure and trigger pull which returns 410 Gone -> triggers snapshot recovery.
        let local_task_id = TaskId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: local_task_id,
                    title: "Local offline edit before 410".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: Some(CalendarDate::new(2026, 12, 10).unwrap()),
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_301_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_gone_test".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();

        let snap = storage.load_snapshot().await.unwrap();
        assert!(
            snap.tasks.iter().any(|t| t.id == server_task_id),
            "snapshot task must be loaded after 410 recovery"
        );
        assert!(
            state_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.source == StateChangeSource::SnapshotRecovery)
        );
        assert!(storage.get_sync_meta().await.unwrap().cursor >= 50);

        // Directly verify replace_snapshot_preserving_outbox keeps unpushed local op intact!
        let unpushed_task_id = TaskId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: unpushed_task_id,
                    title: "Unpushed task preserved across snapshot reset".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_302_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        let preserved = storage
            .replace_snapshot_preserving_outbox(Snapshot::default(), 75, now_timestamp())
            .await
            .unwrap();
        assert_eq!(preserved, 1);
        assert_eq!(storage.count_pending_outbox().await.unwrap(), 1);
        assert!(
            storage
                .load_snapshot()
                .await
                .unwrap()
                .tasks
                .iter()
                .any(|t| t.id == unpushed_task_id)
        );

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn server_5xx_backs_off_without_blocking_local_writes() {
        let server_state = MockSyncServerState::new("pat_503_test");
        server_state.force_503.store(true, Ordering::SeqCst);
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(40),
                max_backoff: Duration::from_millis(160),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(2),
            },
        );

        let status = worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_503_test".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();
        assert!(matches!(status.state, SyncLifecycleState::Error { .. }));

        // Local writes succeed immediately while server is returning 503.
        let started = std::time::Instant::now();
        let task_id = TaskId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Instant local write during 503 outage".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_400_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();
        assert!(started.elapsed().as_millis() < 10);
        worker.notify_local_mutation();

        // Recover server and verify automatic backoff retry flushes outbox!
        server_state.force_503.store(false, Ordering::SeqCst);
        let mut flushed = false;
        for _ in 0..40 {
            if storage.count_pending_outbox().await.unwrap() == 0 {
                flushed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            flushed,
            "backoff retry must flush pending outbox once server recovers"
        );
        assert!(!server_state.pushed_ops.lock().unwrap().is_empty());

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn push_batches_outbox_in_chunks_of_at_most_200() {
        let server_state = MockSyncServerState::new("pat_batch_test");
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        for i in 0..205 {
            storage
                .dispatch_local_action(
                    DomainAction::CreateTask {
                        task_id: TaskId::new(),
                        title: format!("Batch task {i}"),
                        notes: String::new(),
                        processing: ProcessingState::Inbox,
                        parent: None,
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: Vec::new(),
                    },
                    ActionMetadata {
                        op_id: OpId::new(),
                        actor_id,
                        actor_type: ActorType::Human,
                        timestamp_ms: Timestamp::from_millis(1_764_288_500_000 + i),
                    },
                    ActionContext::default(),
                )
                .await
                .unwrap();
        }
        assert_eq!(storage.count_pending_outbox().await.unwrap(), 205);

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(80),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_batch_test".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();

        assert_eq!(storage.count_pending_outbox().await.unwrap(), 0);
        assert_eq!(server_state.pushed_ops.lock().unwrap().len(), 205);
        assert_eq!(server_state.push_calls.load(Ordering::Relaxed), 2);

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn push_does_not_skip_concurrent_remote_ops_before_latest_seq() {
        let server_state = MockSyncServerState::new("pat_concurrent_push");

        // Another device committed ops at server_seq 1, 2, 3 while this client was offline at cursor=0.
        let remote_actor = ActorId::new();
        let mut remote_task_ids = Vec::new();
        for i in 1..=3u64 {
            let tid = TaskId::new();
            remote_task_ids.push(tid);
            server_state.append_remote_op(OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: OpId::new(),
                actor_id: remote_actor,
                actor_type: ActorType::Human,
                timestamp_ms: Timestamp::from_millis(1_764_288_600_000 + i as i64),
                client_seq: i,
                action: DomainAction::CreateTask {
                    task_id: tid,
                    title: format!("Remote concurrent task #{i}"),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
            });
        }
        assert_eq!(server_state.seq.load(Ordering::SeqCst), 3);

        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        // Local client commits its own task offline (server will assign seq=4 on push).
        let local_task_id = TaskId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: local_task_id,
                    title: "Local offline task assigned seq 4".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_600_050),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(80),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_concurrent_push".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();

        // Push returned latest_seq=4, yet pull MUST have queried since=0 and fetched ALL 3 remote ops!
        let snap = storage.load_snapshot().await.unwrap();
        assert!(snap.tasks.iter().any(|t| t.id == local_task_id));
        for tid in &remote_task_ids {
            assert!(
                snap.tasks.iter().any(|t| t.id == *tid),
                "concurrent remote task {tid} must not be skipped after push"
            );
        }
        assert_eq!(storage.get_sync_meta().await.unwrap().cursor, 4);

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn non_contiguous_ws_frame_triggers_pull_catchup_without_skipping_gaps() {
        let server_state = MockSyncServerState::new("pat_ws_gap");
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(80),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        // Initial local op pushed -> server_seq = 1, client cursor = 1.
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: TaskId::new(),
                    title: "Baseline synced task".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_700_000),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_ws_gap".to_string()),
                user_id: Some(user_id),
                disconnect: false,
            })
            .await
            .unwrap();
        assert_eq!(storage.get_sync_meta().await.unwrap().cursor, 1);

        // Wait for WS connection.
        for _ in 0..40 {
            if worker.status().transport == RealtimeTransportState::Websocket {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(worker.status().transport, RealtimeTransportState::Websocket);

        // Server commits ops 2, 3, and 4, but WS only delivers seq=4 (a gap over 2..=3).
        let remote_actor = ActorId::new();
        let mut gap_task_ids = Vec::new();
        let mut last_rec = None;
        for i in 2..=4u64 {
            let tid = TaskId::new();
            gap_task_ids.push(tid);
            last_rec = Some(server_state.append_remote_op(OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: OpId::new(),
                actor_id: remote_actor,
                actor_type: ActorType::Human,
                timestamp_ms: Timestamp::from_millis(1_764_288_700_000 + i as i64),
                client_seq: i,
                action: DomainAction::CreateTask {
                    task_id: tid,
                    title: format!("Gap task seq={i}"),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
            }));
        }
        let pulls_before = server_state.pull_calls.load(Ordering::Relaxed);
        let rec4 = last_rec.unwrap();
        assert_eq!(rec4.server_seq, 4);

        let ws_frame = json!({
            "type": "ops_available",
            "latest_seq": 4,
            "ops": [rec4]
        });
        server_state.ws_tx.send(ws_frame.to_string()).unwrap();

        // Worker must detect gap (4 > 1+1), run HTTP /sync/pull?since=1, and persist ALL of 2, 3, 4.
        let mut caught_up = false;
        for _ in 0..40 {
            let snap = storage.load_snapshot().await.unwrap();
            if gap_task_ids
                .iter()
                .all(|tid| snap.tasks.iter().any(|t| t.id == *tid))
            {
                caught_up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            caught_up,
            "non-contiguous WS frame must trigger pull catch-up for missed seqs"
        );
        assert!(server_state.pull_calls.load(Ordering::Relaxed) > pulls_before);
        assert_eq!(storage.get_sync_meta().await.unwrap().cursor, 4);

        worker.shutdown().await;
    }

    #[tokio::test]
    async fn ws_loop_skips_when_token_missing_and_stops_on_401_auth_expired() {
        let server_state = MockSyncServerState::new("pat_valid_token");
        let base_url = spawn_mock_server(server_state.clone()).await;

        let storage = SqliteStorage::open_in_memory().unwrap();
        let creds = Arc::new(MemoryCredentialStore::new());

        let worker = SyncWorkerHandle::spawn(
            storage.clone(),
            creds,
            Arc::new(NoopSyncEventSink),
            SyncWorkerOptions {
                base_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(80),
                periodic_interval: Duration::from_secs(60),
                request_timeout: Duration::from_secs(5),
            },
        );

        // 1. Configure server_url WITHOUT a token -> WS loop must NOT be spawned.
        let status = worker
            .configure(SyncConfig {
                server_url: Some(base_url.clone()),
                access_token: None,
                user_id: None,
                disconnect: false,
            })
            .await
            .unwrap();
        assert!(matches!(
            status.state,
            SyncLifecycleState::AuthExpired { .. }
        ));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            server_state.ws_connect_attempts.load(Ordering::Relaxed),
            0,
            "WS must not connect when access_token is missing"
        );
        assert_eq!(
            worker.status().transport,
            RealtimeTransportState::Disconnected
        );

        // 2. Configure with a valid token -> WS connects.
        worker
            .configure(SyncConfig {
                server_url: Some(base_url),
                access_token: Some("pat_valid_token".to_string()),
                user_id: None,
                disconnect: false,
            })
            .await
            .unwrap();
        for _ in 0..40 {
            if worker.status().transport == RealtimeTransportState::Websocket {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(worker.status().transport, RealtimeTransportState::Websocket);

        // 3. Server revokes token (401) -> triggering sync sets auth_paused and stops WS loop!
        server_state.force_401.store(true, Ordering::SeqCst);
        let expired_status = worker.sync_now().await;
        assert!(matches!(
            expired_status.state,
            SyncLifecycleState::AuthExpired { .. }
        ));
        assert_eq!(
            worker.status().transport,
            RealtimeTransportState::Disconnected
        );
        let attempts_after_pause = server_state.ws_connect_attempts.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            server_state.ws_connect_attempts.load(Ordering::Relaxed),
            attempts_after_pause,
            "WS loop must stay stopped while auth_paused is active"
        );

        worker.shutdown().await;
    }

    #[test]
    fn uuid_v7_device_id_not_empty() {
        let id = Uuid::now_v7().to_string();
        assert!(!id.is_empty());
    }
}
