//! System tray menu and window close-to-tray behavior for OpenDing Desktop.

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Window, WindowEvent};

use crate::DesktopState;
use crate::ipc::QuickEntryPrefill;

/// Menu item identifier for opening/focusing the main window.
pub const TRAY_MENU_OPEN: &str = "open_opending";
/// Menu item identifier for opening the pre-warmed Quick Entry window.
pub const TRAY_MENU_QUICK_ENTRY: &str = "quick_entry";
/// Menu item identifier for quitting the application.
pub const TRAY_MENU_QUIT: &str = "quit";

/// Tauri event emitted to the `quick-entry` webview when summoned with optional prefill data.
pub const QUICK_ENTRY_PREFILL_EVENT: &str = "quick-entry:prefill";

/// Builds and attaches the OpenDing system tray icon and menu (`Open OpenDing`, `Quick Entry`, `Quit`).
pub fn init_tray(app: &App) -> tauri::Result<()> {
    let open_item = MenuItemBuilder::with_id(TRAY_MENU_OPEN, "Open OpenDing").build(app)?;
    let quick_entry_item =
        MenuItemBuilder::with_id(TRAY_MENU_QUICK_ENTRY, "Quick Entry").build(app)?;
    let quit_item = MenuItemBuilder::with_id(TRAY_MENU_QUIT, "Quit").build(app)?;

    let menu = MenuBuilder::new(app)
        .items(&[&open_item, &quick_entry_item, &quit_item])
        .build()?;

    let mut builder = TrayIconBuilder::with_id("opending-tray")
        .tooltip("OpenDing")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_MENU_OPEN => show_main_window(app),
            TRAY_MENU_QUICK_ENTRY => {
                let _ = show_quick_entry(app, None);
            }
            TRAY_MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// Handles window close requests:
/// - `"main"`: hides to the system tray when tray residency is enabled.
/// - `"quick-entry"`: always hides instead of destroying the pre-warmed overlay window.
pub fn handle_window_event(window: &Window, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event {
        match window.label() {
            "main" => {
                let tray_residency = window
                    .app_handle()
                    .try_state::<DesktopState>()
                    .map(|state| state.tray_residency_enabled())
                    .unwrap_or(true);
                if tray_residency {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            "quick-entry" => {
                api.prevent_close();
                let _ = window.hide();
            }
            _ => {}
        }
    }
}

/// Restores, shows, and focuses the `main` application window.
pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Shows and focuses the pre-warmed `quick-entry` window and emits any prefill payload.
pub fn show_quick_entry(app: &AppHandle, prefill: Option<QuickEntryPrefill>) -> Result<(), String> {
    let window = app
        .get_webview_window("quick-entry")
        .ok_or_else(|| "quick-entry window is not available".to_string())?;
    window
        .show()
        .map_err(|err| format!("failed to show quick-entry window: {err}"))?;
    window
        .set_focus()
        .map_err(|err| format!("failed to focus quick-entry window: {err}"))?;
    if let Some(payload) = prefill {
        window
            .emit(QUICK_ENTRY_PREFILL_EVENT, payload)
            .map_err(|err| format!("failed to emit quick-entry prefill event: {err}"))?;
    }
    Ok(())
}
