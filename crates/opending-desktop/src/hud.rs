//! Pre-warmed `<50ms` borderless Quick Entry HUD controller, geometry math, and blur guard.
//!
//! The `quick-entry` WebView is pre-warmed on app boot pointing at `/quick-entry` and is never
//! destroyed on dismiss; show/hide cycles only reposition, show/hide, and emit `opending://qe-reset`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tauri::{
    App, AppHandle, Emitter, LogicalSize, Manager, Monitor, PhysicalPosition, Position, Size,
    WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::DesktopState;
use crate::ipc::QuickEntryPrefill;
use crate::window_platform::{self, PreviousAppHandle};

/// Tauri window label for the pre-warmed Quick Entry HUD overlay.
pub const HUD_WINDOW_LABEL: &str = "quick-entry";
/// Frontend route loaded inside the pre-warmed Quick Entry WebView.
pub const HUD_ROUTE_PATH: &str = "/quick-entry";
/// Fixed logical width of the borderless Quick Entry HUD.
pub const HUD_WIDTH: f64 = 540.0;
/// Default initial logical height of the Quick Entry HUD.
pub const HUD_DEFAULT_HEIGHT: f64 = 320.0;
/// Minimum clamped logical height of the Quick Entry HUD.
pub const HUD_MIN_HEIGHT: f64 = 150.0;
/// Maximum clamped logical height of the Quick Entry HUD.
pub const HUD_MAX_HEIGHT: f64 = 560.0;
/// Minimum supported display scale factor for HiDPI clamping.
pub const MIN_SCALE_FACTOR: f64 = 0.5;
/// Maximum supported display scale factor for HiDPI clamping.
pub const MAX_SCALE_FACTOR: f64 = 4.0;
/// Target reveal latency budget in milliseconds (`hotkey_received -> hud_visible`).
pub const HUD_REVEAL_BUDGET_MS: u64 = 50;
/// Target reveal latency budget in microseconds (`50 ms`).
pub const HUD_REVEAL_BUDGET_US: u64 = HUD_REVEAL_BUDGET_MS * 1_000;
/// Tauri event emitted to the `quick-entry` WebView on every reveal to reset state cleanly.
pub const HUD_RESET_EVENT: &str = "opending://qe-reset";
/// Default capture destination embedded in [`QuickEntryResetPayload`].
pub const HUD_DEFAULT_DESTINATION: &str = "Inbox";

/// Logical monitor bounding rectangle and display scale factor used for HUD geometry calculation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorRect {
    /// Logical origin X coordinate (may be negative on secondary monitors left of primary).
    pub x: f64,
    /// Logical origin Y coordinate (may be negative on secondary monitors above primary).
    pub y: f64,
    /// Logical monitor width in points.
    pub width: f64,
    /// Logical monitor height in points.
    pub height: f64,
    /// Display HiDPI scale factor (sanitized into `0.5..=4.0`).
    pub scale_factor: f64,
}

impl MonitorRect {
    /// Constructs a [`MonitorRect`] from physical pixel metrics and a HiDPI scale factor.
    #[must_use]
    pub fn from_physical(
        phys_x: f64,
        phys_y: f64,
        phys_width: f64,
        phys_height: f64,
        scale_factor: f64,
    ) -> Self {
        let scale = sanitize_scale_factor(scale_factor);
        Self {
            x: phys_x / scale,
            y: phys_y / scale,
            width: (phys_width / scale).max(0.0),
            height: (phys_height / scale).max(0.0),
            scale_factor: scale,
        }
    }

    /// Constructs a [`MonitorRect`] from a Tauri [`Monitor`] handle.
    #[must_use]
    pub fn from_tauri_monitor(monitor: &Monitor) -> Self {
        let pos = monitor.position();
        let size = monitor.size();
        Self::from_physical(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(size.width),
            f64::from(size.height),
            monitor.scale_factor(),
        )
    }

    /// Returns `true` when `point` lies within `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub fn contains_point(&self, point: ScreenPoint) -> bool {
        if !self.is_valid() || !point.is_finite() {
            return false;
        }
        point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }

    /// Returns `true` when all coordinates are finite and dimensions are strictly positive.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// 2D screen coordinate in logical points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate.
    pub y: f64,
}

impl ScreenPoint {
    /// Creates a new [`ScreenPoint`].
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Returns `true` when both `x` and `y` are finite numbers.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// Logical dimensions of the Quick Entry HUD window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudSize {
    /// Logical width in points.
    pub width: f64,
    /// Logical height in points.
    pub height: f64,
}

impl HudSize {
    /// Creates a new [`HudSize`].
    #[must_use]
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

impl Default for HudSize {
    fn default() -> Self {
        Self {
            width: HUD_WIDTH,
            height: HUD_DEFAULT_HEIGHT,
        }
    }
}

/// Computed logical top-left position for the Quick Entry HUD window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudPosition {
    /// Logical X coordinate.
    pub x: f64,
    /// Logical Y coordinate.
    pub y: f64,
    /// Effective clamped HiDPI scale factor used to pixel-snap coordinates.
    pub scale_factor: f64,
}

/// Physical-pixel monitor bounds and HiDPI scale factor from the OS virtual desktop.
///
/// Preserves the raw physical origin (`phys_x`, `phys_y`) untouched so mixed-DPI multi-monitor
/// placement computes exact `Position::Physical` coordinates without cross-monitor DPI drift.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalMonitorRect {
    /// Physical origin X coordinate in OS virtual screen pixels.
    pub phys_x: i32,
    /// Physical origin Y coordinate in OS virtual screen pixels.
    pub phys_y: i32,
    /// Physical monitor width in pixels.
    pub phys_width: u32,
    /// Physical monitor height in pixels.
    pub phys_height: u32,
    /// Display HiDPI scale factor (sanitized into `0.5..=4.0`).
    pub scale_factor: f64,
}

impl PhysicalMonitorRect {
    /// Constructs a [`PhysicalMonitorRect`] directly from a Tauri [`Monitor`] handle.
    #[must_use]
    pub fn from_tauri_monitor(monitor: &Monitor) -> Self {
        let pos = monitor.position();
        let size = monitor.size();
        Self {
            phys_x: pos.x,
            phys_y: pos.y,
            phys_width: size.width,
            phys_height: size.height,
            scale_factor: sanitize_scale_factor(monitor.scale_factor()),
        }
    }

