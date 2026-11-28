//! Linux Wayland/X11 HUD overlay polish and safe compositor-aware placement.

use std::env;

use tauri::WebviewWindow;

use crate::window_platform::{DisplayServer, PreviousAppHandle, detect_linux_display_server};

/// Detects the active Linux display server (`Wayland`, `X11`, or `Unknown`) from environment state.
#[must_use]
pub fn current_display_server() -> DisplayServer {
    let xdg_session = env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = env::var("WAYLAND_DISPLAY").ok();
    let x11_display = env::var("DISPLAY").ok();
    detect_linux_display_server(
        xdg_session.as_deref(),
        wayland_display.as_deref(),
        x11_display.as_deref(),
    )
}

/// Configures the `quick-entry` window for borderless utility dialog behavior on Linux.
///
/// On Wayland, global positioning is gracefully deferred to the compositor. On X11, best-effort
/// sticky-workspace and always-on-top hints are applied.
pub fn configure_hud_window(window: &WebviewWindow) -> Result<(), String> {
    let _ = window.set_decorations(false);
    let _ = window.set_always_on_top(true);
    let _ = window.set_skip_taskbar(true);

    if matches!(current_display_server(), DisplayServer::X11) {
        let _ = window.set_visible_on_all_workspaces(true);
    }

    Ok(())
}

/// Captures previous focus handle on Linux.
///
/// Wayland compositors automatically restore focus to the previously active surface when an
/// overlay hides, so returning `None` avoids compositor protocol errors.
#[must_use]
pub fn capture_previous_app() -> Option<PreviousAppHandle> {
    None
}

/// Restores previous application focus on Linux (delegated safely to the compositor).
pub fn restore_app_handle(_handle: &PreviousAppHandle) -> bool {
    false
}
