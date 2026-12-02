//! Atomic desktop window state persistence and multi-monitor bounds validation.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use tauri::{
    App, Manager, PhysicalPosition, PhysicalSize, Position, Size, State, Window, WindowEvent,
};
use thiserror::Error;

use crate::DesktopState;

/// Default filename for persisted desktop window geometry and layout state.
pub const WINDOW_STATE_FILENAME: &str = "window-state.json";

/// Minimum permitted window width in pixels.
pub const MIN_WINDOW_WIDTH: u32 = 360;

/// Minimum permitted window height in pixels.
pub const MIN_WINDOW_HEIGHT: u32 = 480;

/// Default initial window width in pixels.
pub const DEFAULT_WINDOW_WIDTH: u32 = 1200;

/// Default initial window height in pixels.
pub const DEFAULT_WINDOW_HEIGHT: u32 = 800;

/// Minimum horizontal overlap (px) required with an active monitor to treat a saved position as visible.
pub const MIN_VISIBLE_OVERLAP_WIDTH: i32 = 100;

/// Minimum vertical overlap (px) required with an active monitor to treat a saved position as visible.
pub const MIN_VISIBLE_OVERLAP_HEIGHT: i32 = 80;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Persisted main desktop window geometry and layout preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    /// Window width in pixels (`>= 360`).
    pub width: u32,
    /// Window height in pixels (`>= 480`).
    pub height: u32,
    /// Window top-left X coordinate (may be negative on left-of-primary monitors).
    pub x: i32,
    /// Window top-left Y coordinate (may be negative on above-primary monitors).
    pub y: i32,
    /// Whether the window was maximized.
    #[serde(default)]
    pub maximized: bool,
    /// Whether Focus Mode (collapsed sidebar) was active.
    #[serde(default)]
    pub focus_mode: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            x: 100,
            y: 100,
            maximized: false,
            focus_mode: false,
        }
    }
}

/// Active OS monitor rectangle in virtual desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorRect {
    /// Monitor top-left X coordinate.
    pub x: i32,
    /// Monitor top-left Y coordinate.
    pub y: i32,
    /// Monitor width in pixels.
    pub width: u32,
    /// Monitor height in pixels.
    pub height: u32,
    /// Whether this monitor is the OS primary display.
    #[serde(default)]
    pub is_primary: bool,
}

impl MonitorRect {
    /// Returns the horizontal and vertical overlap in pixels between `self` and `state`.
    #[must_use]
    pub fn overlap_with(&self, state: &WindowState) -> (i64, i64) {
        let mon_left = i64::from(self.x);
        let mon_top = i64::from(self.y);
        let mon_right = mon_left + i64::from(self.width);
        let mon_bottom = mon_top + i64::from(self.height);

        let win_left = i64::from(state.x);
        let win_top = i64::from(state.y);
        let win_right = win_left + i64::from(state.width);
        let win_bottom = win_top + i64::from(state.height);

        let overlap_w = (win_right.min(mon_right) - win_left.max(mon_left)).max(0);
        let overlap_h = (win_bottom.min(mon_bottom) - win_top.max(mon_top)).max(0);
        (overlap_w, overlap_h)
    }
}

/// Errors encountered while persisting or reading [`WindowState`].
#[derive(Debug, Error)]
pub enum WindowStateError {
    /// Filesystem I/O failure.
    #[error("window state I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("window state JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Returns the platform-appropriate path for `window-state.json`.
#[must_use]
pub fn default_window_state_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.config_dir().join(WINDOW_STATE_FILENAME);
    }
    std::env::temp_dir()
        .join("opending")
        .join(WINDOW_STATE_FILENAME)
}

/// Enforces sane minimum window dimensions (`width >= 360`, `height >= 480`).
#[must_use]
pub fn enforce_min_bounds(mut state: WindowState) -> WindowState {
    state.width = state.width.max(MIN_WINDOW_WIDTH);
    state.height = state.height.max(MIN_WINDOW_HEIGHT);
    state
}

