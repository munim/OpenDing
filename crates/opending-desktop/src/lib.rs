//! OpenDing Desktop Tauri v2 host library.
//!
//! Links `opending-core` natively (never WASM), manages local SQLite WAL persistence,
//! exposes Tauri IPC commands and system tray residency, runs the persistent background
//! sync worker, and serves the local CLI IPC socket.

pub mod commands;
pub mod ipc;
pub mod storage;
pub mod sync_worker;
pub mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::Manager;

use crate::ipc::{IpcRequest, IpcServerHandle, default_ipc_socket_path, spawn_ipc_server};
use crate::storage::{CredentialStore, KeyringCredentialStore, SYNC_TOKEN_ACCOUNT, SqliteStorage};
use crate::sync_worker::{
    RealtimeTransportState, StateChangedEvent, SyncConfig, SyncLifecycleState, SyncStatusSnapshot,
    SyncWorkerHandle, SyncWorkerOptions, TauriSyncEventSink, normalize_base_url,
};

/// Shared desktop runtime state managed by Tauri.
#[derive(Debug)]
pub struct DesktopState {
    storage: SqliteStorage,
    credentials: Arc<dyn CredentialStore>,
    sync_worker: Mutex<Option<Arc<SyncWorkerHandle>>>,
    tray_residency: AtomicBool,
    ipc_server: Mutex<Option<IpcServerHandle>>,
}