    /// Returns `true` when `phys_point` lies within this monitor's physical bounds.
    #[must_use]
    pub fn contains_physical_point(&self, phys_point: ScreenPoint) -> bool {
        if self.phys_width == 0 || self.phys_height == 0 || !phys_point.is_finite() {
            return false;
        }
        let left = f64::from(self.phys_x);
        let top = f64::from(self.phys_y);
        let right = left + f64::from(self.phys_width);
        let bottom = top + f64::from(self.phys_height);
        phys_point.x >= left && phys_point.x < right && phys_point.y >= top && phys_point.y < bottom
    }

    /// Returns `true` when dimensions are strictly positive.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.phys_width > 0 && self.phys_height > 0
    }
}

/// Computed physical top-left position for `Position::Physical` placement on mixed-DPI displays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalHudPosition {
    /// Physical X coordinate in virtual screen pixels.
    pub x: i32,
    /// Physical Y coordinate in virtual screen pixels.
    pub y: i32,
    /// Target monitor's effective clamped HiDPI scale factor.
    pub scale_factor: f64,
}

/// Payload emitted via [`HUD_RESET_EVENT`] (`opending://qe-reset`) whenever the HUD is revealed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickEntryResetPayload {
    /// Default destination for the fresh capture card (`"Inbox"`).
    pub destination: String,
    /// Optional CLI/external prefill fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill: Option<QuickEntryPrefill>,
}

impl QuickEntryResetPayload {
    /// Builds a reset payload targeting `Inbox` with optional prefill data.
    #[must_use]
    pub fn inbox(prefill: Option<QuickEntryPrefill>) -> Self {
        Self {
            destination: HUD_DEFAULT_DESTINATION.to_string(),
            prefill,
        }
    }
}

/// Sanitizes a display scale factor into `[MIN_SCALE_FACTOR, MAX_SCALE_FACTOR]`.
#[must_use]
pub fn sanitize_scale_factor(scale_factor: f64) -> f64 {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return 1.0;
    }
    scale_factor.clamp(MIN_SCALE_FACTOR, MAX_SCALE_FACTOR)
}

/// Clamps any requested Quick Entry HUD height safely into `[HUD_MIN_HEIGHT, HUD_MAX_HEIGHT]`.
///
/// Non-finite inputs are handled safely: `NaN` falls back to [`HUD_DEFAULT_HEIGHT`],
/// `+inf` clamps to [`HUD_MAX_HEIGHT`], and `-inf` clamps to [`HUD_MIN_HEIGHT`].
#[must_use]
pub fn clamp_hud_height(height_px: f64) -> f64 {
    if height_px.is_nan() {
        return HUD_DEFAULT_HEIGHT;
    }
    if height_px.is_infinite() {
        return if height_px.is_sign_positive() {
            HUD_MAX_HEIGHT
        } else {
            HUD_MIN_HEIGHT
        };
    }
    height_px.clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT)
}

/// Selects the monitor containing `cursor_pos`, falling back to the first valid monitor.
#[must_use]
pub fn select_active_monitor(
    monitors: &[MonitorRect],
    cursor_pos: Option<ScreenPoint>,
) -> Option<MonitorRect> {
    if let Some(cursor) = cursor_pos.filter(ScreenPoint::is_finite)
        && let Some(found) = monitors.iter().copied().find(|m| m.contains_point(cursor))
    {
        return Some(found);
    }
    monitors.iter().copied().find(MonitorRect::is_valid)
}

/// Computes the centered upper-third logical position for the Quick Entry HUD on `monitor_rect`.
///
/// - Centers horizontally on `monitor_rect`.
/// - Anchors vertically in the upper third (`monitor.y + (monitor.height - hud.height) / 3.0`),
///   preventing top/bottom overflow on compact displays.
/// - Preserves negative monitor coordinates on left/above secondary displays.
/// - Clamps HiDPI scale factor into `0.5..=4.0` and snaps coordinates cleanly to the physical grid.
#[must_use]
pub fn compute_hud_position(
    monitor_rect: MonitorRect,
    cursor_pos: Option<ScreenPoint>,
    hud_size: HudSize,
) -> HudPosition {
    let scale = sanitize_scale_factor(monitor_rect.scale_factor);
    let safe_w = if hud_size.width.is_finite() && hud_size.width > 0.0 {
        hud_size.width
    } else {
        HUD_WIDTH
    };
    let safe_h = clamp_hud_height(hud_size.height);

    if !monitor_rect.is_valid() {
        if let Some(cursor) = cursor_pos.filter(ScreenPoint::is_finite) {
            return HudPosition {
                x: snap_to_scale(cursor.x - safe_w / 2.0, scale),
                y: snap_to_scale(cursor.y - safe_h / 3.0, scale),
                scale_factor: scale,
            };
        }
        return HudPosition {
            x: 0.0,
            y: 0.0,
            scale_factor: scale,
        };
    }

    let max_x_offset = (monitor_rect.width - safe_w).max(0.0);
    let max_y_offset = (monitor_rect.height - safe_h).max(0.0);

    let min_x = monitor_rect.x;
    let max_x = monitor_rect.x + max_x_offset;
    let min_y = monitor_rect.y;
    let max_y = monitor_rect.y + max_y_offset;

    let raw_x = monitor_rect.x + max_x_offset / 2.0;
    let raw_y = monitor_rect.y + max_y_offset / 3.0;

    let x = snap_to_scale(raw_x, scale).clamp(min_x, max_x);
    let y = snap_to_scale(raw_y, scale).clamp(min_y, max_y);

    HudPosition {
        x,
        y,
        scale_factor: scale,
    }
}

fn snap_to_scale(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}

/// Selects the physical monitor containing `cursor_phys`, falling back to the first valid monitor.
#[must_use]
pub fn select_active_physical_monitor(
    monitors: &[PhysicalMonitorRect],
    cursor_phys: Option<ScreenPoint>,
) -> Option<PhysicalMonitorRect> {
    if let Some(cursor) = cursor_phys.filter(ScreenPoint::is_finite)
        && let Some(found) = monitors
            .iter()
            .copied()
            .find(|monitor| monitor.contains_physical_point(cursor))
    {
        return Some(found);
    }
    monitors.iter().copied().find(PhysicalMonitorRect::is_valid)
}