/// Validates saved window geometry against active OS monitors.
///
/// - Always enforces minimum dimensions (`width >= 360`, `height >= 480`).
/// - Preserves saved coordinates when the window overlaps at least one active monitor
///   by at least `100x80 px`.
/// - Otherwise (e.g. an external monitor was unplugged), clamps dimensions to fit the
///   primary monitor work area and centers the window cleanly on that primary monitor.
#[must_use]
pub fn clamp_window_to_monitors(saved: WindowState, monitors: &[MonitorRect]) -> WindowState {
    let bounded = enforce_min_bounds(saved);
    let usable_monitors: Vec<&MonitorRect> = monitors
        .iter()
        .filter(|m| m.width > 0 && m.height > 0)
        .collect();

    if usable_monitors.is_empty() {
        return bounded;
    }

    let has_visible_overlap = usable_monitors.iter().any(|monitor| {
        let (overlap_w, overlap_h) = monitor.overlap_with(&bounded);
        overlap_w >= i64::from(MIN_VISIBLE_OVERLAP_WIDTH)
            && overlap_h >= i64::from(MIN_VISIBLE_OVERLAP_HEIGHT)
    });

    if has_visible_overlap {
        return bounded;
    }

    let primary = usable_monitors
        .iter()
        .copied()
        .find(|m| m.is_primary)
        .unwrap_or(usable_monitors[0]);

    let width = bounded
        .width
        .min(primary.width.max(MIN_WINDOW_WIDTH))
        .max(MIN_WINDOW_WIDTH);
    let height = bounded
        .height
        .min(primary.height.max(MIN_WINDOW_HEIGHT))
        .max(MIN_WINDOW_HEIGHT);

    let offset_x = (i64::from(primary.width) - i64::from(width)).max(0) / 2;
    let offset_y = (i64::from(primary.height) - i64::from(height)).max(0) / 2;

    let x = i32::try_from(i64::from(primary.x) + offset_x).unwrap_or(primary.x);
    let y = i32::try_from(i64::from(primary.y) + offset_y).unwrap_or(primary.y);

    WindowState {
        width,
        height,
        x,
        y,
        maximized: bounded.maximized,
        focus_mode: bounded.focus_mode,
    }
}

