//! Windows Win32 HUD overlay polish (`WS_EX_TOOLWINDOW` + topmost) and foreground `HWND` handoff.

use tauri::WebviewWindow;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_TOPMOST,
    IsWindow, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::window_platform::{PreviousAppHandle, compute_windows_hud_ex_style};

/// Configures the `quick-entry` Win32 window with `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` and removes
/// `WS_EX_APPWINDOW` so the borderless overlay floats cleanly without taking a taskbar slot.
pub fn configure_hud_window(window: &WebviewWindow) -> Result<(), String> {
    let _ = window.set_always_on_top(true);
    let _ = window.set_skip_taskbar(true);

    let hwnd = window
        .hwnd()
        .map_err(|err| format!("failed to obtain Win32 HWND: {err}"))?;
    let raw_hwnd = hwnd.0 as HWND;
    if raw_hwnd.is_null() {
        return Err("Win32 HWND was null".to_string());
    }

    // SAFETY: `raw_hwnd` is a valid top-level window handle owned by Tauri for the HUD window.
    #[allow(clippy::unnecessary_cast)]
    unsafe {
        let current = GetWindowLongPtrW(raw_hwnd, GWL_EXSTYLE) as isize;
        let updated = compute_windows_hud_ex_style(
            current,
            WS_EX_TOOLWINDOW as isize,
            WS_EX_TOPMOST as isize,
            WS_EX_APPWINDOW as isize,
        );
        SetWindowLongPtrW(raw_hwnd, GWL_EXSTYLE, updated as _);
        SetWindowPos(
            raw_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    Ok(())
}

/// Captures the currently active foreground `HWND` when it belongs to an external process.
#[must_use]
pub fn capture_previous_app() -> Option<PreviousAppHandle> {
    // SAFETY: `GetForegroundWindow` and `GetWindowThreadProcessId` are safe read-only Win32 calls.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        Some(PreviousAppHandle::windows(hwnd as isize))
    }
}

/// Restores foreground focus to the previously captured Win32 `HWND`.
pub fn restore_app_handle(handle: &PreviousAppHandle) -> bool {
    let PreviousAppHandle::Windows { hwnd } = *handle else {
        return false;
    };
    if hwnd == 0 {
        return false;
    }

    let raw_hwnd = hwnd as HWND;
    // SAFETY: `IsWindow` validates the handle before calling `SetForegroundWindow`.
    unsafe {
        if IsWindow(raw_hwnd) == 0 {
            return false;
        }
        SetForegroundWindow(raw_hwnd) != 0
    }
}