/// Computes exact physical `(x, y)` coordinates on `monitor` for mixed-DPI multi-monitor setups.
///
/// Computes centered upper-third logical offsets relative to `(0, 0)` on `monitor`, scales ONLY
/// those local offsets by `monitor.scale_factor`, and adds them directly to `monitor.phys_x/y`.
#[must_use]
pub fn compute_hud_physical_position(
    monitor: PhysicalMonitorRect,
    cursor_phys: Option<ScreenPoint>,
    hud_size: HudSize,
) -> PhysicalHudPosition {
    let scale = sanitize_scale_factor(monitor.scale_factor);
    let local_rect = MonitorRect {
        x: 0.0,
        y: 0.0,
        width: f64::from(monitor.phys_width) / scale,
        height: f64::from(monitor.phys_height) / scale,
        scale_factor: scale,
    };
    let local_cursor = cursor_phys.filter(ScreenPoint::is_finite).map(|cursor| {
        ScreenPoint::new(
            (cursor.x - f64::from(monitor.phys_x)) / scale,
            (cursor.y - f64::from(monitor.phys_y)) / scale,
        )
    });
    let offset = compute_hud_position(local_rect, local_cursor, hud_size);
    let dx = (offset.x * scale).round() as i32;
    let dy = (offset.y * scale).round() as i32;

    PhysicalHudPosition {
        x: monitor.phys_x.saturating_add(dx),
        y: monitor.phys_y.saturating_add(dy),
        scale_factor: scale,
    }
}

/// Platform window operations required by [`HudController`].
///
/// Abstracted behind a trait so the full show/hide/blur/resize state machine and `<50 ms`
/// latency harness run deterministically in unit tests without spawning a GUI WebView.
pub trait HudWindowDriver {
    /// Returns the active physical monitor rect and optional physical cursor position.
    fn active_physical_monitor_and_cursor(
        &self,
    ) -> (Option<PhysicalMonitorRect>, Option<ScreenPoint>);
    /// Returns `true` when explicit `(x, y)` positioning should be applied (false on Wayland).
    fn should_position(&self) -> bool;
    /// Moves ONLY the `quick-entry` window to physical `position`.
    fn set_physical_position(&self, position: PhysicalHudPosition) -> Result<(), String>;
    /// Resizes ONLY the `quick-entry` window to `(width, height)` in logical points.
    fn set_size(&self, width: f64, height: f64) -> Result<(), String>;
    /// Shows and focuses ONLY the `quick-entry` window without raising the main window.
    fn show_and_focus_hud(&self) -> Result<(), String>;
    /// Hides the `quick-entry` window without destroying its WebView.
    fn hide_hud(&self) -> Result<(), String>;
    /// Emits [`HUD_RESET_EVENT`] (`opending://qe-reset`) to the `quick-entry` WebView.
    fn emit_reset(&self, payload: &QuickEntryResetPayload) -> Result<(), String>;
    /// Captures the previously active external OS application handle.
    fn capture_previous_app(&self) -> Option<PreviousAppHandle>;
    /// Returns `true` when OpenDing's own `main` window already has OS focus.
    fn is_main_focused(&self) -> bool {
        false
    }
    /// Clears any cached global previous-app handle without activating another application.
    fn clear_previous_app(&self) {}
    /// Restores OS focus to the previously active external OS application handle.
    fn restore_previous_app(&self, handle: Option<&PreviousAppHandle>) -> bool;
}

/// Stateful controller tracking Quick Entry HUD visibility, blur-to-dismiss guard, latency
/// telemetry, resident daemon mode, and last prefill payload.
#[derive(Debug)]
pub struct HudController {
    visible: AtomicBool,
    sub_picker_open: AtomicBool,
    last_reveal_latency_us: AtomicU64,
    resident_mode: AtomicBool,
    last_prefill: Mutex<Option<QuickEntryPrefill>>,
    previous_app: Mutex<Option<PreviousAppHandle>>,
    current_height: Mutex<f64>,
}

impl Default for HudController {
    fn default() -> Self {
        Self::new()
    }
}

impl HudController {
    /// Creates a new [`HudController`] initialized in hidden resident mode.
    #[must_use]
    pub fn new() -> Self {
        Self {
            visible: AtomicBool::new(false),
            sub_picker_open: AtomicBool::new(false),
            last_reveal_latency_us: AtomicU64::new(0),
            resident_mode: AtomicBool::new(true),
            last_prefill: Mutex::new(None),
            previous_app: Mutex::new(None),
            current_height: Mutex::new(HUD_DEFAULT_HEIGHT),
        }
    }

    /// Returns whether the Quick Entry HUD is currently visible.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }

    /// Returns whether a floating sub-picker (date/project/tag popover) is currently open.
    #[must_use]
    pub fn is_sub_picker_open(&self) -> bool {
        self.sub_picker_open.load(Ordering::Acquire)
    }

    /// Updates the blur-to-dismiss guard flag while a floating sub-picker is open.
    pub fn set_sub_picker_open(&self, open: bool) {
        self.sub_picker_open.store(open, Ordering::Release);
    }

    /// Returns the most recent `hotkey_received -> hud_visible` latency in microseconds.
    #[must_use]
    pub fn last_reveal_latency_us(&self) -> u64 {
        self.last_reveal_latency_us.load(Ordering::Acquire)
    }

    /// Returns whether resident tray daemon mode is enabled (close-to-tray on main window).
    #[must_use]
    pub fn resident_mode(&self) -> bool {
        self.resident_mode.load(Ordering::Acquire)
    }

    /// Enables or disables resident tray daemon mode.
    pub fn set_resident_mode(&self, enabled: bool) {
        self.resident_mode.store(enabled, Ordering::Release);
    }

