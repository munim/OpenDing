//! Tauri v2 IPC commands bridging the desktop webview to native `opending-core`,
//! local SQLite WAL storage, and the background sync worker.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::OnceLock;

use opending_core::reducer::ActionContext;
use opending_core::{
    ActionMetadata, ActorCapabilities, ActorId, ActorType, CalendarDate, DomainAction, OpId,
    StoragePort, StorageTransaction, Timestamp, UserId,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use url::Url;

use crate::DesktopState;
use crate::hud;
use crate::storage::CredentialStore;
use crate::storage::sqlite::{current_utc_date, now_timestamp};
use crate::storage::{ClientViewKind, ClientViewQuery, DispatchResult, SqliteStorage};
use crate::sync_worker::{StateChangeSource, StateChangedEvent, SyncConfig};

/// Keyring account key storing the desktop HTTP auth session cookie scoped to a server origin.
pub const SESSION_COOKIE_ACCOUNT: &str = "auth_session_cookie";

/// Request payload accepted by [`auth_http_request`].
#[derive(Debug, Clone, Deserialize)]
pub struct AuthHttpRequestPayload {
    /// HTTP method (`GET`, `POST`, `DELETE`, `PUT`, `PATCH`).
    pub method: String,
    /// Full `http://` or `https://` target URL.
    pub url: String,
    /// Optional JSON request body string.
    #[serde(default)]
    pub body: Option<String>,
    /// Optional additional HTTP request headers.
    #[serde(default)]
    pub headers: Option<HashMap<String, String>>,
}

/// Response payload returned by [`auth_http_request`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthHttpResponsePayload {
    /// HTTP status code (e.g. 200, 201, 401, 409).
    pub status: u16,
    /// Canonical HTTP reason phrase.
    pub status_text: String,
    /// Response body UTF-8 text.
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOriginCookie {
    origin: String,
    token: String,
}

fn normalized_http_origin(raw_url: &str) -> Result<String, String> {
    let parsed = Url::parse(raw_url.trim()).map_err(|err| format!("invalid server URL: {err}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("server URL must use http:// or https://".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "server URL is missing host".to_string())?
        .to_ascii_lowercase();
    let default_port = if scheme == "https" { 443 } else { 80 };
    match parsed.port() {
        Some(port) if port != default_port => Ok(format!("{scheme}://{host}:{port}")),
        _ => Ok(format!("{scheme}://{host}")),
    }
}

fn extract_set_cookie_session(headers: &reqwest::header::HeaderMap) -> Option<Option<String>> {
    let mut result: Option<Option<String>> = None;
    for value in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        let mut parts = raw.split(';');
        let Some(first) = parts.next() else {
            continue;
        };
        let Some((name, cookie_val)) = first.split_once('=') else {
            continue;
        };
        if name.trim() != "opending_session" {
            continue;
        }
        let val = cookie_val.trim();
        let expired = parts.any(|attr| {
            let trimmed = attr.trim().to_ascii_lowercase();
            trimmed == "max-age=0" || trimmed.starts_with("max-age=-")
        });
        if val.is_empty() || expired {
            result = Some(None);
        } else {
            result = Some(Some(val.to_string()));
        }
    }
    result
}

fn shared_auth_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))
    }) {
        Ok(client) => Ok(client),
        Err(err) => Err(err.clone()),
    }
}

fn is_restricted_proxy_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host" | "cookie" | "origin" | "referer" | "content-length"
    )
}

