//! OS-specific native window polish and foreground application focus handoff for the Quick Entry HUD.
//!
//! All platform backends are strictly `#[cfg(target_os = "...")]` gated so macOS, Windows, and
//! Linux (`ubuntu-latest` CI) compile cleanly with zero leaked platform dependencies.

use std::sync::{Mutex, OnceLock};

use tauri::WebviewWindow;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

/// Display server / windowing subsystem detected for the current desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    /// macOS AppKit / Quartz Compositor.
    MacOs,
    /// Windows Desktop Window Manager (Win32).
    Windows,
    /// Linux / Unix X11 session.
    X11,
    /// Linux / Unix Wayland session.
    Wayland,
    /// Headless or unrecognized windowing environment.
    Unknown,
}

/// Runtime capabilities of the active platform's HUD window integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudWindowCapabilities {
    /// Active display server.
    pub display_server: DisplayServer,
    /// Whether explicit global `(x, y)` window positioning is supported.
    ///
    /// Wayland compositors control global surface placement, so this is `false` on Wayland.
    pub supports_explicit_positioning: bool,
    /// Whether capturing and restoring the previously active OS application is supported.
    pub supports_focus_restore: bool,
    /// Whether the HUD can float over fullscreen spaces without switching workspaces.
    pub supports_fullscreen_overlay: bool,
}

/// Platform-neutral handle identifying the OS application active before the Quick Entry HUD opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviousAppHandle {
    /// macOS frontmost application process identifier (`NSRunningApplication.processIdentifier`).
    MacOs {
        /// POSIX process ID of the previously active macOS application.
        pid: i32,
    },
    /// Windows foreground window handle (`HWND`).
    Windows {
        /// Raw `HWND` pointer value captured via `GetForegroundWindow`.
        hwnd: isize,
    },
    /// Linux X11 window handle (Wayland restores focus via compositor).
    Linux {
        /// Optional X11 window ID when running under X11.
        x11_window: Option<u64>,
    },
    /// Synthetic handle used by deterministic unit tests.
    Synthetic {
        /// Test-defined identifier.
        id: u64,
    },
}

impl PreviousAppHandle {
    /// Constructs a macOS application handle.
    #[must_use]
    pub const fn macos(pid: i32) -> Self {
        Self::MacOs { pid }
    }

    /// Constructs a Windows `HWND` handle.
    #[must_use]
    pub const fn windows(hwnd: isize) -> Self {
        Self::Windows { hwnd }
    }

    /// Constructs a Linux window handle.
    #[must_use]
    pub const fn linux(x11_window: Option<u64>) -> Self {
        Self::Linux { x11_window }
    }

    /// Constructs a synthetic handle for unit tests.
    #[must_use]
    pub const fn synthetic(id: u64) -> Self {
        Self::Synthetic { id }
    }
}

/// Pure Linux display-server detector evaluated from session environment variables.
///
/// Treats `XDG_SESSION_TYPE=wayland` (case-insensitive) or a non-empty `WAYLAND_DISPLAY` as
/// [`DisplayServer::Wayland`], falling back to X11 when `XDG_SESSION_TYPE=x11` or `DISPLAY` is set.
#[must_use]
pub fn detect_linux_display_server(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
    x11_display: Option<&str>,
) -> DisplayServer {
    let session = xdg_session_type
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if session.is_some_and(|value| value.eq_ignore_ascii_case("wayland"))
        || wayland_display.is_some_and(|value| !value.trim().is_empty())
    {
        return DisplayServer::Wayland;
    }

    if session.is_some_and(|value| value.eq_ignore_ascii_case("x11"))
        || x11_display.is_some_and(|value| !value.trim().is_empty())
    {
        return DisplayServer::X11;
    }

    DisplayServer::Unknown
}