    /// Returns the most recent prefill payload dispatched to the Quick Entry HUD.
    #[must_use]
    pub fn last_prefill(&self) -> Option<QuickEntryPrefill> {
        self.last_prefill
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Returns the current clamped logical height of the Quick Entry HUD.
    #[must_use]
    pub fn current_height(&self) -> f64 {
        self.current_height
            .lock()
            .map(|guard| *guard)
            .unwrap_or(HUD_DEFAULT_HEIGHT)
    }

    /// Reveals the pre-warmed Quick Entry HUD through `driver`, recording reveal latency in us.
    pub fn show_with_driver(
        &self,
        driver: &dyn HudWindowDriver,
        prefill: Option<QuickEntryPrefill>,
    ) -> Result<u64, String> {
        let started = Instant::now();

        // Capture previous active OS app only when transitioning from hidden -> visible so
        // re-summoning while open never overwrites the external target with OpenDing itself.
        if !self.is_visible() {
            let captured = driver.capture_previous_app();
            if let Ok(mut guard) = self.previous_app.lock() {
                *guard = captured;
            }
        }

        if driver.should_position() {
            let (monitor, cursor) = driver.active_physical_monitor_and_cursor();
            if let Some(monitor_rect) = monitor {
                let pos = compute_hud_physical_position(
                    monitor_rect,
                    cursor,
                    HudSize::new(HUD_WIDTH, self.current_height()),
                );
                driver.set_physical_position(pos)?;
            }
        }

        if let Ok(mut guard) = self.last_prefill.lock() {
            *guard = prefill.clone();
        }

        let reset_payload = QuickEntryResetPayload::inbox(prefill);
        driver.emit_reset(&reset_payload)?;
        driver.show_and_focus_hud()?;

        self.sub_picker_open.store(false, Ordering::Release);
        self.visible.store(true, Ordering::Release);

        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.last_reveal_latency_us
            .store(elapsed_us, Ordering::Release);

        #[cfg(debug_assertions)]
        if elapsed_us > HUD_REVEAL_BUDGET_US {
            eprintln!(
                "[opending-hud] reveal latency {elapsed_us}us exceeded {}us budget",
                HUD_REVEAL_BUDGET_US
            );
        }

        Ok(elapsed_us)
    }

    /// Hides the Quick Entry HUD without destroying the WebView and restores OS focus cleanly.
    ///
    /// Clears `visible` and `sub_picker_open` and takes `previous_app` BEFORE invoking
    /// `driver.hide_hud()` so any synchronous `WindowEvent::Focused(false)` blur callback fired
    /// while hiding never re-enters `hide_with_driver` or double-restores OS focus.
    pub fn hide_with_driver(&self, driver: &dyn HudWindowDriver) -> Result<(), String> {
        let was_visible = self.visible.swap(false, Ordering::AcqRel);
        self.sub_picker_open.store(false, Ordering::Release);

        // Inspect `main` focus BEFORE hiding the HUD so macOS AppKit promoting `main` to key
        // window as a side effect of hiding the HUD does not suppress external-app restoration.
        let main_already_focused = driver.is_main_focused();

        let previous = self
            .previous_app
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());

        if let Err(err) = driver.hide_hud() {
            if was_visible {
                self.visible.store(true, Ordering::Release);
            }
            if let Ok(mut guard) = self.previous_app.lock()
                && guard.is_none()
            {
                *guard = previous;
            }
            return Err(err);
        }

        if main_already_focused {
            driver.clear_previous_app();
        } else if was_visible || previous.is_some() {
            let _ = driver.restore_previous_app(previous.as_ref());
        }
        Ok(())
    }

    /// Handles a HUD window blur event: dismisses ONLY when `!sub_picker_open`.
    ///
    /// Returns `Ok(true)` if the HUD was hidden, or `Ok(false)` if dismissal was suppressed.
    pub fn on_blur_with_driver(&self, driver: &dyn HudWindowDriver) -> Result<bool, String> {
        if !self.is_visible() || self.is_sub_picker_open() {
            return Ok(false);
        }
        self.hide_with_driver(driver)?;
        Ok(true)
    }

    /// Smoothly resizes the HUD height within `150.0..=560.0` without changing width.
    pub fn resize_with_driver(
        &self,
        driver: &dyn HudWindowDriver,
        height_px: f64,
    ) -> Result<f64, String> {
        let clamped = clamp_hud_height(height_px);
        let unchanged = self
            .current_height
            .lock()
            .map(|current| (*current - clamped).abs() < 0.5)
            .unwrap_or(false);
        if unchanged {
            return Ok(clamped);
        }

        driver.set_size(HUD_WIDTH, clamped)?;
        if let Ok(mut current) = self.current_height.lock() {
            *current = clamped;
        }
        Ok(clamped)
    }
}

struct TauriHudDriver<'a> {
    app: &'a AppHandle,
}

impl<'a> TauriHudDriver<'a> {
    fn hud_window(&self) -> Result<WebviewWindow, String> {
        self.app
            .get_webview_window(HUD_WINDOW_LABEL)
            .ok_or_else(|| "quick-entry window is not available".to_string())
    }
}

impl HudWindowDriver for TauriHudDriver<'_> {
    fn active_physical_monitor_and_cursor(
        &self,
    ) -> (Option<PhysicalMonitorRect>, Option<ScreenPoint>) {
        let window = self.app.get_webview_window(HUD_WINDOW_LABEL);
        let cursor_phys = self
            .app
            .cursor_position()
            .ok()
            .map(|pos| ScreenPoint::new(pos.x, pos.y));

        let monitors: Vec<PhysicalMonitorRect> = window
            .as_ref()
            .and_then(|win| win.available_monitors().ok())
            .unwrap_or_default()
            .iter()
            .map(PhysicalMonitorRect::from_tauri_monitor)
            .collect();

        if let Some(cursor) = cursor_phys
            && let Some(found) = monitors
                .iter()
                .copied()
                .find(|monitor| monitor.contains_physical_point(cursor))
        {
            return (Some(found), Some(cursor));
        }

        // Fall back to current/primary monitor when cursor is unavailable or out of bounds.
        let fallback_monitor = window
            .as_ref()
            .and_then(|win| win.current_monitor().ok().flatten())
            .or_else(|| {
                window
                    .as_ref()
                    .and_then(|win| win.primary_monitor().ok().flatten())
            })
            .map(|monitor| PhysicalMonitorRect::from_tauri_monitor(&monitor))
            .or_else(|| select_active_physical_monitor(&monitors, None));

        (fallback_monitor, cursor_phys)
    }

    fn should_position(&self) -> bool {
        !window_platform::should_skip_explicit_positioning()
    }

    fn set_physical_position(&self, position: PhysicalHudPosition) -> Result<(), String> {
        let window = self.hud_window()?;
        window
            .set_position(Position::Physical(PhysicalPosition::new(
                position.x, position.y,
            )))
            .map_err(|err| format!("failed to position quick-entry window: {err}"))
    }

    fn set_size(&self, width: f64, height: f64) -> Result<(), String> {
        let window = self.hud_window()?;
        window
            .set_size(Size::Logical(LogicalSize::new(width, height)))
            .map_err(|err| format!("failed to resize quick-entry window: {err}"))
    }

    fn show_and_focus_hud(&self) -> Result<(), String> {
        let window = self.hud_window()?;
        window_platform::show_and_focus_hud(&window)
    }

    fn hide_hud(&self) -> Result<(), String> {
        if let Some(window) = self.app.get_webview_window(HUD_WINDOW_LABEL) {
            window
                .hide()
                .map_err(|err| format!("failed to hide quick-entry window: {err}"))?;
        }
        Ok(())
    }

    fn emit_reset(&self, payload: &QuickEntryResetPayload) -> Result<(), String> {
        let window = self.hud_window()?;
        window
            .emit(HUD_RESET_EVENT, payload)
            .map_err(|err| format!("failed to emit {HUD_RESET_EVENT}: {err}"))
    }

    fn capture_previous_app(&self) -> Option<PreviousAppHandle> {
        window_platform::capture_previous_app()
    }

    fn is_main_focused(&self) -> bool {
        self.app
            .get_webview_window("main")
            .and_then(|win| win.is_focused().ok())
            .unwrap_or(false)
    }

    fn clear_previous_app(&self) {
        window_platform::store_previous_app(None);
    }

    fn restore_previous_app(&self, handle: Option<&PreviousAppHandle>) -> bool {
        if let Some(prev) = handle {
            // Clear the global slot as well so subsequent calls never double-restore.
            window_platform::store_previous_app(None);
            window_platform::restore_app_handle(prev)
        } else {
            window_platform::restore_previous_app()
        }
    }
}