/// Executes a native HTTP auth API request via `reqwest`, bypassing WebView CORS/SameSite
/// restrictions on desktop while scoping stored `opending_session` cookies strictly to their origin.
pub async fn execute_auth_http_request(
    credentials: &dyn CredentialStore,
    payload: AuthHttpRequestPayload,
) -> Result<AuthHttpResponsePayload, String> {
    let trimmed_url = payload.url.trim();
    let origin = normalized_http_origin(trimmed_url)?;
    let parsed_url = Url::parse(trimmed_url).map_err(|err| format!("invalid server URL: {err}"))?;
    let method = reqwest::Method::from_bytes(payload.method.trim().to_ascii_uppercase().as_bytes())
        .map_err(|err| format!("invalid HTTP method: {err}"))?;

    let client = shared_auth_http_client()?;

    let mut req = client
        .request(method.clone(), trimmed_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::ORIGIN, &origin);

    let mut has_custom_content_type = false;
    if let Some(extra_headers) = payload.headers {
        for (name, value) in extra_headers {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty() || is_restricted_proxy_header(trimmed_name) {
                continue;
            }
            if trimmed_name.eq_ignore_ascii_case("content-type") {
                has_custom_content_type = true;
            }
            if let (Ok(header_name), Ok(header_val)) = (
                reqwest::header::HeaderName::from_bytes(trimmed_name.as_bytes()),
                reqwest::header::HeaderValue::from_str(value.trim()),
            ) {
                req = req.header(header_name, header_val);
            }
        }
    }

    let stored_for_origin = credentials
        .get_secret(SESSION_COOKIE_ACCOUNT)
        .ok()
        .flatten()
        .and_then(|raw_saved| serde_json::from_str::<StoredOriginCookie>(&raw_saved).ok())
        .filter(|saved| saved.origin == origin && !saved.token.trim().is_empty());

    if let Some(saved) = &stored_for_origin {
        req = req.header(
            reqwest::header::COOKIE,
            format!("opending_session={}", saved.token.trim()),
        );
    }

    if let Some(body) = payload.body {
        if !has_custom_content_type {
            req = req.header(reqwest::header::CONTENT_TYPE, "application/json");
        }
        req = req.body(body);
    }

    let is_logout_request = method == reqwest::Method::POST
        && parsed_url.path().trim_end_matches('/') == "/api/v1/auth/logout";

    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            // Ensure offline sign-out never leaves a stale native session cookie in the keyring.
            if is_logout_request && stored_for_origin.is_some() {
                let _ = credentials.delete_secret(SESSION_COOKIE_ACCOUNT);
            }
            return Err(format!("unable to reach server at {origin}: {err}"));
        }
    };

    if let Some(cookie_update) = extract_set_cookie_session(resp.headers()) {
        match cookie_update {
            Some(token) => {
                if let Ok(serialized) = serde_json::to_string(&StoredOriginCookie { origin, token })
                {
                    let _ = credentials.set_secret(SESSION_COOKIE_ACCOUNT, &serialized);
                }
            }
            None => {
                let _ = credentials.delete_secret(SESSION_COOKIE_ACCOUNT);
            }
        }
    } else if is_logout_request && resp.status().is_success() && stored_for_origin.is_some() {
        let _ = credentials.delete_secret(SESSION_COOKIE_ACCOUNT);
    }

    let status = resp.status();
    let status_text = status.canonical_reason().unwrap_or("").to_string();
    let body = resp
        .text()
        .await
        .map_err(|err| format!("failed to read server response: {err}"))?;

    Ok(AuthHttpResponsePayload {
        status: status.as_u16(),
        status_text,
        body,
    })
}

/// Fixed logical width of the Quick Entry floating overlay window.
pub const QUICK_ENTRY_WIDTH: f64 = hud::HUD_WIDTH;
/// Minimum allowed Quick Entry logical height.
pub const QUICK_ENTRY_MIN_HEIGHT: f64 = hud::HUD_MIN_HEIGHT;
/// Maximum allowed Quick Entry logical height.
pub const QUICK_ENTRY_MAX_HEIGHT: f64 = hud::HUD_MAX_HEIGHT;

/// Optional initialization configuration accepted by [`engine_init`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EngineInitConfig {
    /// Optional explicit user UUID to persist in `sync_meta`.
    #[serde(default, alias = "userId")]
    pub user_id: Option<UserId>,
}

/// Initialization payload returned by [`engine_init`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineInitResponse {
    /// Persisted local/authenticated user identifier.
    pub user_id: UserId,
    /// Stable per-device sync identifier.
    pub device_id: String,
    /// Native `opending-core` version string.
    pub version: String,
}

/// Partial action metadata accepted inside a dispatch envelope.
#[derive(Debug, Clone, Default, Deserialize)]
struct PartialActionMetadata {
    op_id: Option<OpId>,
    actor_id: Option<ActorId>,
    actor_type: Option<ActorType>,
    timestamp_ms: Option<Timestamp>,
}