/// Pure Windows extended-style bitmask computation for a borderless floating HUD tool window.
///
/// Ensures `WS_EX_TOOLWINDOW` and `WS_EX_TOPMOST` are set while clearing `WS_EX_APPWINDOW`
/// so the HUD never steals a taskbar slot.
#[must_use]
pub const fn compute_windows_hud_ex_style(
    current_style: isize,
    ws_ex_toolwindow: isize,
    ws_ex_topmost: isize,
    ws_ex_appwindow: isize,
) -> isize {
    (current_style | ws_ex_toolwindow | ws_ex_topmost) & !ws_ex_appwindow
}

/// Returns [`HudWindowCapabilities`] for a given [`DisplayServer`].
#[must_use]
pub const fn capabilities_for_display_server(
    display_server: DisplayServer,
) -> HudWindowCapabilities {
    match display_server {
        DisplayServer::MacOs => HudWindowCapabilities {
            display_server,
            supports_explicit_positioning: true,
            supports_focus_restore: true,
            supports_fullscreen_overlay: true,
        },
        DisplayServer::Windows => HudWindowCapabilities {
            display_server,
            supports_explicit_positioning: true,
            supports_focus_restore: true,
            supports_fullscreen_overlay: true,
        },
        DisplayServer::X11 => HudWindowCapabilities {
            display_server,
            supports_explicit_positioning: true,
            supports_focus_restore: false,
            supports_fullscreen_overlay: false,
        },
        DisplayServer::Wayland => HudWindowCapabilities {
            display_server,
            supports_explicit_positioning: false,
            supports_focus_restore: false,
            supports_fullscreen_overlay: false,
        },
        DisplayServer::Unknown => HudWindowCapabilities {
            display_server,
            supports_explicit_positioning: true,
            supports_focus_restore: false,
            supports_fullscreen_overlay: false,
        },
    }
}

fn previous_app_slot() -> &'static Mutex<Option<PreviousAppHandle>> {
    static PREVIOUS_APP: OnceLock<Mutex<Option<PreviousAppHandle>>> = OnceLock::new();
    PREVIOUS_APP.get_or_init(|| Mutex::new(None))
}

/// Stores `handle` as the global previously active OS application for subsequent restoration.
pub fn store_previous_app(handle: Option<PreviousAppHandle>) {
    if let Ok(mut guard) = previous_app_slot().lock() {
        *guard = handle;
    }
}