impl DesktopState {
    /// Creates a new [`DesktopState`] backed by `storage` and the OS keyring credential store.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self::with_credentials(storage, Arc::new(KeyringCredentialStore::new_default()))
    }

    /// Creates a new [`DesktopState`] with an explicit [`CredentialStore`] implementation.
    #[must_use]
    pub fn with_credentials(storage: SqliteStorage, credentials: Arc<dyn CredentialStore>) -> Self {
        Self {
            storage,
            credentials,
            sync_worker: Mutex::new(None),
            tray_residency: AtomicBool::new(true),
            ipc_server: Mutex::new(None),
        }
    }

    /// Returns a reference to the local SQLite WAL storage adapter.
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
    }

    /// Returns a reference to the secure OS credential store.
    #[must_use]
    pub fn credentials(&self) -> &Arc<dyn CredentialStore> {
        &self.credentials
    }

    /// Returns whether closing the main window hides to the system tray instead of exiting.
    #[must_use]
    pub fn tray_residency_enabled(&self) -> bool {
        self.tray_residency.load(Ordering::Relaxed)
    }

    /// Enables or disables close-to-tray residency.
    pub fn set_tray_residency(&self, enabled: bool) {
        self.tray_residency.store(enabled, Ordering::Relaxed);
    }

    /// Stores the active local IPC server handle for the lifetime of the desktop process.
    pub fn attach_ipc_server(&self, handle: IpcServerHandle) {
        if let Ok(mut guard) = self.ipc_server.lock() {
            *guard = Some(handle);
        }
    }

    /// Stores the resident background sync worker handle for the lifetime of the desktop process.
    pub fn attach_sync_worker(&self, handle: SyncWorkerHandle) {
        if let Ok(mut guard) = self.sync_worker.lock() {
            *guard = Some(Arc::new(handle));
        }
    }

    fn sync_worker_arc(&self) -> Option<Arc<SyncWorkerHandle>> {
        self.sync_worker.lock().ok().and_then(|guard| guard.clone())
    }

    /// Emits a state-changed event and wakes the background sync worker without blocking.
    pub fn notify_local_mutation(&self, event: &StateChangedEvent) {
        if let Some(worker) = self.sync_worker_arc() {
            worker.emit_state_changed(event);
            worker.notify_local_mutation();
        }
    }

    /// Broadcasts a state-changed event to open desktop windows.
    pub fn emit_state_changed(&self, event: &StateChangedEvent) {
        if let Some(worker) = self.sync_worker_arc() {
            worker.emit_state_changed(event);
        }
    }

    /// Configures or disconnects remote synchronization.
    pub async fn configure_sync(&self, config: SyncConfig) -> Result<SyncStatusSnapshot, String> {
        if let Some(worker) = self.sync_worker_arc() {
            return worker.configure(config).await;
        }
        // Headless fallback if worker is not attached yet.
        if config.disconnect {
            self.storage
                .set_server_url(None)
                .await
                .map_err(|e| e.to_string())?;
            self.credentials
                .delete_secret(SYNC_TOKEN_ACCOUNT)
                .map_err(|e| e.to_string())?;
        } else {
            if let Some(url) = config.server_url.as_deref() {
                let normalized = normalize_base_url(url);
                self.storage
                    .set_server_url((!normalized.is_empty()).then_some(normalized.as_str()))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            if let Some(uid) = config.user_id {
                self.storage
                    .ensure_user_id(Some(uid))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            if let Some(token) = config.access_token.as_deref() {
                let trimmed = token.trim();
                if trimmed.is_empty() {
                    self.credentials
                        .delete_secret(SYNC_TOKEN_ACCOUNT)
                        .map_err(|e| e.to_string())?;
                } else {
                    self.credentials
                        .set_secret(SYNC_TOKEN_ACCOUNT, trimmed)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(self.sync_status().await)
    }

    /// Triggers an immediate sync cycle when the background worker is running.
    pub async fn trigger_sync(&self) -> SyncStatusSnapshot {
        if let Some(worker) = self.sync_worker_arc() {
            return worker.sync_now().await;
        }
        self.sync_status().await
    }

    /// Returns the current sync status snapshot.
    pub async fn sync_status(&self) -> SyncStatusSnapshot {
        if let Some(worker) = self.sync_worker_arc() {
            return worker.status();
        }
        let meta = self.storage.get_sync_meta().await.ok();
        let pending_ops = self.storage.count_pending_outbox().await.unwrap_or(0);
        let server_url = meta
            .as_ref()
            .and_then(|m| m.server_url.clone())
            .filter(|s| !s.is_empty());
        SyncStatusSnapshot {
            state: SyncLifecycleState::LocalOnly,
            pending_ops,
            last_synced_at: meta.as_ref().and_then(|m| m.last_synced_at),
            cursor: meta.as_ref().map_or(0, |m| m.cursor),
            device_id: meta.map(|m| m.device_id).unwrap_or_default(),
            transport: RealtimeTransportState::Disconnected,
            rejected_ops: Vec::new(),
            remote_configured: server_url.is_some(),
            server_url,
        }
    }
}

/// Boots the OpenDing Tauri v2 desktop application.
pub fn run() {
    let storage = SqliteStorage::open_default().unwrap_or_else(|err| {
        panic!("failed to open local OpenDing SQLite database: {err}");
    });
    let state = DesktopState::new(storage);

    tauri::Builder::default()
        .manage(state)
        .setup(|app| {
            tray::init_tray(app)?;

            let app_handle = app.handle().clone();
            let socket_path = default_ipc_socket_path();
            let rt_handle = tauri::async_runtime::handle();
            let _rt_guard = rt_handle.inner().enter();

            let desktop_state = app.state::<DesktopState>();
            let worker = SyncWorkerHandle::spawn(
                desktop_state.storage().clone(),
                desktop_state.credentials().clone(),
                Arc::new(TauriSyncEventSink::new(app_handle.clone())),
                SyncWorkerOptions::default(),
            );
            desktop_state.attach_sync_worker(worker);

            match spawn_ipc_server(
                socket_path,
                Arc::new(move |req| match req {
                    IpcRequest::OpenQuickEntry { prefill } => {
                        tray::show_quick_entry(&app_handle, prefill)
                    }
                }),
            ) {
                Ok(handle) => {
                    desktop_state.attach_ipc_server(handle);
                }
                Err(err) => {
                    eprintln!("warning: failed to start OpenDing local IPC server: {err}");
                }
            }

            Ok(())
        })
        .on_window_event(tray::handle_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::engine_init,
            commands::engine_dispatch,
            commands::engine_query,
            commands::engine_query_view,
            commands::engine_export_json,
            commands::engine_import_json,
            commands::engine_parse_quick_entry,
            commands::sync_configure,
            commands::sync_trigger,
            commands::sync_status,
            commands::qe_hide,
            commands::qe_resize,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenDing desktop application");
}
