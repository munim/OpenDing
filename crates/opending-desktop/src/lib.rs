//! OpenDing Desktop Tauri v2 host library.
//!
//! Links `opending-core` natively (never WASM), manages local SQLite WAL persistence,
//! exposes Tauri IPC commands and system tray residency, runs the persistent background
//! sync worker, and serves the local CLI IPC socket.

pub mod autofill;
pub mod commands;
pub mod deep_link;
pub mod hotkey;
pub mod hud;
pub mod ipc;
pub mod ipc_server;
pub mod notifications;
pub mod storage;
pub mod sync_worker;
pub mod tray;
pub mod updater;
pub mod window_platform;
pub mod window_state;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{Manager, webview::PageLoadEvent};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::autofill::AutofillPolicy;
use crate::deep_link::{DeepLinkAction, DeepLinkPolicy};
use crate::hotkey::HotkeyEngine;
use crate::hud::HudController;
use crate::ipc::{IpcServerHandle, default_ipc_socket_path};
use crate::ipc_server::{
    ExpandedIpcServerHandle, build_desktop_ipc_handler, spawn_expanded_ipc_server,
};
use crate::notifications::ReminderDeduplicator;
use crate::storage::{CredentialStore, KeyringCredentialStore, SYNC_TOKEN_ACCOUNT, SqliteStorage};
use crate::sync_worker::{
    RealtimeTransportState, StateChangedEvent, SyncConfig, SyncLifecycleState, SyncStatusSnapshot,
    SyncWorkerHandle, SyncWorkerOptions, TauriSyncEventSink, normalize_base_url,
};
use crate::tray::TrayState;
use crate::updater::UpdaterService;
use crate::window_state::WindowState;

/// Shared desktop runtime state managed by Tauri.
#[derive(Debug)]
pub struct DesktopState {
    storage: SqliteStorage,
    credentials: Arc<dyn CredentialStore>,
    sync_worker: Mutex<Option<Arc<SyncWorkerHandle>>>,
    hud: HudController,
    tray: TrayState,
    autofill_policy: AutofillPolicy,
    reminder_deduplicator: ReminderDeduplicator,
    hotkeys: Arc<HotkeyEngine>,
    updater: Arc<UpdaterService>,
    allow_silent_deeplink_add: AtomicBool,
    focus_mode: AtomicBool,
    window_state_path: PathBuf,
    last_window_state: Mutex<WindowState>,
    pending_deep_links: Mutex<VecDeque<DeepLinkAction>>,
    ipc_server: Mutex<Option<IpcServerHandle>>,
    expanded_ipc_server: Mutex<Option<ExpandedIpcServerHandle>>,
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
            hud: HudController::new(),
            tray: TrayState::new(),
            autofill_policy: AutofillPolicy::new(),
            reminder_deduplicator: ReminderDeduplicator::new(),
            hotkeys: Arc::new(HotkeyEngine::new_default()),
            updater: Arc::new(UpdaterService::new_default()),
            allow_silent_deeplink_add: AtomicBool::new(false),
            focus_mode: AtomicBool::new(false),
            window_state_path: window_state::default_window_state_path(),
            last_window_state: Mutex::new(WindowState::default()),
            pending_deep_links: Mutex::new(VecDeque::new()),
            ipc_server: Mutex::new(None),
            expanded_ipc_server: Mutex::new(None),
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

    /// Returns a reference to the opt-in OS active-window autofill policy (defaults to disabled).
    #[must_use]
    pub fn autofill_policy(&self) -> &AutofillPolicy {
        &self.autofill_policy
    }

    /// Returns a reference to the reminder notification deduplication engine.
    #[must_use]
    pub fn reminder_deduplicator(&self) -> &ReminderDeduplicator {
        &self.reminder_deduplicator
    }

    /// Returns a reference to the cross-OS global hotkey engine.
    #[must_use]
    pub fn hotkeys(&self) -> &Arc<HotkeyEngine> {
        &self.hotkeys
    }