/// Returns a clone of the currently recorded previous OS application handle, if any.
#[must_use]
pub fn peek_previous_app() -> Option<PreviousAppHandle> {
    previous_app_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

/// Returns the current host platform's HUD window capabilities.
#[must_use]
pub fn capabilities() -> HudWindowCapabilities {
    #[cfg(target_os = "macos")]
    {
        capabilities_for_display_server(DisplayServer::MacOs)
    }
    #[cfg(target_os = "windows")]
    {
        capabilities_for_display_server(DisplayServer::Windows)
    }
    #[cfg(target_os = "linux")]
    {
        capabilities_for_display_server(linux::current_display_server())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        capabilities_for_display_server(DisplayServer::Unknown)
    }
}

/// Returns `true` when the active platform should defer HUD placement to the compositor
/// (for example on Linux Wayland sessions).
#[must_use]
pub fn should_skip_explicit_positioning() -> bool {
    !capabilities().supports_explicit_positioning
}

/// Returns `true` when explicit main-thread marshaling is required on this host and the caller
/// is currently executing off the UI/AppKit main thread.
#[must_use]
pub fn needs_main_thread_dispatch() -> bool {
    #[cfg(target_os = "macos")]
    {
        !macos::is_main_thread()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Applies OS-specific borderless floating overlay polish to the `quick-entry` window.
pub fn configure_hud_window(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::configure_hud_window(window)
    }
    #[cfg(target_os = "windows")]
    {
        windows::configure_hud_window(window)
    }
    #[cfg(target_os = "linux")]
    {
        linux::configure_hud_window(window)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = window;
        Ok(())
    }
}

/// Shows and focuses ONLY the `quick-entry` HUD window without raising the `main` app window.
pub fn show_and_focus_hud(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::show_and_focus_hud(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        window
            .show()
            .map_err(|err| format!("failed to show quick-entry window: {err}"))?;
        window
            .set_focus()
            .map_err(|err| format!("failed to focus quick-entry window: {err}"))?;
        Ok(())
    }
}

/// Captures the currently active external OS application handle and saves it for later restoration.
#[must_use]
pub fn capture_previous_app() -> Option<PreviousAppHandle> {
    let captured = capture_previous_app_raw();
    store_previous_app(captured.clone());
    captured
}

fn capture_previous_app_raw() -> Option<PreviousAppHandle> {
    #[cfg(target_os = "macos")]
    {
        macos::capture_previous_app()
    }
    #[cfg(target_os = "windows")]
    {
        windows::capture_previous_app()
    }
    #[cfg(target_os = "linux")]
    {
        linux::capture_previous_app()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// Restores OS focus to a specific previously captured [`PreviousAppHandle`].
pub fn restore_app_handle(handle: &PreviousAppHandle) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::restore_app_handle(handle)
    }
    #[cfg(target_os = "windows")]
    {
        windows::restore_app_handle(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::restore_app_handle(handle)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = handle;
        false
    }
}

/// Restores OS focus back to the most recently captured previous application and clears the slot.
pub fn restore_previous_app() -> bool {
    let handle = previous_app_slot()
        .lock()
        .ok()
        .and_then(|mut guard| guard.take());
    match handle {
        Some(prev) => restore_app_handle(&prev),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_display_server_detection_prefers_wayland_then_x11() {
        assert_eq!(
            detect_linux_display_server(Some("wayland"), None, Some(":0")),
            DisplayServer::Wayland
        );
        assert_eq!(
            detect_linux_display_server(Some("Wayland"), None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            detect_linux_display_server(None, Some("wayland-0"), Some(":0")),
            DisplayServer::Wayland
        );
        assert_eq!(
            detect_linux_display_server(Some("x11"), None, None),
            DisplayServer::X11
        );
        assert_eq!(
            detect_linux_display_server(None, None, Some(":1")),
            DisplayServer::X11
        );
        assert_eq!(
            detect_linux_display_server(Some("  "), Some(""), Some("")),
            DisplayServer::Unknown
        );
    }

    #[test]
    fn wayland_disables_explicit_positioning_while_x11_macos_windows_enable_it() {
        assert!(
            !capabilities_for_display_server(DisplayServer::Wayland).supports_explicit_positioning
        );
        assert!(capabilities_for_display_server(DisplayServer::X11).supports_explicit_positioning);
        assert!(
            capabilities_for_display_server(DisplayServer::MacOs).supports_explicit_positioning
        );
        assert!(capabilities_for_display_server(DisplayServer::MacOs).supports_fullscreen_overlay);
        assert!(
            capabilities_for_display_server(DisplayServer::Windows).supports_explicit_positioning
        );
        assert!(capabilities_for_display_server(DisplayServer::Windows).supports_focus_restore);
    }

    #[test]
    fn windows_hud_ex_style_sets_toolwindow_and_topmost_and_clears_appwindow() {
        const TOOLWINDOW: isize = 0x0000_0080;
        const TOPMOST: isize = 0x0000_0008;
        const APPWINDOW: isize = 0x0004_0000;
        const LAYERED: isize = 0x0008_0000;

        let initial = APPWINDOW | LAYERED;
        let updated = compute_windows_hud_ex_style(initial, TOOLWINDOW, TOPMOST, APPWINDOW);
        assert_ne!(updated & TOOLWINDOW, 0);
        assert_ne!(updated & TOPMOST, 0);
        assert_ne!(updated & LAYERED, 0);
        assert_eq!(updated & APPWINDOW, 0);
    }

    #[test]
    fn previous_app_slot_roundtrips_and_clears_on_restore() {
        store_previous_app(Some(PreviousAppHandle::synthetic(42)));
        assert_eq!(peek_previous_app(), Some(PreviousAppHandle::synthetic(42)));
        // Synthetic handles are safe no-ops on all host platforms.
        let _ = restore_previous_app();
        assert_eq!(peek_previous_app(), None);
    }
}
