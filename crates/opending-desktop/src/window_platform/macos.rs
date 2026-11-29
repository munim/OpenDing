//! macOS AppKit HUD overlay polish and frontmost application focus handoff.
//!
//! Uses `objc2-app-kit` directly against Tauri's `NSWindow` handle so the Quick Entry HUD floats
//! over fullscreen macOS Spaces without switching Spaces and restores focus cleanly on dismiss.

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSFloatingWindowLevel, NSRunningApplication,
    NSWindow, NSWindowCollectionBehavior, NSWorkspace,
};
use tauri::WebviewWindow;

use crate::window_platform::PreviousAppHandle;

/// Returns `true` when executing on the macOS AppKit main thread.
#[must_use]
pub fn is_main_thread() -> bool {
    MainThreadMarker::new().is_some()
}

/// Returns the AppKit [`NSWindowCollectionBehavior`] used for the borderless Quick Entry HUD.
///
/// Combines `CanJoinAllSpaces` and `FullScreenAuxiliary` (AppKit forbids combining
/// `CanJoinAllSpaces` with `MoveToActiveSpace` simultaneously because they are mutually exclusive
/// in `-[NSWindow setCollectionBehavior:]`; `CanJoinAllSpaces | FullScreenAuxiliary` achieves the
/// full overlay behavior across desktop and fullscreen Spaces without switching Spaces).
#[must_use]
pub const fn hud_collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        .union(NSWindowCollectionBehavior::FullScreenAuxiliary)
        .union(NSWindowCollectionBehavior::Stationary)
        .union(NSWindowCollectionBehavior::IgnoresCycle)
}

/// Configures the `quick-entry` `NSWindow` to float above regular and fullscreen Spaces.
pub fn configure_hud_window(window: &WebviewWindow) -> Result<(), String> {
    let _ = window.set_always_on_top(true);
    let _ = window.set_visible_on_all_workspaces(true);

    let raw_ns_window = window
        .ns_window()
        .map_err(|err| format!("failed to obtain NSWindow handle: {err}"))?;
    if raw_ns_window.is_null() {
        return Err("NSWindow handle was null".to_string());
    }

    autoreleasepool(|_| {
        // SAFETY: Tauri guarantees `ns_window()` points to a valid AppKit `NSWindow` instance on
        // the main thread during window setup/runtime. We borrow it only for this call.
        unsafe {
            let ns_window = &*(raw_ns_window.cast::<NSWindow>());
            ns_window.setCollectionBehavior(hud_collection_behavior());
            ns_window.setLevel(NSFloatingWindowLevel);
            ns_window.setHidesOnDeactivate(false);
            ns_window.setHasShadow(false);
        }
    });

    Ok(())
}

/// Reveals and focuses ONLY the `quick-entry` HUD window without raising OpenDing's `main` window.
///
/// Uses `NSRunningApplication::currentApplication().activateWithOptions(ActivateIgnoringOtherApps)`
/// WITHOUT `ActivateAllWindows` so macOS delivers keyboard input to the floating HUD while leaving
/// the user's previous application and OpenDing's main window in their existing Z-order.
pub fn show_and_focus_hud(window: &WebviewWindow) -> Result<(), String> {
    window
        .show()
        .map_err(|err| format!("failed to show quick-entry window: {err}"))?;

    let raw_ns_window = window
        .ns_window()
        .map_err(|err| format!("failed to obtain NSWindow handle: {err}"))?;
    if raw_ns_window.is_null() {
        return Err("NSWindow handle was null".to_string());
    }

    autoreleasepool(|_| {
        // SAFETY: Called on the macOS AppKit main thread with a valid Tauri-owned `NSWindow`.
        unsafe {
            let ns_window = &*(raw_ns_window.cast::<NSWindow>());
            ns_window.setCollectionBehavior(hud_collection_behavior());
            ns_window.setLevel(NSFloatingWindowLevel);
            ns_window.setHidesOnDeactivate(false);
            ns_window.setHasShadow(false);
            ns_window.orderFrontRegardless();
            ns_window.makeKeyAndOrderFront(None);
        }

        // Activate ONLY the key HUD window without `ActivateAllWindows` so the main app window
        // stays behind the user's current workspace.
        let current_app = NSRunningApplication::currentApplication();
        #[allow(deprecated)]
        let _ = current_app
            .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    });

    Ok(())
}

/// Captures the currently frontmost external macOS application via `NSWorkspace`.
///
/// Must be invoked on the AppKit main thread. Returns `None` if OpenDing itself is already
/// frontmost so re-summoning never clobbers the external return target.
#[must_use]
pub fn capture_previous_app() -> Option<PreviousAppHandle> {
    autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let frontmost = workspace.frontmostApplication()?;
        let pid = frontmost.processIdentifier();
        let self_pid = i32::try_from(std::process::id()).ok();
        if pid <= 0 || self_pid == Some(pid) {
            return None;
        }
        Some(PreviousAppHandle::macos(pid))
    })
}

/// Restores focus to the previously active macOS application identified by `handle`.
pub fn restore_app_handle(handle: &PreviousAppHandle) -> bool {
    let PreviousAppHandle::MacOs { pid } = *handle else {
        return false;
    };
    if pid <= 0 {
        return false;
    }

    autoreleasepool(|_| {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return false;
        };

        // On macOS 14+, explicitly yield activation cooperatively to the previous app before
        // activating it so focus returns reliably even when OpenDing's HUD was just key.
        if let Some(mtm) = MainThreadMarker::new() {
            let ns_app = NSApplication::sharedApplication(mtm);
            ns_app.yieldActivationToApplication(&app);
        }

        #[allow(deprecated)]
        app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_collection_behavior_joins_all_spaces_and_fullscreen_auxiliary() {
        let behavior = hud_collection_behavior();
        assert!(behavior.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(behavior.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
        assert!(!behavior.contains(NSWindowCollectionBehavior::MoveToActiveSpace));
    }

    #[test]
    fn macos_restore_rejects_non_macos_and_invalid_pids() {
        assert!(!restore_app_handle(&PreviousAppHandle::synthetic(1)));
        assert!(!restore_app_handle(&PreviousAppHandle::macos(0)));
        assert!(!restore_app_handle(&PreviousAppHandle::macos(-1)));
    }
}