    /// Returns a reference to the signed desktop auto-updater service.
    #[must_use]
    pub fn updater(&self) -> &Arc<UpdaterService> {
        &self.updater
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

    /// Stores the active expanded local IPC server handle for the lifetime of the desktop process.
    pub fn attach_expanded_ipc_server(&self, handle: ExpandedIpcServerHandle) {
        if let Ok(mut guard) = self.expanded_ipc_server.lock() {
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

enum MainWindowStartup {
    Waiting { show_on_ready: bool },
    Ready,
    Opened,
}

#[derive(Debug, PartialEq, Eq)]
enum MainWindowOpen {
    Deferred,
    Show { restore_maximized: bool },
}

impl MainWindowStartup {
    fn finish_loading(&mut self) -> bool {
        // Both page load and the watchdog reach here. Only the first can reveal the window.
        let Self::Waiting { show_on_ready } = *self else {
            return false;
        };
        *self = Self::Ready;
        show_on_ready
    }

    fn request_open(&mut self, saved_maximized: bool) -> MainWindowOpen {
        match self {
            Self::Waiting { show_on_ready } => {
                *show_on_ready = true;
                MainWindowOpen::Deferred
            }
            Self::Ready => {
                *self = Self::Opened;
                MainWindowOpen::Show {
                    restore_maximized: saved_maximized,
                }
            }
            Self::Opened => MainWindowOpen::Show {
                restore_maximized: false,
            },
        }
    }

    fn has_opened(&self) -> bool {
        matches!(self, Self::Opened)
    }
}

fn request_main_window_open(app: &tauri::AppHandle) -> MainWindowOpen {
    let Some(startup) = app.try_state::<Mutex<MainWindowStartup>>() else {
        return MainWindowOpen::Show {
            restore_maximized: false,
        };
    };
    let saved_maximized = app
        .try_state::<DesktopState>()
        .is_some_and(|state| state.cached_window_state().maximized);
    startup
        .lock()
        .expect("main window startup state poisoned")
        .request_open(saved_maximized)
}

fn main_window_has_opened(app: &tauri::AppHandle) -> bool {
    app.try_state::<Mutex<MainWindowStartup>>()
        .is_none_or(|startup| {
            startup
                .lock()
                .expect("main window startup state poisoned")
                .has_opened()
        })
}

fn finish_main_window_startup(app: &tauri::AppHandle) {
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || {
        let state = handle.state::<Mutex<MainWindowStartup>>();
        let should_open = state
            .lock()
            .expect("main window startup state poisoned")
            .finish_loading();
        if should_open {
            tray::show_main_window(&handle);
        }
    }) {
        eprintln!("warning: failed to schedule OpenDing window reveal: {err}");
    }
}

/// Boots the OpenDing Tauri v2 desktop application.
pub fn run() {
    let storage = SqliteStorage::open_default().unwrap_or_else(|err| {
        panic!("failed to open local OpenDing SQLite database: {err}");
    });
    let state = DesktopState::new(storage);

    let start_in_background = std::env::args().skip(1).any(|arg| arg == "--background");

    tauri::Builder::default()
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .manage(state)
        .manage(Mutex::new(MainWindowStartup::Waiting {
            show_on_ready: !start_in_background,
        }))
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && payload.event() == PageLoadEvent::Finished
                && payload.url().scheme() != "about"
            {
                finish_main_window_startup(webview.app_handle());
            }
        })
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

            let desktop_state = app.state::<DesktopState>();
            let worker = SyncWorkerHandle::spawn(
                desktop_state.storage().clone(),
                desktop_state.credentials().clone(),
                Arc::new(TauriSyncEventSink::new(app_handle.clone())),
                SyncWorkerOptions::default(),
            );
            desktop_state.attach_sync_worker(worker);

            hotkey::init_hotkeys(&app_handle, Arc::clone(desktop_state.hotkeys()));

            match spawn_expanded_ipc_server(
                socket_path,
                build_desktop_ipc_handler(app_handle.clone()),
            ) {
                Ok(handle) => {
                    desktop_state.attach_expanded_ipc_server(handle);
                }
                Err(err) => {
                    eprintln!("warning: failed to start OpenDing local IPC server: {err}");
                }
            }

            // A stalled webview must not keep the main window inaccessible.
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                finish_main_window_startup(&app_handle);
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            window_state::handle_window_event(window, event);
            tray::handle_window_event(window, event);
        })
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
            commands::quick_entry_hide,
            commands::quick_entry_resize,
            commands::quick_entry_set_picker_open,
            commands::auth_http_request,
            deep_link::take_pending_deep_link,
            hotkey::hotkey_get_status,
            hotkey::hotkey_update_binding,
            window_state::get_window_focus_mode,
            window_state::set_window_focus_mode,
            autofill::autofill_get_enabled,
            autofill::autofill_set_enabled,
            autofill::capture_active_context,
            notifications::notification_handle_action,
            notifications::notification_check_due_reminders,
            updater::updater_get_preferences,
            updater::updater_set_auto_check,
            updater::updater_check_now,
            updater::updater_install_update,
            updater::updater_install_cli_command,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenDing desktop application")
        .run(|app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } => {
                // The floating Quick Entry HUD can be visible while the main window is hidden.
                let main_is_hidden = app
                    .get_webview_window("main")
                    .is_some_and(|window| matches!(window.is_visible(), Ok(false)));
                if !has_visible_windows || main_is_hidden {
                    tray::show_main_window(app);
                }
            }
            _ => {
                let _ = app;
            }
        });
}

#[cfg(test)]
mod main_window_startup_tests {
    use super::{MainWindowOpen, MainWindowStartup};

    #[test]
    fn background_boot_defers_maximize_until_first_open_only() {
        let mut startup = MainWindowStartup::Waiting {
            show_on_ready: false,
        };
        assert!(!startup.has_opened());
        assert!(!startup.finish_loading());
        assert!(!startup.finish_loading()); // watchdog or page load finished second
        assert!(!startup.has_opened()); // hidden size/move events must not persist

        assert_eq!(
            startup.request_open(true),
            MainWindowOpen::Show {
                restore_maximized: true,
            }
        );
        assert!(startup.has_opened());
        assert!(!startup.finish_loading());
        assert_eq!(
            startup.request_open(true),
            MainWindowOpen::Show {
                restore_maximized: false,
            }, // Reopening from the tray must not reapply the boot maximization.
        );
    }

    #[test]
    fn foreground_or_early_explicit_open_reveals_once_after_loading() {
        for show_on_ready in [true, false] {
            let mut startup = MainWindowStartup::Waiting { show_on_ready };
            if !show_on_ready {
                assert_eq!(startup.request_open(true), MainWindowOpen::Deferred);
            }
            assert!(!startup.has_opened());
            assert!(startup.finish_loading());
            assert!(!startup.finish_loading());
            assert_eq!(
                startup.request_open(true),
                MainWindowOpen::Show {
                    restore_maximized: true,
                }
            );
        }
    }
}