/// Pre-warms the hidden `quick-entry` WebView pointing at `/quick-entry` and applies native
/// OS floating-HUD polish on application boot.
pub fn prewarm_quick_entry(app: &App) -> tauri::Result<()> {
    let window = if let Some(existing) = app.get_webview_window(HUD_WINDOW_LABEL) {
        ensure_quick_entry_route(&existing);
        existing
    } else {
        WebviewWindowBuilder::new(app, HUD_WINDOW_LABEL, WebviewUrl::App("quick-entry".into()))
            .title("OpenDing Quick Entry")
            .inner_size(HUD_WIDTH, HUD_DEFAULT_HEIGHT)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible(false)
            .resizable(false)
            .build()?
    };

    if let Err(err) = window_platform::configure_hud_window(&window) {
        eprintln!("warning: failed to configure Quick Entry HUD native polish: {err}");
    }
    let _ = window.hide();
    Ok(())
}

fn ensure_quick_entry_route(window: &WebviewWindow) {
    if let Ok(mut url) = window.url()
        && url.path() != HUD_ROUTE_PATH
    {
        url.set_path(HUD_ROUTE_PATH);
        let _ = window.navigate(url);
    }
}

fn run_on_main_thread_sync<T, F>(app: &AppHandle, task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
{
    let (tx, rx) = mpsc::sync_channel::<Result<T, String>>(1);
    let app_handle = app.clone();
    app.run_on_main_thread(move || {
        let result = task(&app_handle);
        let _ = tx.send(result);
    })
    .map_err(|err| format!("failed to dispatch HUD action to main thread: {err}"))?;

    rx.recv()
        .map_err(|err| format!("main-thread HUD dispatch channel closed: {err}"))?
}

fn show_quick_entry_direct(
    app: &AppHandle,
    prefill: Option<QuickEntryPrefill>,
) -> Result<(), String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().show_with_driver(&driver, prefill).map(|_| ())
    } else {
        let controller = HudController::new();
        controller.show_with_driver(&driver, prefill).map(|_| ())
    }
}

fn hide_quick_entry_direct(app: &AppHandle) -> Result<(), String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().hide_with_driver(&driver)
    } else {
        driver.hide_hud()?;
        let _ = window_platform::restore_previous_app();
        Ok(())
    }
}

/// Marshals [`show_quick_entry`] onto the UI/AppKit main thread (safe for background callers
/// such as the Tokio IPC server).
pub fn show_quick_entry_on_main_thread(
    app: &AppHandle,
    prefill: Option<QuickEntryPrefill>,
) -> Result<(), String> {
    run_on_main_thread_sync(app, move |main_app| {
        show_quick_entry_direct(main_app, prefill)
    })
}

/// Reveals ONLY the pre-warmed `quick-entry` HUD on the active monitor without pulling the main
/// window forward, emitting `opending://qe-reset` with optional prefill data.
///
/// Automatically dispatches onto the AppKit/UI main thread when invoked from a background thread.
pub fn show_quick_entry(app: &AppHandle, prefill: Option<QuickEntryPrefill>) -> Result<(), String> {
    if window_platform::needs_main_thread_dispatch() {
        return show_quick_entry_on_main_thread(app, prefill);
    }
    show_quick_entry_direct(app, prefill)
}

/// Hides the pre-warmed `quick-entry` HUD (never destroying its WebView) and restores focus to
/// the previously active external OS application.
///
/// Automatically dispatches onto the AppKit/UI main thread when invoked from a background thread.
pub fn hide_quick_entry(app: &AppHandle) -> Result<(), String> {
    if window_platform::needs_main_thread_dispatch() {
        return run_on_main_thread_sync(app, hide_quick_entry_direct);
    }
    hide_quick_entry_direct(app)
}

/// Handles a `quick-entry` blur event, dismissing ONLY when no floating sub-picker is open.
pub fn on_hud_blur(app: &AppHandle) -> Result<bool, String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().on_blur_with_driver(&driver)
    } else {
        Ok(false)
    }
}

/// Smoothly resizes the Quick Entry HUD height within `150.0..=560.0` without horizontal resize.
pub fn resize_quick_entry(app: &AppHandle, height_px: f64) -> Result<f64, String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().resize_with_driver(&driver, height_px)
    } else {
        let clamped = clamp_hud_height(height_px);
        driver.set_size(HUD_WIDTH, clamped)?;
        Ok(clamped)
    }
}

