//! OpenDing Desktop Tauri v2 host library.
//!
//! Links `opending-core` natively (never WASM), manages local SQLite WAL persistence,
//! exposes Tauri IPC commands and system tray residency, and serves the local CLI IPC socket.

pub mod commands;
pub mod ipc;
pub mod storage;
pub mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::Manager;

use crate::ipc::{IpcRequest, IpcServerHandle, default_ipc_socket_path, spawn_ipc_server};
use crate::storage::SqliteStorage;

/// Shared desktop runtime state managed by Tauri.
#[derive(Debug)]
pub struct DesktopState {
    storage: SqliteStorage,
    tray_residency: AtomicBool,
    ipc_server: Mutex<Option<IpcServerHandle>>,
}

impl DesktopState {
    /// Creates a new [`DesktopState`] backed by `storage`.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            tray_residency: AtomicBool::new(true),
            ipc_server: Mutex::new(None),
        }
    }

    /// Returns a reference to the local SQLite WAL storage adapter.
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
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
            match spawn_ipc_server(
                socket_path,
                Arc::new(move |req| match req {
                    IpcRequest::OpenQuickEntry { prefill } => {
                        tray::show_quick_entry(&app_handle, prefill)
                    }
                }),
            ) {
                Ok(handle) => {
                    app.state::<DesktopState>().attach_ipc_server(handle);
                }
                Err(err) => {
                    eprintln!("warning: failed to start OpenDing local IPC server: {err}");
                }
            }

            Ok(())
        })
        .on_window_event(tray::handle_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::engine_dispatch,
            commands::engine_query,
            commands::qe_hide,
            commands::qe_resize,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenDing desktop application");
}