/// Atomically persists [`WindowState`] to `path` via write-to-temp + `rename`.
///
/// On Unix platforms, the persisted file is created with `0600` permissions.
pub fn save_window_state(path: &Path, state: &WindowState) -> Result<(), WindowStateError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let sanitized = enforce_min_bounds(state.clone());
    let payload = serde_json::to_vec_pretty(&sanitized)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(WINDOW_STATE_FILENAME);
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);

    let write_result = (|| -> Result<(), WindowStateError> {
        let mut file = open_private_temp_file(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        enforce_private_permissions(&tmp_path)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_result
}

/// Loads [`WindowState`] from `path`, returning an error on missing or corrupt files.
pub fn try_load_window_state(path: &Path) -> Result<WindowState, WindowStateError> {
    let raw = fs::read_to_string(path)?;
    let parsed: WindowState = serde_json::from_str(&raw)?;
    Ok(enforce_min_bounds(parsed))
}

/// Loads [`WindowState`] from `path`, falling back cleanly to [`WindowState::default()`]
/// if the file does not exist or contains corrupt JSON.
#[must_use]
pub fn load_window_state(path: &Path) -> WindowState {
    try_load_window_state(path).unwrap_or_default()
}

fn open_private_temp_file(path: &Path) -> std::io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn enforce_private_permissions(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Computes the next [`WindowState`] from a window geometry event without clobbering
/// unmaximized restore bounds when the window is currently maximized.
#[must_use]
pub fn apply_window_event_geometry(
    prev: &WindowState,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    maximized: bool,
    focus_mode: bool,
) -> WindowState {
    if maximized {
        let mut preserved = enforce_min_bounds(prev.clone());
        preserved.maximized = true;
        preserved.focus_mode = focus_mode;
        preserved
    } else {
        enforce_min_bounds(WindowState {
            width,
            height,
            x,
            y,
            maximized: false,
            focus_mode,
        })
    }
}

/// Tauri command returning the persisted Focus Mode state.
#[tauri::command]
pub fn get_window_focus_mode(state: State<'_, DesktopState>) -> bool {
    state.focus_mode_enabled()
}

/// Tauri command updating and atomically persisting Focus Mode state without clobbering window bounds.
#[tauri::command]
pub fn set_window_focus_mode(enabled: bool, state: State<'_, DesktopState>) -> Result<(), String> {
    state.set_focus_mode(enabled);
    let mut updated = state.cached_window_state();
    updated.focus_mode = enabled;
    state.set_cached_window_state(updated.clone());
    save_window_state(state.window_state_path(), &updated).map_err(|err| err.to_string())
}

/// Restores the hidden `main` window's normal bounds, clamped to connected monitors.
/// The saved maximized flag is applied only when the window is first shown.
pub fn restore_main_window_state(app: &App) -> WindowState {
    let state_path = app
        .try_state::<DesktopState>()
        .map(|s| s.window_state_path().to_path_buf())
        .unwrap_or_else(default_window_state_path);

    let saved = load_window_state(&state_path);

    let Some(window) = app.get_webview_window("main") else {
        if let Some(state) = app.try_state::<DesktopState>() {
            state.set_cached_window_state(saved.clone());
        }
        return saved;
    };

    let primary_key = window
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| (*m.position(), *m.size()));

    let monitors: Vec<MonitorRect> = window
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let pos = *m.position();
            let size = *m.size();
            let is_primary = primary_key == Some((pos, size));
            MonitorRect {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                is_primary,
            }
        })
        .collect();

    let clamped = clamp_window_to_monitors(saved, &monitors);
    if let Some(state) = app.try_state::<DesktopState>() {
        state.set_cached_window_state(clamped.clone());
    }
    let _ = window.set_size(Size::Physical(PhysicalSize::new(
        clamped.width,
        clamped.height,
    )));
    let _ = window.set_position(Position::Physical(PhysicalPosition::new(
        clamped.x, clamped.y,
    )));
    clamped
}

