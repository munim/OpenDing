//! OpenDing Desktop Tauri v2 host library.
//!
//! Links `opending-core` natively (never WASM), manages local SQLite WAL persistence,
//! exposes Tauri IPC commands and system tray residency, and serves the local CLI IPC socket.

pub mod commands;
pub mod deep_link;
pub mod ipc;
pub mod storage;
pub mod tray;
pub mod window_state;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::Manager;

use crate::deep_link::DeepLinkPolicy;
use crate::ipc::{IpcRequest, IpcServerHandle, default_ipc_socket_path, spawn_ipc_server};
use crate::storage::SqliteStorage;

/// Shared desktop runtime state managed by Tauri.
#[derive(Debug)]
pub struct DesktopState {
    storage: SqliteStorage,
    tray_residency: AtomicBool,
    allow_silent_deeplink_add: AtomicBool,
    focus_mode: AtomicBool,
    window_state_path: PathBuf,
    ipc_server: Mutex<Option<IpcServerHandle>>,
}

impl DesktopState {
    /// Creates a new [`DesktopState`] backed by `storage`.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            tray_residency: AtomicBool::new(true),
            allow_silent_deeplink_add: AtomicBool::new(false),
            focus_mode: AtomicBool::new(false),
            window_state_path: window_state::default_window_state_path(),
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

    /// Returns the active [`DeepLinkPolicy`] controlling confirmation on `opending://add`.
    #[must_use]
    pub fn deep_link_policy(&self) -> DeepLinkPolicy {
        DeepLinkPolicy {
            allow_silent_deeplink_add: self.allow_silent_deeplink_add.load(Ordering::Relaxed),
        }
    }

    /// Explicitly enables or disables silent `opending://add?confirm=false` handling.
    pub fn set_allow_silent_deeplink_add(&self, enabled: bool) {
        self.allow_silent_deeplink_add
            .store(enabled, Ordering::Relaxed);
    }

    /// Returns whether Focus Mode is currently active.
    #[must_use]
    pub fn focus_mode_enabled(&self) -> bool {
        self.focus_mode.load(Ordering::Relaxed)
    }

    /// Updates the persisted Focus Mode state.
    pub fn set_focus_mode(&self, enabled: bool) {
        self.focus_mode.store(enabled, Ordering::Relaxed);
    }

    /// Returns the file path where desktop window geometry state is persisted.
    #[must_use]
    pub fn window_state_path(&self) -> &Path {
        &self.window_state_path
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

    let app = tauri::Builder::default()
        .manage(state)
        .setup(|app| {
            tray::init_tray(app)?;

            let restored = window_state::restore_main_window_state(app);
            app.state::<DesktopState>()
                .set_focus_mode(restored.focus_mode);

            if let Some(startup_url) =
                deep_link::extract_deep_link_from_args(std::env::args().skip(1))
            {
                let policy = app.state::<DesktopState>().deep_link_policy();
                if let Err(err) = deep_link::dispatch_deep_link(app.handle(), &startup_url, policy)
                {
                    eprintln!("warning: ignored invalid startup deep link: {err}");
                }
            }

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
        .on_window_event(|window, event| {
            window_state::handle_window_event(window, event);
            tray::handle_window_event(window, event);
        })
        .invoke_handler(tauri::generate_handler![
            commands::engine_dispatch,
            commands::engine_query,
            commands::qe_hide,
            commands::qe_resize,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenDing desktop application");

    app.run(|app_handle, event| {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let tauri::RunEvent::Opened { urls } = event {
            let policy = app_handle
                .try_state::<DesktopState>()
                .map(|state| state.deep_link_policy())
                .unwrap_or_default();
            for url in urls {
                if let Err(err) = deep_link::dispatch_deep_link(app_handle, url.as_str(), policy) {
                    eprintln!("warning: ignored invalid deep link: {err}");
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = (app_handle, event);
    });
}