/// Sets the floating sub-picker open guard on the shared [`HudController`].
pub fn set_sub_picker_open(app: &AppHandle, open: bool) {
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().set_sub_picker_open(open);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[derive(Debug)]
    struct MockHudDriver {
        monitor: Option<PhysicalMonitorRect>,
        cursor: Option<ScreenPoint>,
        should_position: bool,
        previous_to_capture: Option<PreviousAppHandle>,
        show_count: AtomicUsize,
        hide_count: AtomicUsize,
        main_window_pulled: AtomicBool,
        webview_destroyed: AtomicBool,
        restore_count: AtomicUsize,
        last_position: Mutex<Option<PhysicalHudPosition>>,
        last_size: Mutex<Option<(f64, f64)>>,
        emitted_resets: Mutex<Vec<QuickEntryResetPayload>>,
        restored_handles: Mutex<Vec<PreviousAppHandle>>,
    }

    impl MockHudDriver {
        fn new(monitor: PhysicalMonitorRect, cursor: Option<ScreenPoint>) -> Self {
            Self {
                monitor: Some(monitor),
                cursor,
                should_position: true,
                previous_to_capture: Some(PreviousAppHandle::synthetic(77)),
                show_count: AtomicUsize::new(0),
                hide_count: AtomicUsize::new(0),
                main_window_pulled: AtomicBool::new(false),
                webview_destroyed: AtomicBool::new(false),
                restore_count: AtomicUsize::new(0),
                last_position: Mutex::new(None),
                last_size: Mutex::new(None),
                emitted_resets: Mutex::new(Vec::new()),
                restored_handles: Mutex::new(Vec::new()),
            }
        }
    }

    impl HudWindowDriver for MockHudDriver {
        fn active_physical_monitor_and_cursor(
            &self,
        ) -> (Option<PhysicalMonitorRect>, Option<ScreenPoint>) {
            (self.monitor, self.cursor)
        }

        fn should_position(&self) -> bool {
            self.should_position
        }

        fn set_physical_position(&self, position: PhysicalHudPosition) -> Result<(), String> {
            *self.last_position.lock().unwrap() = Some(position);
            Ok(())
        }

        fn set_size(&self, width: f64, height: f64) -> Result<(), String> {
            *self.last_size.lock().unwrap() = Some((width, height));
            Ok(())
        }

        fn show_and_focus_hud(&self) -> Result<(), String> {
            self.show_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn hide_hud(&self) -> Result<(), String> {
            self.hide_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn emit_reset(&self, payload: &QuickEntryResetPayload) -> Result<(), String> {
            self.emitted_resets.lock().unwrap().push(payload.clone());
            Ok(())
        }

        fn capture_previous_app(&self) -> Option<PreviousAppHandle> {
            self.previous_to_capture.clone()
        }

        fn restore_previous_app(&self, handle: Option<&PreviousAppHandle>) -> bool {
            self.restore_count.fetch_add(1, Ordering::SeqCst);
            if let Some(prev) = handle {
                self.restored_handles.lock().unwrap().push(prev.clone());
                true
            } else {
                false
            }
        }
    }

    #[test]
    fn compute_hud_position_centers_horizontally_and_in_upper_third() {
        let primary = MonitorRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
            scale_factor: 2.0,
        };
        let pos = compute_hud_position(
            primary,
            Some(ScreenPoint::new(720.0, 450.0)),
            HudSize::new(540.0, 320.0),
        );

        assert_eq!(pos.x, 450.0);
        // (900 - 320) / 3 = 193.333... snapped to 2x grid => 193.5
        assert_eq!(pos.y, 193.5);
        assert_eq!(pos.scale_factor, 2.0);
    }

    #[test]
    fn compute_hud_position_supports_multi_monitor_negative_coordinates() {
        let left_monitor = MonitorRect {
            x: -1920.0,
            y: -120.0,
            width: 1920.0,
            height: 1080.0,
            scale_factor: 1.0,
        };
        let primary = MonitorRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
            scale_factor: 2.0,
        };

        let cursor_on_left = ScreenPoint::new(-400.0, 300.0);
        let active = select_active_monitor(&[primary, left_monitor], Some(cursor_on_left)).unwrap();
        assert_eq!(active, left_monitor);

        let pos = compute_hud_position(active, Some(cursor_on_left), HudSize::new(540.0, 320.0));
        // -1920 + (1920 - 540) / 2 = -1230
        assert_eq!(pos.x, -1230.0);
        // -120 + (1080 - 320) / 3 = 133.333... snapped to 1x => 133.0
        assert_eq!(pos.y, 133.0);
        assert!(pos.x >= left_monitor.x && pos.x + 540.0 <= left_monitor.x + left_monitor.width);
        assert!(pos.y >= left_monitor.y && pos.y + 320.0 <= left_monitor.y + left_monitor.height);
    }

    #[test]
    fn compute_hud_position_clamps_hidpi_scale_and_small_displays() {
        let extreme_dpi = MonitorRect {
            x: 0.0,
            y: 0.0,
            width: 500.0,
            height: 400.0,
            scale_factor: 12.0,
        };
        let pos = compute_hud_position(extreme_dpi, None, HudSize::new(540.0, 560.0));
        assert_eq!(pos.scale_factor, MAX_SCALE_FACTOR);
        assert_eq!(pos.x, 0.0);
        assert_eq!(pos.y, 0.0);

        let invalid_dpi = MonitorRect {
            x: 100.0,
            y: 50.0,
            width: 1280.0,
            height: 720.0,
            scale_factor: f64::NAN,
        };
        let pos_nan = compute_hud_position(invalid_dpi, None, HudSize::default());
        assert_eq!(pos_nan.scale_factor, 1.0);
        assert_eq!(pos_nan.x, 470.0);
    }

    #[test]
    fn clamp_hud_height_enforces_bounds_and_handles_non_finite_values() {
        assert_eq!(clamp_hud_height(50.0), HUD_MIN_HEIGHT);
        assert_eq!(clamp_hud_height(150.0), HUD_MIN_HEIGHT);
        assert_eq!(clamp_hud_height(320.0), 320.0);
        assert_eq!(clamp_hud_height(560.0), HUD_MAX_HEIGHT);
        assert_eq!(clamp_hud_height(900.0), HUD_MAX_HEIGHT);
        assert_eq!(clamp_hud_height(-100.0), HUD_MIN_HEIGHT);
        assert_eq!(clamp_hud_height(f64::NEG_INFINITY), HUD_MIN_HEIGHT);
        assert_eq!(clamp_hud_height(f64::INFINITY), HUD_MAX_HEIGHT);
        let nan_clamped = clamp_hud_height(f64::NAN);
        assert!(nan_clamped.is_finite());
        assert!((HUD_MIN_HEIGHT..=HUD_MAX_HEIGHT).contains(&nan_clamped));
    }

    #[test]
    fn hud_controller_blur_guard_suppresses_dismiss_while_sub_picker_is_open() {
        let controller = HudController::new();
        let driver = MockHudDriver::new(
            PhysicalMonitorRect {
                phys_x: 0,
                phys_y: 0,
                phys_width: 2880,
                phys_height: 1800,
                scale_factor: 2.0,
            },
            Some(ScreenPoint::new(1000.0, 800.0)),
        );

        let _ = controller.show_with_driver(&driver, None).unwrap();
        assert!(controller.is_visible());

        controller.set_sub_picker_open(true);
        assert!(!controller.on_blur_with_driver(&driver).unwrap());
        assert!(controller.is_visible());
        assert_eq!(driver.hide_count.load(Ordering::SeqCst), 0);

        controller.set_sub_picker_open(false);
        assert!(controller.on_blur_with_driver(&driver).unwrap());
        assert!(!controller.is_visible());
        assert_eq!(driver.hide_count.load(Ordering::SeqCst), 1);
        assert_eq!(driver.restore_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn hud_controller_warm_show_hide_cycle_stays_under_50ms_and_never_pulls_main_window() {
        let controller = HudController::new();
        let driver = MockHudDriver::new(
            PhysicalMonitorRect {
                phys_x: 0,
                phys_y: 0,
                phys_width: 3840,
                phys_height: 2160,
                scale_factor: 2.0,
            },
            Some(ScreenPoint::new(1920.0, 1080.0)),
        );

        for cycle in 0..10 {
            let prefill = QuickEntryPrefill {
                title: Some(format!("Capture #{cycle}")),
                notes: None,
                url: None,
            };
            let latency_us = controller
                .show_with_driver(&driver, Some(prefill.clone()))
                .unwrap();

            assert!(
                latency_us < HUD_REVEAL_BUDGET_US,
                "warm reveal latency {latency_us}us exceeded {HUD_REVEAL_BUDGET_US}us budget"
            );
            assert_eq!(controller.last_reveal_latency_us(), latency_us);
            assert_eq!(controller.last_prefill(), Some(prefill));
            assert!(!driver.main_window_pulled.load(Ordering::SeqCst));
            assert!(!driver.webview_destroyed.load(Ordering::SeqCst));

            controller.hide_with_driver(&driver).unwrap();
            assert!(!controller.is_visible());
        }

        assert_eq!(driver.show_count.load(Ordering::SeqCst), 10);
        assert_eq!(driver.hide_count.load(Ordering::SeqCst), 10);
        assert_eq!(driver.emitted_resets.lock().unwrap().len(), 10);
        assert_eq!(
            driver.emitted_resets.lock().unwrap()[0].destination,
            HUD_DEFAULT_DESTINATION
        );
        assert_eq!(driver.restored_handles.lock().unwrap().len(), 10);
    }

    #[test]
    fn hud_controller_resize_clamps_without_changing_width() {
        let controller = HudController::new();
        let driver = MockHudDriver::new(
            PhysicalMonitorRect {
                phys_x: 0,
                phys_y: 0,
                phys_width: 2880,
                phys_height: 1800,
                scale_factor: 2.0,
            },
            None,
        );

        let h1 = controller.resize_with_driver(&driver, 50.0).unwrap();
        assert_eq!(h1, HUD_MIN_HEIGHT);
        assert_eq!(*driver.last_size.lock().unwrap(), Some((HUD_WIDTH, 150.0)));

        let h2 = controller.resize_with_driver(&driver, 900.0).unwrap();
        assert_eq!(h2, HUD_MAX_HEIGHT);
        assert_eq!(*driver.last_size.lock().unwrap(), Some((HUD_WIDTH, 560.0)));
    }

    #[test]
    fn hud_controller_hide_handles_synchronous_reentrant_blur_without_double_hide_or_restore() {
        struct ReentrantBlurDriver<'a> {
            controller: &'a HudController,
            hide_count: AtomicUsize,
            restore_count: AtomicUsize,
            blur_reentry_dismissed: AtomicBool,
        }

        impl HudWindowDriver for ReentrantBlurDriver<'_> {
            fn active_physical_monitor_and_cursor(
                &self,
            ) -> (Option<PhysicalMonitorRect>, Option<ScreenPoint>) {
                (
                    Some(PhysicalMonitorRect {
                        phys_x: 0,
                        phys_y: 0,
                        phys_width: 1920,
                        phys_height: 1080,
                        scale_factor: 1.0,
                    }),
                    None,
                )
            }

            fn should_position(&self) -> bool {
                true
            }

            fn set_physical_position(&self, _position: PhysicalHudPosition) -> Result<(), String> {
                Ok(())
            }

            fn set_size(&self, _width: f64, _height: f64) -> Result<(), String> {
                Ok(())
            }

            fn show_and_focus_hud(&self) -> Result<(), String> {
                Ok(())
            }

            fn hide_hud(&self) -> Result<(), String> {
                self.hide_count.fetch_add(1, Ordering::SeqCst);
                // Simulate OS synchronously dispatching WindowEvent::Focused(false) inside hide().
                let dismissed = self.controller.on_blur_with_driver(self)?;
                self.blur_reentry_dismissed
                    .store(dismissed, Ordering::SeqCst);
                Ok(())
            }

            fn emit_reset(&self, _payload: &QuickEntryResetPayload) -> Result<(), String> {
                Ok(())
            }

            fn capture_previous_app(&self) -> Option<PreviousAppHandle> {
                Some(PreviousAppHandle::synthetic(99))
            }

            fn restore_previous_app(&self, handle: Option<&PreviousAppHandle>) -> bool {
                self.restore_count.fetch_add(1, Ordering::SeqCst);
                handle == Some(&PreviousAppHandle::synthetic(99))
            }
        }

        let controller = HudController::new();
        let driver = ReentrantBlurDriver {
            controller: &controller,
            hide_count: AtomicUsize::new(0),
            restore_count: AtomicUsize::new(0),
            blur_reentry_dismissed: AtomicBool::new(false),
        };

        let _ = controller.show_with_driver(&driver, None).unwrap();
        assert!(controller.is_visible());

        controller.hide_with_driver(&driver).unwrap();
        assert!(!controller.is_visible());
        assert!(!driver.blur_reentry_dismissed.load(Ordering::SeqCst));
        assert_eq!(driver.hide_count.load(Ordering::SeqCst), 1);
        assert_eq!(driver.restore_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn compute_hud_physical_position_handles_mixed_dpi_multi_monitor_without_origin_scaling_drift()
    {
        // Primary 4K @ 2.0x (physical 0..3840) + secondary 1080p @ 1.0x to the right (3840..5760).
        let primary_2x = PhysicalMonitorRect {
            phys_x: 0,
            phys_y: 0,
            phys_width: 3840,
            phys_height: 2160,
            scale_factor: 2.0,
        };
        let right_1x = PhysicalMonitorRect {
            phys_x: 3840,
            phys_y: 0,
            phys_width: 1920,
            phys_height: 1080,
            scale_factor: 1.0,
        };

        let cursor_on_right = ScreenPoint::new(4600.0, 400.0);
        let selected =
            select_active_physical_monitor(&[primary_2x, right_1x], Some(cursor_on_right)).unwrap();
        assert_eq!(selected, right_1x);

        let pos_right =
            compute_hud_physical_position(selected, Some(cursor_on_right), HudSize::default());
        // Logical offset on 1920x1080 @ 1x: dx = (1920 - 540)/2 = 690, dy = round((1080 - 320)/3) = 253
        // Physical target: (3840 + 690, 0 + 253) = (4530, 253)
        assert_eq!(pos_right.x, 4530);
        assert_eq!(pos_right.y, 253);

        // Secondary 4K @ 2.0x to the LEFT with negative physical origin (-3840..0) beside 1x primary.
        let left_2x = PhysicalMonitorRect {
            phys_x: -3840,
            phys_y: 0,
            phys_width: 3840,
            phys_height: 2160,
            scale_factor: 2.0,
        };
        let cursor_on_left = ScreenPoint::new(-1000.0, 500.0);
        let pos_left =
            compute_hud_physical_position(left_2x, Some(cursor_on_left), HudSize::default());
        // Logical offset on 1920x1080 @ 2x: dx = 690.0 -> 1380px, dy = 253.5 -> 507px
        // Physical target: (-3840 + 1380, 507) = (-2460, 507)
        assert_eq!(pos_left.x, -2460);
        assert_eq!(pos_left.y, 507);

        // Fractional Windows 150% DPI display (2560x1440 @ 1.5x -> ~1706.67x960 logical) at (1920, 0).
        let fractional_150 = PhysicalMonitorRect {
            phys_x: 1920,
            phys_y: 0,
            phys_width: 2560,
            phys_height: 1440,
            scale_factor: 1.5,
        };
        let pos_frac = compute_hud_physical_position(fractional_150, None, HudSize::default());
        // HUD physical width at 1.5x is 810px; centered on 2560px => dx = (2560 - 810)/2 = 875px
        assert_eq!(pos_frac.x, 1920 + 875);
        // HUD physical height at 1.5x is 480px; upper third => (1440 - 480)/3 = 320px
        assert_eq!(pos_frac.y, 320);
    }

    #[test]
    fn hud_controller_checks_main_focus_before_hide_to_avoid_macos_promotion_race() {
        struct MainPromotionDriver {
            main_focused: AtomicBool,
            promote_main_on_hide: bool,
            restore_count: AtomicUsize,
            clear_count: AtomicUsize,
        }

        impl HudWindowDriver for MainPromotionDriver {
            fn active_physical_monitor_and_cursor(
                &self,
            ) -> (Option<PhysicalMonitorRect>, Option<ScreenPoint>) {
                (None, None)
            }
            fn should_position(&self) -> bool {
                false
            }
            fn set_physical_position(&self, _position: PhysicalHudPosition) -> Result<(), String> {
                Ok(())
            }
            fn set_size(&self, _width: f64, _height: f64) -> Result<(), String> {
                Ok(())
            }
            fn show_and_focus_hud(&self) -> Result<(), String> {
                Ok(())
            }
            fn hide_hud(&self) -> Result<(), String> {
                if self.promote_main_on_hide {
                    self.main_focused.store(true, Ordering::SeqCst);
                }
                Ok(())
            }
            fn emit_reset(&self, _payload: &QuickEntryResetPayload) -> Result<(), String> {
                Ok(())
            }
            fn capture_previous_app(&self) -> Option<PreviousAppHandle> {
                Some(PreviousAppHandle::synthetic(55))
            }
            fn is_main_focused(&self) -> bool {
                self.main_focused.load(Ordering::SeqCst)
            }
            fn clear_previous_app(&self) {
                self.clear_count.fetch_add(1, Ordering::SeqCst);
            }
            fn restore_previous_app(&self, handle: Option<&PreviousAppHandle>) -> bool {
                self.restore_count.fetch_add(1, Ordering::SeqCst);
                handle == Some(&PreviousAppHandle::synthetic(55))
            }
        }

        // Case 1: main is NOT focused before hide, but OS promotes main during hide_hud() ->
        // must still restore the previous external app.
        let controller = HudController::new();
        let driver = MainPromotionDriver {
            main_focused: AtomicBool::new(false),
            promote_main_on_hide: true,
            restore_count: AtomicUsize::new(0),
            clear_count: AtomicUsize::new(0),
        };
        let _ = controller.show_with_driver(&driver, None).unwrap();
        controller.hide_with_driver(&driver).unwrap();
        assert_eq!(driver.restore_count.load(Ordering::SeqCst), 1);
        assert_eq!(driver.clear_count.load(Ordering::SeqCst), 0);

        // Case 2: user explicitly focused main BEFORE hide -> must NOT yank focus away.
        let controller2 = HudController::new();
        let driver2 = MainPromotionDriver {
            main_focused: AtomicBool::new(true),
            promote_main_on_hide: false,
            restore_count: AtomicUsize::new(0),
            clear_count: AtomicUsize::new(0),
        };
        let _ = controller2.show_with_driver(&driver2, None).unwrap();
        controller2.hide_with_driver(&driver2).unwrap();
        assert_eq!(driver2.restore_count.load(Ordering::SeqCst), 0);
        assert_eq!(driver2.clear_count.load(Ordering::SeqCst), 1);
    }
}