/// Envelope accepted by [`engine_dispatch`].
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum DispatchPayload {
    /// Full action envelope with optional metadata, capabilities, and local calendar date.
    Envelope {
        action: DomainAction,
        #[serde(default)]
        meta: PartialActionMetadata,
        #[serde(default)]
        capabilities: ActorCapabilities,
        #[serde(default)]
        today: Option<CalendarDate>,
    },
    /// Bare [`DomainAction`] (synthesizes local human actor metadata).
    Action(DomainAction),
}

/// Legacy M0 response type preserved for crate compatibility.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchResponse {
    /// Operation identifier recorded in the local op-log.
    pub op_id: OpId,
    /// Whether the action passed validation and was durably queued.
    pub accepted: bool,
}

/// Tagged query request accepted by [`engine_query`].
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TaggedEngineQuery {
    /// Returns crate metadata from `opending-core`.
    Info,
    /// Loads the complete workspace snapshot from SQLite.
    Snapshot,
    /// Lists all tasks in local SQLite storage.
    Tasks,
    /// Lists all projects in local SQLite storage.
    Projects,
    /// Lists all areas in local SQLite storage.
    Areas,
    /// Lists all tags in local SQLite storage.
    Tags,
    /// Lists all unsynced local op-log entries.
    UnsyncedOplog,
    /// Evaluates a smart-list [`ClientViewQuery`] natively via `opending_core::query`.
    View {
        view: ClientViewKind,
        #[serde(default)]
        today: Option<CalendarDate>,
        #[serde(default)]
        user_id: Option<UserId>,
    },
    /// Returns durable sync metadata (`cursor`, `device_id`, `user_id`, `server_url`).
    SyncMeta,
}

/// Flexible query input accepted by [`engine_query`].
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum EngineQuery {
    Tagged(TaggedEngineQuery),
    ClientView(ClientViewQuery),
}

/// Initializes local desktop engine identity and returns persisted `user_id` & `device_id`.
pub async fn init_engine(
    storage: &SqliteStorage,
    config_json: Option<&str>,
) -> Result<String, String> {
    let config: EngineInitConfig = match config_json.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            serde_json::from_str(raw).map_err(|err| format!("invalid init config JSON: {err}"))?
        }
        None => EngineInitConfig::default(),
    };

    let user_id = storage
        .ensure_user_id(config.user_id)
        .await
        .map_err(|err| err.to_string())?;
    let meta = storage
        .get_sync_meta()
        .await
        .map_err(|err| err.to_string())?;

    serde_json::to_string(&EngineInitResponse {
        user_id,
        device_id: meta.device_id,
        version: opending_core::version().to_string(),
    })
    .map_err(|err| format!("failed to serialize init response: {err}"))
}

/// Validates, reduces, and commits a domain action JSON payload into local SQLite storage,
/// returning a full [`DispatchResult`] JSON payload matching the `EngineClient` contract.
pub async fn dispatch_action(storage: &SqliteStorage, action_json: &str) -> Result<String, String> {
    let result = dispatch_action_structured(storage, action_json).await?;
    serde_json::to_string(&result)
        .map_err(|err| format!("failed to serialize dispatch result: {err}"))
}

async fn dispatch_action_structured(
    storage: &SqliteStorage,
    action_json: &str,
) -> Result<DispatchResult, String> {
    let payload: DispatchPayload =
        serde_json::from_str(action_json).map_err(|err| format!("invalid action JSON: {err}"))?;

    let default_user = storage
        .ensure_user_id(None)
        .await
        .map_err(|err| err.to_string())?;
    let default_actor = ActorId::from_uuid(default_user.as_uuid());

    let (meta, action, ctx) = match payload {
        DispatchPayload::Envelope {
            action,
            meta,
            capabilities,
            today,
        } => (
            ActionMetadata {
                op_id: meta.op_id.unwrap_or_else(OpId::new),
                actor_id: meta.actor_id.unwrap_or(default_actor),
                actor_type: meta.actor_type.unwrap_or(ActorType::Human),
                timestamp_ms: meta.timestamp_ms.unwrap_or_else(now_timestamp),
            },
            action,
            ActionContext {
                capabilities,
                today,
            },
        ),
        DispatchPayload::Action(action) => (
            ActionMetadata {
                op_id: OpId::new(),
                actor_id: default_actor,
                actor_type: ActorType::Human,
                timestamp_ms: now_timestamp(),
            },
            action,
            ActionContext::default(),
        ),
    };

    storage
        .dispatch_local_action(action, meta, ctx)
        .await
        .map_err(|err| err.to_string())
}

