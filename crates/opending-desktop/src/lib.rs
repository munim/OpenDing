//! OpenDing Desktop Tauri v2 host library.
//!
//! Links `opending-core` natively (never WASM), manages local SQLite WAL persistence,
//! exposes Tauri IPC commands and system tray residency, and serves the local CLI IPC socket.

pub mod commands;
pub mod deep_link;
pub mod hud;
pub mod ipc;
pub mod storage;
pub mod tray;
pub mod window_platform;
pub mod window_state;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::Manager;
use tauri_plugin_deep_link::DeepLinkExt;

use crate::deep_link::{DeepLinkAction, DeepLinkPolicy};
use crate::hud::HudController;
use crate::ipc::{IpcRequest, IpcServerHandle, default_ipc_socket_path, spawn_ipc_server};
use crate::storage::SqliteStorage;
use crate::tray::TrayState;
use crate::window_state::WindowState;

/// Shared desktop runtime state managed by Tauri.
#[derive(Debug)]
pub struct DesktopState {
    storage: SqliteStorage,
    hud: HudController,
    tray: TrayState,
    allow_silent_deeplink_add: AtomicBool,
    focus_mode: AtomicBool,
    window_state_path: PathBuf,
    last_window_state: Mutex<WindowState>,
    pending_deep_links: Mutex<VecDeque<DeepLinkAction>>,
    ipc_server: Mutex<Option<IpcServerHandle>>,
}

impl DesktopState {
    /// Creates a new [`DesktopState`] backed by `storage`.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            hud: HudController::new(),
            tray: TrayState::new(),
            allow_silent_deeplink_add: AtomicBool::new(false),
            focus_mode: AtomicBool::new(false),
            window_state_path: window_state::default_window_state_path(),
            last_window_state: Mutex::new(WindowState::default()),
            pending_deep_links: Mutex::new(VecDeque::new()),
            ipc_server: Mutex::new(None),
        }
    }

    /// Returns a reference to the local SQLite WAL storage adapter.
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
    }

    /// Returns a reference to the Quick Entry HUD controller.
    #[must_use]
    pub fn hud(&self) -> &HudController {
        &self.hud
    }

    /// Returns a reference to the resident system tray state.
    #[must_use]
    pub fn tray(&self) -> &TrayState {
        &self.tray
    }

    /// Returns whether closing the main window hides to the system tray instead of exiting.
    #[must_use]
    pub fn tray_residency_enabled(&self) -> bool {
        self.hud.resident_mode()
    }

    /// Enables or disables close-to-tray residency.
    pub fn set_tray_residency(&self, enabled: bool) {
        self.hud.set_resident_mode(enabled);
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

    /// Returns the cached [`WindowState`] (preserving unmaximized restore bounds).
    #[must_use]
    pub fn cached_window_state(&self) -> WindowState {
        self.last_window_state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Updates the cached [`WindowState`].
    pub fn set_cached_window_state(&self, state: WindowState) {
        if let Ok(mut guard) = self.last_window_state.lock() {
            *guard = state;
        }
    }

    /// Buffers a validated cold-start [`DeepLinkAction`] until the `main` webview mounts.
    pub fn queue_pending_deep_link(&self, action: DeepLinkAction) {
        if let Ok(mut guard) = self.pending_deep_links.lock() {
            guard.push_back(action);
        }
    }

    /// Drains the next buffered cold-start [`DeepLinkAction`] in FIFO order.
    #[must_use]
    pub fn take_pending_deep_link(&self) -> Option<DeepLinkAction> {
        self.pending_deep_links
            .lock()
            .ok()
            .and_then(|mut guard| guard.pop_front())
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
        .plugin(tauri_plugin_deep_link::init())
        .manage(state)
        .setup(|app| {
            hud::prewarm_quick_entry(app)?;
            tray::init_tray(app)?;

            let restored = window_state::restore_main_window_state(app);
            app.state::<DesktopState>()
                .set_focus_mode(restored.focus_mode);

            // Buffer any cold-start deep links before webview JS mounts so they are never dropped.
            let policy = app.state::<DesktopState>().deep_link_policy();
            let mut startup_urls: Vec<String> = app
                .deep_link()
                .get_current()
                .ok()
                .flatten()
                .unwrap_or_default()
                .into_iter()
                .map(|url| url.to_string())
                .collect();
            if startup_urls.is_empty()
                && let Some(arg_url) =
                    deep_link::extract_deep_link_from_args(std::env::args().skip(1))
            {
                startup_urls.push(arg_url);
            }
            for raw_url in startup_urls {
                match deep_link::parse_deep_link_with_policy(&raw_url, policy) {
                    Ok(action) => app.state::<DesktopState>().queue_pending_deep_link(action),
                    Err(err) => {
                        eprintln!("warning: ignored invalid startup deep link: {err}");
                    }
                }
            }

            let dl_app_handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                let policy = dl_app_handle
                    .try_state::<DesktopState>()
                    .map(|state| state.deep_link_policy())
                    .unwrap_or_default();
                for url in event.urls() {
                    if let Err(err) =
                        deep_link::dispatch_deep_link(&dl_app_handle, url.as_str(), policy)
                    {
                        eprintln!("warning: ignored invalid deep link: {err}");
                    }
                }
            });

            let app_handle = app.handle().clone();
            let socket_path = default_ipc_socket_path();
            let rt_handle = tauri::async_runtime::handle();
            let _rt_guard = rt_handle.inner().enter();
            match spawn_ipc_server(
                socket_path,
                Arc::new(move |req| match req {
                    IpcRequest::OpenQuickEntry { prefill } => {
                        hud::show_quick_entry_on_main_thread(&app_handle, prefill)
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
            commands::quick_entry_hide,
            commands::quick_entry_resize,
            commands::quick_entry_set_picker_open,
            deep_link::take_pending_deep_link,
            window_state::get_window_focus_mode,
            window_state::set_window_focus_mode,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenDing desktop application");
}
