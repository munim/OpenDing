//! Pre-warmed `<50ms` borderless Quick Entry HUD controller, geometry math, and blur guard.
//!
//! The `quick-entry` WebView is pre-warmed on app boot pointing at `/quick-entry` and is never
//! destroyed on dismiss; show/hide cycles only reposition, show/hide, and emit `opending://qe-reset`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tauri::{
    App, AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Monitor, Position, Size,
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

/// Platform window operations required by [`HudController`].
///
/// Abstracted behind a trait so the full show/hide/blur/resize state machine and `<50 ms`
/// latency harness run deterministically in unit tests without spawning a GUI WebView.
pub trait HudWindowDriver {
    /// Returns the active monitor rect and optional cursor position in logical coordinates.
    fn active_monitor_and_cursor(&self) -> (Option<MonitorRect>, Option<ScreenPoint>);
    /// Returns `true` when explicit `(x, y)` positioning should be applied (false on Wayland).
    fn should_position(&self) -> bool;
    /// Moves ONLY the `quick-entry` window to `position`.
    fn set_position(&self, position: HudPosition) -> Result<(), String>;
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
            let (monitor, cursor) = driver.active_monitor_and_cursor();
            if let Some(monitor_rect) = monitor {
                let pos = compute_hud_position(
                    monitor_rect,
                    cursor,
                    HudSize::new(HUD_WIDTH, self.current_height()),
                );
                driver.set_position(pos)?;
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
    pub fn hide_with_driver(&self, driver: &dyn HudWindowDriver) -> Result<(), String> {
        driver.hide_hud()?;
        self.visible.store(false, Ordering::Release);
        self.sub_picker_open.store(false, Ordering::Release);

        let previous = self
            .previous_app
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let _ = driver.restore_previous_app(previous.as_ref());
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
    fn active_monitor_and_cursor(&self) -> (Option<MonitorRect>, Option<ScreenPoint>) {
        let window = self.app.get_webview_window(HUD_WINDOW_LABEL);
        let raw_cursor = self.app.cursor_position().ok();

        let monitors: Vec<Monitor> = window
            .as_ref()
            .and_then(|win| win.available_monitors().ok())
            .unwrap_or_default();

        // First match cursor directly in physical virtual-screen coordinates for mixed-DPI accuracy.
        if let Some(cursor) = raw_cursor {
            for monitor in &monitors {
                let pos = monitor.position();
                let size = monitor.size();
                let left = f64::from(pos.x);
                let top = f64::from(pos.y);
                let right = left + f64::from(size.width);
                let bottom = top + f64::from(size.height);
                if cursor.x >= left && cursor.x < right && cursor.y >= top && cursor.y < bottom {
                    let rect = MonitorRect::from_tauri_monitor(monitor);
                    let scale = sanitize_scale_factor(monitor.scale_factor());
                    return (
                        Some(rect),
                        Some(ScreenPoint::new(cursor.x / scale, cursor.y / scale)),
                    );
                }
            }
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
            .or_else(|| monitors.into_iter().next());

        let rect = fallback_monitor
            .as_ref()
            .map(MonitorRect::from_tauri_monitor);
        let logical_cursor = raw_cursor.map(|cursor| {
            let scale = rect.map_or(1.0, |m| m.scale_factor);
            ScreenPoint::new(cursor.x / scale, cursor.y / scale)
        });
        (rect, logical_cursor)
    }

    fn should_position(&self) -> bool {
        !window_platform::should_skip_explicit_positioning()
    }

    fn set_position(&self, position: HudPosition) -> Result<(), String> {
        let window = self.hud_window()?;
        window
            .set_position(Position::Logical(LogicalPosition::new(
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
        window
            .show()
            .map_err(|err| format!("failed to show quick-entry window: {err}"))?;
        window
            .set_focus()
            .map_err(|err| format!("failed to focus quick-entry window: {err}"))?;
        Ok(())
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

/// Reveals ONLY the pre-warmed `quick-entry` HUD on the active monitor without pulling the main
/// window forward, emitting `opending://qe-reset` with optional prefill data.
pub fn show_quick_entry(app: &AppHandle, prefill: Option<QuickEntryPrefill>) -> Result<(), String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().show_with_driver(&driver, prefill).map(|_| ())
    } else {
        let controller = HudController::new();
        controller.show_with_driver(&driver, prefill).map(|_| ())
    }
}

/// Hides the pre-warmed `quick-entry` HUD (never destroying its WebView) and restores focus to
/// the previously active external OS application.
pub fn hide_quick_entry(app: &AppHandle) -> Result<(), String> {
    let driver = TauriHudDriver { app };
    if let Some(state) = app.try_state::<DesktopState>() {
        state.hud().hide_with_driver(&driver)
    } else {
        driver.hide_hud()?;
        let _ = window_platform::restore_previous_app();
        Ok(())
    }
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
        monitor: Option<MonitorRect>,
        cursor: Option<ScreenPoint>,
        should_position: bool,
        previous_to_capture: Option<PreviousAppHandle>,
        show_count: AtomicUsize,
        hide_count: AtomicUsize,
        main_window_pulled: AtomicBool,
        webview_destroyed: AtomicBool,
        restore_count: AtomicUsize,
        last_position: Mutex<Option<HudPosition>>,
        last_size: Mutex<Option<(f64, f64)>>,
        emitted_resets: Mutex<Vec<QuickEntryResetPayload>>,
        restored_handles: Mutex<Vec<PreviousAppHandle>>,
    }

    impl MockHudDriver {
        fn new(monitor: MonitorRect, cursor: Option<ScreenPoint>) -> Self {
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
        fn active_monitor_and_cursor(&self) -> (Option<MonitorRect>, Option<ScreenPoint>) {
            (self.monitor, self.cursor)
        }

        fn should_position(&self) -> bool {
            self.should_position
        }

        fn set_position(&self, position: HudPosition) -> Result<(), String> {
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
            MonitorRect {
                x: 0.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
                scale_factor: 2.0,
            },
            Some(ScreenPoint::new(500.0, 400.0)),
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
            MonitorRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                scale_factor: 2.0,
            },
            Some(ScreenPoint::new(960.0, 540.0)),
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
            MonitorRect {
                x: 0.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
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
}