/// Executes a read-only query JSON request against native `opending-core` and local SQLite storage.
pub async fn query_engine(storage: &SqliteStorage, query_json: &str) -> Result<String, String> {
    let query: EngineQuery =
        serde_json::from_str(query_json).map_err(|err| format!("invalid query JSON: {err}"))?;

    match query {
        EngineQuery::Tagged(TaggedEngineQuery::Info) => {
            serde_json::to_string(&opending_core::info()).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::Snapshot) => storage
            .export_snapshot_json()
            .await
            .map_err(|err| err.to_string()),
        EngineQuery::Tagged(TaggedEngineQuery::Tasks) => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let tasks = tx.list_tasks().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&tasks).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::Projects) => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let projects = tx.list_projects().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&projects).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::Areas) => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let areas = tx.list_areas().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&areas).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::Tags) => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let tags = tx.list_tags().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&tags).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::UnsyncedOplog) => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let entries = tx
                .list_unsynced_oplog()
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&entries).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::SyncMeta) => {
            let meta = storage
                .get_sync_meta()
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&meta).map_err(|err| err.to_string())
        }
        EngineQuery::Tagged(TaggedEngineQuery::View {
            view,
            today,
            user_id,
        }) => {
            let snapshot = storage
                .query_client_view(&ClientViewQuery {
                    view,
                    today,
                    user_id,
                })
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&snapshot).map_err(|err| err.to_string())
        }
        EngineQuery::ClientView(view_query) => {
            let snapshot = storage
                .query_client_view(&view_query)
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&snapshot).map_err(|err| err.to_string())
        }
    }
}

/// Evaluates a smart-list [`ClientViewQuery`] JSON string and returns a [`crate::storage::ViewSnapshot`] JSON string.
pub async fn query_view(storage: &SqliteStorage, query_json: &str) -> Result<String, String> {
    let query: ClientViewQuery = serde_json::from_str(query_json)
        .map_err(|err| format!("invalid view query JSON: {err}"))?;
    let snapshot = storage
        .query_client_view(&query)
        .await
        .map_err(|err| err.to_string())?;
    serde_json::to_string(&snapshot).map_err(|err| err.to_string())
}

/// Exports the full workspace [`opending_core::Snapshot`] as JSON.
pub async fn export_json(storage: &SqliteStorage) -> Result<String, String> {
    storage
        .export_snapshot_json()
        .await
        .map_err(|err| err.to_string())
}

/// Validates and imports a full workspace [`opending_core::Snapshot`] JSON payload into SQLite.
pub async fn import_json(storage: &SqliteStorage, payload: &str) -> Result<String, String> {
    let summary = storage
        .import_snapshot_json(payload)
        .await
        .map_err(|err| err.to_string())?;
    serde_json::to_string(&summary).map_err(|err| err.to_string())
}

/// Parses natural-language Quick Entry text natively using `opending_core::parser`.
pub async fn parse_quick_entry(
    storage: &SqliteStorage,
    input: &str,
    today_iso: Option<&str>,
) -> Result<String, String> {
    let today = match today_iso.map(str::trim).filter(|s| !s.is_empty()) {
        Some(iso) => CalendarDate::from_str(iso).map_err(|err| err.to_string())?,
        None => current_utc_date(),
    };
    let parsed = storage
        .parse_quick_entry(input, today)
        .await
        .map_err(|err| err.to_string())?;
    serde_json::to_string(&parsed).map_err(|err| err.to_string())
}

/// Validates and clamps a Quick Entry window target height.
pub fn validate_quick_entry_height(height: f64) -> Result<f64, String> {
    if !height.is_finite() || height <= 0.0 {
        return Err(format!("invalid quick-entry height: {height}"));
    }
    Ok(height.clamp(QUICK_ENTRY_MIN_HEIGHT, QUICK_ENTRY_MAX_HEIGHT))
}

