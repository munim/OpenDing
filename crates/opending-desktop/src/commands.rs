//! Tauri v2 IPC commands bridging the desktop webview to `opending-core` and local SQLite storage.

use std::time::{SystemTime, UNIX_EPOCH};

use opending_core::{
    ActionMetadata, ActorCapabilities, ActorId, ActorType, DomainAction, OpId, OpLogEntry,
    StoragePort, StorageTransaction, Timestamp,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::DesktopState;
use crate::hud;
use crate::storage::SqliteStorage;

/// Fixed logical width of the Quick Entry floating overlay window.
pub const QUICK_ENTRY_WIDTH: f64 = hud::HUD_WIDTH;
/// Minimum allowed Quick Entry logical height.
pub const QUICK_ENTRY_MIN_HEIGHT: f64 = hud::HUD_MIN_HEIGHT;
/// Maximum allowed Quick Entry logical height.
pub const QUICK_ENTRY_MAX_HEIGHT: f64 = hud::HUD_MAX_HEIGHT;

/// Envelope accepted by [`engine_dispatch`].
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum DispatchPayload {
    /// Full action envelope with explicit metadata and optional actor capabilities.
    Envelope {
        meta: ActionMetadata,
        action: DomainAction,
        #[serde(default)]
        capabilities: ActorCapabilities,
    },
    /// Bare [`DomainAction`] (synthesizes local human actor metadata).
    Action(DomainAction),
}

/// Response returned by [`engine_dispatch`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchResponse {
    /// Operation identifier recorded in the local op-log.
    pub op_id: OpId,
    /// Whether the action passed validation and was durably queued.
    pub accepted: bool,
}

/// Query request accepted by [`engine_query`].
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EngineQuery {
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
}

/// Validates and records a domain action JSON payload into local SQLite storage.
pub async fn dispatch_action(storage: &SqliteStorage, action_json: &str) -> Result<String, String> {
    let payload: DispatchPayload =
        serde_json::from_str(action_json).map_err(|err| format!("invalid action JSON: {err}"))?;

    let (meta, action, capabilities) = match payload {
        DispatchPayload::Envelope {
            meta,
            action,
            capabilities,
        } => (meta, action, capabilities),
        DispatchPayload::Action(action) => (
            ActionMetadata {
                op_id: OpId::new(),
                actor_id: ActorId::new(),
                actor_type: ActorType::Human,
                timestamp_ms: now_timestamp(),
            },
            action,
            ActorCapabilities::default(),
        ),
    };

    action
        .validate(&meta, capabilities)
        .map_err(|err| err.to_string())?;

    let op_id = meta.op_id;
    let entry = OpLogEntry {
        meta,
        action,
        synced: false,
    };

    let mut tx = storage.begin().await.map_err(|err| err.to_string())?;
    tx.append_oplog_entry(entry)
        .await
        .map_err(|err| err.to_string())?;
    tx.commit().await.map_err(|err| err.to_string())?;

    serde_json::to_string(&DispatchResponse {
        op_id,
        accepted: true,
    })
    .map_err(|err| format!("failed to serialize dispatch response: {err}"))
}

/// Executes a read-only query JSON request against `opending-core` and local SQLite storage.
pub async fn query_engine(storage: &SqliteStorage, query_json: &str) -> Result<String, String> {
    let query: EngineQuery =
        serde_json::from_str(query_json).map_err(|err| format!("invalid query JSON: {err}"))?;

    match query {
        EngineQuery::Info => {
            serde_json::to_string(&opending_core::info()).map_err(|err| err.to_string())
        }
        EngineQuery::Snapshot => {
            let snapshot = storage
                .load_snapshot()
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&snapshot).map_err(|err| err.to_string())
        }
        EngineQuery::Tasks => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let tasks = tx.list_tasks().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&tasks).map_err(|err| err.to_string())
        }
        EngineQuery::Projects => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let projects = tx.list_projects().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&projects).map_err(|err| err.to_string())
        }
        EngineQuery::Areas => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let areas = tx.list_areas().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&areas).map_err(|err| err.to_string())
        }
        EngineQuery::Tags => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let tags = tx.list_tags().await.map_err(|err| err.to_string())?;
            serde_json::to_string(&tags).map_err(|err| err.to_string())
        }
        EngineQuery::UnsyncedOplog => {
            let tx = storage.begin().await.map_err(|err| err.to_string())?;
            let entries = tx
                .list_unsynced_oplog()
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string(&entries).map_err(|err| err.to_string())
        }
    }
}

/// Validates and clamps a Quick Entry window target height.
pub fn validate_quick_entry_height(height: f64) -> Result<f64, String> {
    if !height.is_finite() || height <= 0.0 {
        return Err(format!("invalid quick-entry height: {height}"));
    }
    Ok(height.clamp(QUICK_ENTRY_MIN_HEIGHT, QUICK_ENTRY_MAX_HEIGHT))
}

/// Tauri command dispatching a domain action JSON string through native `opending-core`.
#[tauri::command]
pub async fn engine_dispatch(
    action_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    dispatch_action(state.storage(), &action_json).await
}

/// Tauri command executing a read-only engine query JSON string.
#[tauri::command]
pub async fn engine_query(
    query_json: String,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    query_engine(state.storage(), &query_json).await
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

fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| i64::try_from(dur.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    Timestamp::from_millis(millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opending_core::{ProcessingState, TaskId};

    #[tokio::test]
    async fn dispatch_and_query_roundtrip() {
        let storage = SqliteStorage::open_in_memory().unwrap();

        let action = DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Capture from desktop".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: Vec::new(),
        };
        let action_json = serde_json::to_string(&action).unwrap();
        let resp_json = dispatch_action(&storage, &action_json).await.unwrap();
        let resp: DispatchResponse = serde_json::from_str(&resp_json).unwrap();
        assert!(resp.accepted);

        let oplog_json = query_engine(&storage, r#"{"type":"unsynced_oplog"}"#)
            .await
            .unwrap();
        let entries: Vec<OpLogEntry> = serde_json::from_str(&oplog_json).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].meta.op_id, resp.op_id);

        let info_json = query_engine(&storage, r#"{"type":"info"}"#).await.unwrap();
        let info: opending_core::CoreInfo = serde_json::from_str(&info_json).unwrap();
        assert_eq!(info.version, opending_core::version());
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
}