/// Persists `main` window bounds when the window is moved, resized, closed, or destroyed.
///
/// While maximized, preserves the last unmaximized `(width, height, x, y)` restore bounds
/// and updates only `maximized` and `focus_mode`.
pub fn handle_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }

    let should_persist = matches!(
        event,
        WindowEvent::Moved(_)
            | WindowEvent::Resized(_)
            | WindowEvent::CloseRequested { .. }
            | WindowEvent::Destroyed
    );
    // Hidden startup moves/resizes must not overwrite the saved restore bounds or maximized flag.
    if !should_persist || !crate::main_window_has_opened(window.app_handle()) {
        return;
    }

    if window.is_minimized().unwrap_or(false) {
        return;
    }

    let Ok(size) = window.inner_size() else {
        return;
    };
    let Ok(pos) = window.outer_position() else {
        return;
    };
    if size.width == 0 || size.height == 0 {
        return;
    }

    let maximized = window.is_maximized().unwrap_or(false);

    if let Some(state) = window.app_handle().try_state::<DesktopState>() {
        let prev = state.cached_window_state();
        let next_state = apply_window_event_geometry(
            &prev,
            size.width,
            size.height,
            pos.x,
            pos.y,
            maximized,
            state.focus_mode_enabled(),
        );
        state.set_cached_window_state(next_state.clone());
        let _ = save_window_state(state.window_state_path(), &next_state);
    } else {
        let state_path = default_window_state_path();
        let prev = load_window_state(&state_path);
        let next_state = apply_window_event_geometry(
            &prev,
            size.width,
            size.height,
            pos.x,
            pos.y,
            maximized,
            prev.focus_mode,
        );
        let _ = save_window_state(&state_path, &next_state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "opending-window-state-test-{}-{name}-{}",
            std::process::id(),
            TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        dir.join(WINDOW_STATE_FILENAME)
    }

    #[test]
    fn atomic_persist_and_reload_roundtrip_with_private_unix_perms() {
        let path = temp_state_path("roundtrip");
        let saved = WindowState {
            width: 1440,
            height: 900,
            x: 120,
            y: 80,
            maximized: true,
            focus_mode: true,
        };

        save_window_state(&path, &saved).expect("save window state");
        let loaded = load_window_state(&path);
        assert_eq!(loaded, saved);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn multi_monitor_intersection_preserves_valid_secondary_display_position() {
        let monitors = vec![
            MonitorRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                is_primary: true,
            },
            MonitorRect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
                is_primary: false,
            },
        ];

        let saved = WindowState {
            width: 1280,
            height: 860,
            x: 2100,
            y: 120,
            maximized: false,
            focus_mode: true,
        };

        let result = clamp_window_to_monitors(saved.clone(), &monitors);
        assert_eq!(result, saved);
    }

    #[test]
    fn unplugged_external_monitor_clamps_and_centers_back_to_primary() {
        let primary_only = vec![MonitorRect {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
            is_primary: true,
        }];

        // Window was previously on an external monitor to the right (x=2400) and larger than laptop screen.
        let saved = WindowState {
            width: 1800,
            height: 1100,
            x: 2400,
            y: 200,
            maximized: false,
            focus_mode: true,
        };

        let clamped = clamp_window_to_monitors(saved, &primary_only);
        assert_eq!(clamped.width, 1440);
        assert_eq!(clamped.height, 900);
        assert_eq!(clamped.x, 0);
        assert_eq!(clamped.y, 0);
        assert!(clamped.focus_mode);

        // Smaller window off-screen should center on primary monitor.
        let offscreen_small = WindowState {
            width: 1000,
            height: 700,
            x: -2000,
            y: -1500,
            maximized: false,
            focus_mode: false,
        };
        let centered = clamp_window_to_monitors(offscreen_small, &primary_only);
        assert_eq!(centered.width, 1000);
        assert_eq!(centered.height, 700);
        assert_eq!(centered.x, 220);
        assert_eq!(centered.y, 100);
    }

    #[test]
    fn enforces_minimum_window_dimensions() {
        let monitors = vec![MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
        }];
        let tiny = WindowState {
            width: 120,
            height: 200,
            x: 100,
            y: 100,
            maximized: false,
            focus_mode: false,
        };

        let clamped = clamp_window_to_monitors(tiny, &monitors);
        assert_eq!(clamped.width, MIN_WINDOW_WIDTH);
        assert_eq!(clamped.height, MIN_WINDOW_HEIGHT);
    }

    #[test]
    fn corrupt_json_falls_back_cleanly_to_default() {
        let path = temp_state_path("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{not valid json!!!").unwrap();

        assert!(try_load_window_state(&path).is_err());
        assert_eq!(load_window_state(&path), WindowState::default());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn maximizing_preserves_unmaximized_restore_bounds_while_updating_flags() {
        let unmaximized = WindowState {
            width: 1180,
            height: 760,
            x: 150,
            y: 95,
            maximized: false,
            focus_mode: false,
        };

        // OS reports full-screen maximized geometry (2560x1400 at 0,0); restore bounds must stay 1180x760 @ 150,95.
        let while_maximized =
            apply_window_event_geometry(&unmaximized, 2560, 1400, 0, 0, true, true);
        assert_eq!(while_maximized.width, 1180);
        assert_eq!(while_maximized.height, 760);
        assert_eq!(while_maximized.x, 150);
        assert_eq!(while_maximized.y, 95);
        assert!(while_maximized.maximized);
        assert!(while_maximized.focus_mode);

        // Unmaximizing to a new normal geometry updates bounds and clears maximized flag.
        let restored =
            apply_window_event_geometry(&while_maximized, 1300, 820, 200, 110, false, false);
        assert_eq!(restored.width, 1300);
        assert_eq!(restored.height, 820);
        assert_eq!(restored.x, 200);
        assert_eq!(restored.y, 110);
        assert!(!restored.maximized);
        assert!(!restored.focus_mode);
    }
}