// ============================================================================
// Tauri v2 IPC Commands
// ============================================================================

/// Tauri command initializing local desktop engine identity (`user_id`, `device_id`, `version`).
#[tauri::command]
pub async fn engine_init(
    config_json: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    init_engine(state.storage(), config_json.as_deref()).await
}

/// Tauri command dispatching a domain action JSON string through native `opending-core`,
/// committing atomically to SQLite WAL, signaling the background sync worker, and
/// broadcasting `opending://state-changed` to open windows.
#[tauri::command]
pub async fn engine_dispatch(
    action_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    let result = dispatch_action_structured(state.storage(), &action_json).await?;
    let cursor = state
        .storage()
        .get_sync_meta()
        .await
        .map(|m| m.cursor)
        .unwrap_or(0);

    state.notify_local_mutation(&StateChangedEvent {
        source: StateChangeSource::Local,
        op_id: Some(result.op.meta.op_id),
        affected_ids: result.affected_ids.clone(),
        cursor,
        timestamp_ms: now_timestamp(),
    });

    serde_json::to_string(&result)
        .map_err(|err| format!("failed to serialize dispatch result: {err}"))
}

/// Tauri command executing a read-only engine query JSON string.
#[tauri::command]
pub async fn engine_query(
    query_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    query_engine(state.storage(), &query_json).await
}

/// Tauri command evaluating a smart-list [`ClientViewQuery`] JSON string.
#[tauri::command]
pub async fn engine_query_view(
    query_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    query_view(state.storage(), &query_json).await
}

/// Tauri command exporting the full workspace snapshot as JSON.
#[tauri::command]
pub async fn engine_export_json(state: State<'_, DesktopState>) -> Result<String, String> {
    export_json(state.storage()).await
}

/// Tauri command importing a full workspace snapshot JSON payload into SQLite.
#[tauri::command]
pub async fn engine_import_json(
    payload: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    let summary_json = import_json(state.storage(), &payload).await?;
    let cursor = state
        .storage()
        .get_sync_meta()
        .await
        .map(|m| m.cursor)
        .unwrap_or(0);
    state.emit_state_changed(&StateChangedEvent {
        source: StateChangeSource::Import,
        op_id: None,
        affected_ids: Vec::new(),
        cursor,
        timestamp_ms: now_timestamp(),
    });
    Ok(summary_json)
}

/// Tauri command parsing Quick Entry shorthand natively via `opending_core::parser`.
#[tauri::command]
pub async fn engine_parse_quick_entry(
    input: String,
    today_iso: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    parse_quick_entry(state.storage(), &input, today_iso.as_deref()).await
}

/// Tauri command configuring or disconnecting the native background sync worker.
#[tauri::command]
pub async fn sync_configure(
    config_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    let config: SyncConfig = serde_json::from_str(&config_json)
        .map_err(|err| format!("invalid sync config JSON: {err}"))?;
    let status = state.configure_sync(config).await?;
    serde_json::to_string(&status).map_err(|err| err.to_string())
}

/// Tauri command triggering an immediate background push+pull sync cycle.
#[tauri::command]
pub async fn sync_trigger(state: State<'_, DesktopState>) -> Result<String, String> {
    let status = state.trigger_sync().await;
    serde_json::to_string(&status).map_err(|err| err.to_string())
}

/// Tauri command returning the current background sync worker status snapshot.
#[tauri::command]
pub async fn sync_status(state: State<'_, DesktopState>) -> Result<String, String> {
    let status = state.sync_status().await;
    serde_json::to_string(&status).map_err(|err| err.to_string())
}

/// Tauri command hiding the pre-warmed `quick-entry` overlay window.
#[tauri::command]
pub fn qe_hide(app: AppHandle) -> Result<(), String> {
    hud::hide_quick_entry(&app)
}

/// Tauri command alias hiding the pre-warmed `quick-entry` overlay window
/// (used by `QuickEntryStandalone.svelte`).
#[tauri::command]
pub fn quick_entry_hide(app: AppHandle) -> Result<(), String> {
    hud::hide_quick_entry(&app)
}

/// Tauri command resizing the pre-warmed `quick-entry` overlay window height.
#[tauri::command]
pub fn qe_resize(app: AppHandle, height: f64) -> Result<(), String> {
    let clamped = validate_quick_entry_height(height)?;
    hud::resize_quick_entry(&app, clamped).map(|_| ())
}

/// Tauri command alias resizing the pre-warmed `quick-entry` overlay window height
/// (used by `QuickEntryStandalone.svelte`, safely ignoring horizontal width changes).
#[tauri::command]
pub fn quick_entry_resize(app: AppHandle, height: f64, width: Option<f64>) -> Result<(), String> {
    let _ = width;
    let clamped = validate_quick_entry_height(height)?;
    hud::resize_quick_entry(&app, clamped).map(|_| ())
}

/// Tauri command toggling the HUD blur-to-dismiss guard while a floating sub-picker is open.
#[tauri::command]
pub fn quick_entry_set_picker_open(app: AppHandle, open: bool) {
    hud::set_sub_picker_open(&app, open);
}

/// Tauri command proxying auth HTTP requests natively via `reqwest` so Desktop can sign up,
/// sign in, and manage server accounts against any self-hosted server without WebView CORS/cookie blocks.
#[tauri::command]
pub async fn auth_http_request(
    payload: AuthHttpRequestPayload,
    state: State<'_, DesktopState>,
) -> Result<AuthHttpResponsePayload, String> {
    execute_auth_http_request(state.credentials().as_ref(), payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{ImportSummary, QuickEntryParsed, ViewSnapshot};
    use opending_core::{OpLogEntry, ProcessingState, TaskId};

    #[tokio::test]
    async fn dispatch_query_export_import_and_parse_roundtrip() {
        let storage = SqliteStorage::open_in_memory().unwrap();

        let init_json = init_engine(&storage, None).await.unwrap();
        let init: EngineInitResponse = serde_json::from_str(&init_json).unwrap();
        assert_eq!(init.version, opending_core::version());
        assert!(!init.device_id.is_empty());

        let task_id = TaskId::new();
        let action = DomainAction::CreateTask {
            task_id,
            title: "Capture from desktop".to_string(),
            notes: "Native reducer + SQLite".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: Some(20),
            assignee_id: None,
            source_url: None,
            tag_ids: Vec::new(),
        };
        let action_json = serde_json::to_string(&action).unwrap();
        let resp_json = dispatch_action(&storage, &action_json).await.unwrap();
        let resp: DispatchResult = serde_json::from_str(&resp_json).unwrap();
        assert_eq!(resp.affected_ids, vec![task_id.to_string()]);
        assert_eq!(resp.entity_deltas.upserted_entities.len(), 1);

        let oplog_json = query_engine(&storage, r#"{"type":"unsynced_oplog"}"#)
            .await
            .unwrap();
        let entries: Vec<OpLogEntry> = serde_json::from_str(&oplog_json).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].meta.op_id, resp.op.meta.op_id);

        let view_json = query_view(&storage, r#"{"view":"inbox","today":"2026-11-28"}"#)
            .await
            .unwrap();
        let view: ViewSnapshot = serde_json::from_str(&view_json).unwrap();
        assert_eq!(view.tasks.len(), 1);
        assert_eq!(view.tasks[0].id, task_id);
        assert_eq!(view.counts.inbox, 1);

        let info_json = query_engine(&storage, r#"{"type":"info"}"#).await.unwrap();
        let info: opending_core::CoreInfo = serde_json::from_str(&info_json).unwrap();
        assert_eq!(info.version, opending_core::version());

        let exported = export_json(&storage).await.unwrap();
        let other = SqliteStorage::open_in_memory().unwrap();
        let summary_json = import_json(&other, &exported).await.unwrap();
        let summary: ImportSummary = serde_json::from_str(&summary_json).unwrap();
        assert_eq!(summary.tasks, 1);

        let parsed_json = parse_quick_entry(
            &storage,
            "Buy espresso #coffee !2026-12-01 ~15m tonight",
            Some("2026-11-28"),
        )
        .await
        .unwrap();
        let parsed: QuickEntryParsed = serde_json::from_str(&parsed_json).unwrap();
        assert_eq!(parsed.title, "Buy espresso");
        assert_eq!(parsed.tags, vec!["coffee"]);
        assert_eq!(parsed.effort_minutes, Some(15));
        assert!(parsed.evening_intent);
    }

    #[test]
    fn quick_entry_height_validation_clamps_and_rejects_invalid() {
        assert_eq!(validate_quick_entry_height(320.0).unwrap(), 320.0);
        assert_eq!(
            validate_quick_entry_height(40.0).unwrap(),
            QUICK_ENTRY_MIN_HEIGHT
        );
        assert_eq!(
            validate_quick_entry_height(1500.0).unwrap(),
            QUICK_ENTRY_MAX_HEIGHT
        );
        assert!(validate_quick_entry_height(0.0).is_err());
        assert!(validate_quick_entry_height(-10.0).is_err());
        assert!(validate_quick_entry_height(f64::NAN).is_err());
    }

    #[test]
    fn auth_http_helpers_normalize_origins_and_extract_session_cookies() {
        assert_eq!(
            normalized_http_origin("http://127.0.0.1:8080/api/v1/auth/register").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalized_http_origin("https://Tasks.Example.com:443/api/v1/auth/me").unwrap(),
            "https://tasks.example.com"
        );
        assert!(normalized_http_origin("tauri://localhost/api/v1/auth/me").is_err());

        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            reqwest::header::SET_COOKIE,
            "opending_session=tok_abc123; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            extract_set_cookie_session(&headers),
            Some(Some("tok_abc123".to_string()))
        );

        let mut clear_headers = reqwest::header::HeaderMap::new();
        clear_headers.append(
            reqwest::header::SET_COOKIE,
            "opending_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"
                .parse()
                .unwrap(),
        );
        assert_eq!(extract_set_cookie_session(&clear_headers), Some(None));
    }

    #[tokio::test]
    async fn execute_auth_http_request_scopes_cookies_blocks_redirects_and_clears_on_offline_logout()
     {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_text = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_text.lines().next().unwrap_or("");
                let response = if first_line.starts_with("POST /api/v1/auth/login ") {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: opending_session=tok_live_1; Path=/; HttpOnly\r\nContent-Length: 11\r\n\r\n{\"ok\":true}"
                        .to_string()
                } else if first_line.starts_with("GET /api/v1/auth/me ") {
                    let has_cookie = req_text.contains("cookie: opending_session=tok_live_1")
                        || req_text.contains("Cookie: opending_session=tok_live_1");
                    let has_custom = req_text
                        .to_ascii_lowercase()
                        .contains("x-test-client: desktop");
                    let body =
                        format!("{{\"has_cookie\":{has_cookie},\"has_custom\":{has_custom}}}");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else if first_line.starts_with("GET /api/v1/auth/redirect ") {
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/evil\r\nContent-Length: 0\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n".to_string()
                };
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let creds = crate::storage::MemoryCredentialStore::new();
        let base = format!("http://{addr}");

        // 1. Login saves cookie scoped to origin.
        let login = execute_auth_http_request(
            &creds,
            AuthHttpRequestPayload {
                method: "POST".to_string(),
                url: format!("{base}/api/v1/auth/login"),
                body: Some("{}".to_string()),
                headers: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(login.status, 200);
        assert!(creds.get_secret(SESSION_COOKIE_ACCOUNT).unwrap().is_some());

        // 2. Subsequent request sends stored cookie + custom header (and skips restricted headers).
        let mut custom = HashMap::new();
        custom.insert("X-Test-Client".to_string(), "desktop".to_string());
        custom.insert("Cookie".to_string(), "opending_session=spoofed".to_string());
        let me = execute_auth_http_request(
            &creds,
            AuthHttpRequestPayload {
                method: "GET".to_string(),
                url: format!("{base}/api/v1/auth/me"),
                body: None,
                headers: Some(custom),
            },
        )
        .await
        .unwrap();
        assert_eq!(me.status, 200);
        assert_eq!(me.body, r#"{"has_cookie":true,"has_custom":true}"#);

        // 3. 302 redirect is NOT followed.
        let redir = execute_auth_http_request(
            &creds,
            AuthHttpRequestPayload {
                method: "GET".to_string(),
                url: format!("{base}/api/v1/auth/redirect"),
                body: None,
                headers: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(redir.status, 302);

        // 4. 204 No Content returns empty body cleanly.
        let no_content = execute_auth_http_request(
            &creds,
            AuthHttpRequestPayload {
                method: "DELETE".to_string(),
                url: format!("{base}/api/v1/auth/other"),
                body: None,
                headers: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(no_content.status, 204);
        assert!(no_content.body.is_empty());

        server.await.unwrap();

        // 5. Offline logout against the now-closed server still clears the stored session cookie.
        let offline_logout = execute_auth_http_request(
            &creds,
            AuthHttpRequestPayload {
                method: "POST".to_string(),
                url: format!("{base}/api/v1/auth/logout"),
                body: None,
                headers: None,
            },
        )
        .await;
        assert!(offline_logout.is_err());
        assert!(creds.get_secret(SESSION_COOKIE_ACCOUNT).unwrap().is_none());
    }

    #[tokio::test]
    async fn dispatch_action_heading_trash_restore_and_purge_wire_parity() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        let project_id = opending_core::ProjectId::new();
        let heading_id = opending_core::HeadingId::new();
        let task_id = opending_core::TaskId::new();

        dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "create_project",
                "project_id": project_id,
                "title": "Wire Test",
                "notes": "",
                "area_id": null,
                "planning": "active",
                "deadline": null,
                "tag_ids": []
            })
            .to_string(),
        )
        .await
        .unwrap();

        dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "create_heading",
                "heading_id": heading_id,
                "project_id": project_id,
                "title": "Section A"
            })
            .to_string(),
        )
        .await
        .unwrap();

        dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "create_task",
                "task_id": task_id,
                "title": "Child",
                "notes": "",
                "processing": "processed",
                "parent": { "project": { "project_id": project_id, "heading_id": heading_id } },
                "deadline": null,
                "effort_minutes": null,
                "assignee_id": null,
                "source_url": null,
                "tag_ids": []
            })
            .to_string(),
        )
        .await
        .unwrap();

        dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "archive_heading",
                "heading_id": heading_id
            })
            .to_string(),
        )
        .await
        .unwrap();

        let trash_raw = dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "trash_heading",
                "heading_id": heading_id,
                "trash_open_tasks": true
            })
            .to_string(),
        )
        .await
        .unwrap();
        let trash_res: DispatchResult = serde_json::from_str(&trash_raw).unwrap();
        assert_eq!(
            trash_res.entity_deltas.upserted_heading_trash_links.len(),
            1
        );
        assert_eq!(
            trash_res.entity_deltas.upserted_heading_trash_links[0].heading_id,
            heading_id
        );
        assert_eq!(
            trash_res.entity_deltas.upserted_heading_trash_links[0].task_ids,
            vec![task_id]
        );

        let restore_raw = dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "restore_heading",
                "heading_id": heading_id
            })
            .to_string(),
        )
        .await
        .unwrap();
        let restore_res: DispatchResult = serde_json::from_str(&restore_raw).unwrap();
        assert_eq!(
            restore_res.entity_deltas.deleted_heading_trash_link_ids,
            vec![heading_id]
        );

        dispatch_action(
            &storage,
            &serde_json::json!({
                "type": "trash_heading",
                "heading_id": heading_id,
                "trash_open_tasks": false
            })
            .to_string(),
        )
        .await
        .unwrap();

        let purge_raw = dispatch_action(
            &storage,
            &serde_json::json!({
                "action": {
                    "type": "purge_trashed",
                    "target": { "heading": heading_id }
                },
                "capabilities": { "allow_permanent_purge": true }
            })
            .to_string(),
        )
        .await
        .unwrap();
        let purge_res: DispatchResult = serde_json::from_str(&purge_raw).unwrap();
        assert!(
            purge_res
                .entity_deltas
                .deleted_entities
                .iter()
                .any(|e| e.kind == "heading" && e.id == heading_id.to_string())
        );
    }
}
