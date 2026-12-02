//! Resident system tray daemon, adaptive monochrome icon, dynamic status tooltip,
//! platform autostart management, and window close/blur lifecycle hooks for OpenDing Desktop.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Theme, Window, WindowEvent};

use crate::DesktopState;
use crate::hud::{self, HUD_WINDOW_LABEL};
use crate::ipc::QuickEntryPrefill;

/// Unique Tauri identifier for the resident OpenDing system tray icon.
pub const TRAY_ICON_ID: &str = "opending-tray";
/// Menu item identifier for opening the pre-warmed Quick Entry HUD.
pub const TRAY_MENU_QUICK_ENTRY: &str = "quick_entry";
/// Menu item identifier for opening/focusing the main window.
pub const TRAY_MENU_OPEN: &str = "open_opending";
/// Menu item identifier for triggering an immediate background sync.
pub const TRAY_MENU_SYNC_NOW: &str = "sync_now";
/// Menu item identifier for toggling Start at Login autostart registration.
pub const TRAY_MENU_START_AT_LOGIN: &str = "start_at_login";
/// Menu item identifier for cleanly quitting the resident daemon.
pub const TRAY_MENU_QUIT: &str = "quit";

/// Tauri event emitted when the user triggers `Sync Now` from the system tray menu.
pub const TRAY_SYNC_NOW_EVENT: &str = "opending://tray-sync-now";
/// Legacy prefill event constant retained for compatibility.
pub const QUICK_ENTRY_PREFILL_EVENT: &str = "quick-entry:prefill";

/// Reverse-DNS bundle/service label used for macOS LaunchAgent and autostart registration.
pub const AUTOSTART_LABEL: &str = "dev.opending.desktop";
/// Display name written into XDG `.desktop` and Windows startup entries.
pub const AUTOSTART_APP_NAME: &str = "OpenDing";
/// Windows `Run` registry key path for per-user login startup.
pub const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Configurable action executed when left-clicking the system tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayClickAction {
    /// Opens the pre-warmed borderless Quick Entry HUD without raising the main window.
    #[default]
    OpenQuickEntry,
    /// Restores and focuses the main OpenDing application window.
    OpenMainWindow,
}

/// Monochrome visual palette selected for the system tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconTheme {
    /// macOS template image (pure black pixels + alpha; macOS adapts dynamically to menu bar).
    MacOsTemplate,
    /// Dark glyph intended for light Windows/Linux panels.
    LightSurface,
    /// Light glyph intended for dark Windows/Linux panels.
    DarkSurface,
}

impl TrayIconTheme {
    /// Selects the appropriate monochrome tray icon palette for the active platform and UI theme.
    #[must_use]
    pub const fn for_platform(is_macos: bool, dark_surface: bool) -> Self {
        if is_macos {
            Self::MacOsTemplate
        } else if dark_surface {
            Self::DarkSurface
        } else {
            Self::LightSurface
        }
    }

    /// Returns the `[R, G, B]` foreground tint for opaque pixels in this tray theme.
    #[must_use]
    pub const fn foreground_rgb(self) -> [u8; 3] {
        match self {
            Self::MacOsTemplate => [0x00, 0x00, 0x00],
            Self::LightSurface => [0x1C, 0x1C, 0x1E],
            Self::DarkSurface => [0xF5, 0xF5, 0xF7],
        }
    }
}

/// Snapshot of counts and sync label displayed in the system tray tooltip.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrayStatusSnapshot {
    /// Current number of items waiting in Inbox.
    pub inbox_count: usize,
    /// Current number of items scheduled for Today.
    pub today_count: usize,
    /// Short human-readable sync indicator (e.g. `"Synced"`, `"Syncing..."`, `"Offline"`).
    pub sync_label: String,
}

/// Shared runtime state for the resident OpenDing system tray daemon.
#[derive(Debug)]
pub struct TrayState {
    left_click_action: Mutex<TrayClickAction>,
    status: Mutex<TrayStatusSnapshot>,
    start_at_login: AtomicBool,
}

impl Default for TrayState {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayState {
    /// Creates a new [`TrayState`] with default click action and initial autostart probe.
    #[must_use]
    pub fn new() -> Self {
        let initial_autostart = AutostartManager::for_current_platform()
            .map(|mgr| mgr.is_enabled())
            .unwrap_or(false);
        Self {
            left_click_action: Mutex::new(TrayClickAction::OpenQuickEntry),
            status: Mutex::new(TrayStatusSnapshot::default()),
            start_at_login: AtomicBool::new(initial_autostart),
        }
    }

    /// Returns the configured left-click action for the tray icon.
    #[must_use]
    pub fn left_click_action(&self) -> TrayClickAction {
        self.left_click_action
            .lock()
            .map(|guard| *guard)
            .unwrap_or_default()
    }

    /// Updates the configured left-click action for the tray icon.
    pub fn set_left_click_action(&self, action: TrayClickAction) {
        if let Ok(mut guard) = self.left_click_action.lock() {
            *guard = action;
        }
    }

    /// Records the latest Inbox/Today counts and sync label and returns the formatted tooltip.
    pub fn update_status(
        &self,
        inbox_count: usize,
        today_count: usize,
        sync_label: impl Into<String>,
    ) -> String {
        let label = sync_label.into();
        let tooltip = format_tray_tooltip(inbox_count, today_count, &label);
        if let Ok(mut guard) = self.status.lock() {
            guard.inbox_count = inbox_count;
            guard.today_count = today_count;
            guard.sync_label = label;
        }
        tooltip
    }

    /// Returns the current [`TrayStatusSnapshot`].
    #[must_use]
    pub fn status_snapshot(&self) -> TrayStatusSnapshot {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Returns the formatted tooltip string for the current status.
    #[must_use]
    pub fn current_tooltip(&self) -> String {
        let snap = self.status_snapshot();
        format_tray_tooltip(snap.inbox_count, snap.today_count, &snap.sync_label)
    }

    /// Returns whether `Start at Login` is currently enabled.
    #[must_use]
    pub fn start_at_login_enabled(&self) -> bool {
        self.start_at_login.load(Ordering::Acquire)
    }

    /// Records the cached `Start at Login` toggle state.
    pub fn set_start_at_login_cached(&self, enabled: bool) {
        self.start_at_login.store(enabled, Ordering::Release);
    }
}

/// Formats a subtle, compact system tray tooltip showing Inbox/Today counts and sync status.
#[must_use]
pub fn format_tray_tooltip(inbox_count: usize, today_count: usize, sync_label: &str) -> String {
    let mut parts = vec!["OpenDing".to_string()];
    if inbox_count > 0 {
        parts.push(format!("Inbox {inbox_count}"));
    }
    if today_count > 0 {
        parts.push(format!("Today {today_count}"));
    }
    let trimmed = sync_label.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    parts.join(" · ")
}

/// Generates a crisp 22x22 monochrome rounded-square + checkmark RGBA tray icon buffer.
#[must_use]
pub fn generate_monochrome_tray_rgba(theme: TrayIconTheme) -> (Vec<u8>, u32, u32) {
    const SIZE: u32 = 22;
    let [r, g, b] = theme.foreground_rgb();
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    let mut set_px = |x: u32, y: u32, alpha: u8| {
        if x < SIZE && y < SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = rgba[idx + 3].max(alpha);
        }
    };

    // Draw clean 2px rounded border frame (x, y in 3..=18).
    for y in 3..=18 {
        for x in 3..=18 {
            let is_corner = (x == 3 || x == 18) && (y == 3 || y == 18);
            if is_corner {
                continue;
            }
            let on_outer = x == 3 || x == 18 || y == 3 || y == 18;
            let on_inner = x == 4 || x == 17 || y == 4 || y == 17;
            if on_outer || on_inner {
                set_px(x, y, 255);
            }
        }
    }

    // Draw crisp checkmark inside the frame.
    let check_points: &[(u32, u32)] = &[
        (7, 11),
        (8, 12),
        (9, 13),
        (10, 14),
        (11, 13),
        (12, 12),
        (13, 11),
        (14, 10),
        (15, 9),
    ];
    for &(cx, cy) in check_points {
        set_px(cx, cy, 255);
        set_px(cx, cy.saturating_sub(1), 220);
    }

    (rgba, SIZE, SIZE)
}

/// Builds a Tauri [`Image`] for the monochrome adaptive tray icon.
#[must_use]
pub fn build_monochrome_tray_icon(theme: TrayIconTheme) -> Image<'static> {
    let (rgba, width, height) = generate_monochrome_tray_rgba(theme);
    Image::new_owned(rgba, width, height)
}

/// Platform target backend for [`AutostartManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartPlatform {
    /// macOS `~/Library/LaunchAgents/dev.opending.desktop.plist`.
    MacOsLaunchAgent,
    /// Linux XDG `$XDG_CONFIG_HOME/autostart/opending.desktop`.
    LinuxXdgDesktop,
    /// Windows per-user Run key (or file-backed stub in isolated test mode).
    WindowsRunEntry,
}

/// Manages OS-native `Start at Login` registration across macOS, Linux, and Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartManager {
    platform: AutostartPlatform,
    config_file: PathBuf,
    use_windows_registry: bool,
}

impl AutostartManager {
    /// Constructs an [`AutostartManager`] configured for the active host platform.
    #[must_use]
    pub fn for_current_platform() -> Option<Self> {
        let base_dirs = BaseDirs::new()?;

        #[cfg(target_os = "macos")]
        {
            Some(Self::macos_in_home(base_dirs.home_dir()))
        }
        #[cfg(target_os = "linux")]
        {
            Some(Self::linux_in_config_dir(base_dirs.config_dir()))
        }
        #[cfg(target_os = "windows")]
        {
            let mut mgr = Self::windows_in_config_dir(base_dirs.config_dir());
            mgr.use_windows_registry = true;
            Some(mgr)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Some(Self::linux_in_config_dir(base_dirs.config_dir()))
        }
    }

    /// Constructs a macOS LaunchAgent manager rooted under `home_dir`.
    #[must_use]
    pub fn macos_in_home(home_dir: &Path) -> Self {
        Self {
            platform: AutostartPlatform::MacOsLaunchAgent,
            config_file: macos_launch_agent_path(home_dir),
            use_windows_registry: false,
        }
    }

    /// Constructs a Linux XDG autostart manager rooted under `config_dir`.
    #[must_use]
    pub fn linux_in_config_dir(config_dir: &Path) -> Self {
        Self {
            platform: AutostartPlatform::LinuxXdgDesktop,
            config_file: linux_autostart_path(config_dir),
            use_windows_registry: false,
        }
    }

    /// Constructs a Windows autostart manager backed by a config file under `config_dir` (for tests/fallback).
    #[must_use]
    pub fn windows_in_config_dir(config_dir: &Path) -> Self {
        Self {
            platform: AutostartPlatform::WindowsRunEntry,
            config_file: windows_autostart_stub_path(config_dir),
            use_windows_registry: false,
        }
    }

    /// Returns the filesystem artifact path managed by this autostart manager.
    #[must_use]
    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    /// Returns the rendered OS autostart descriptor contents for `exe_path`.
    #[must_use]
    pub fn render_descriptor(&self, exe_path: &Path) -> String {
        match self.platform {
            AutostartPlatform::MacOsLaunchAgent => render_macos_launch_agent_plist(exe_path),
            AutostartPlatform::LinuxXdgDesktop => render_linux_desktop_entry(exe_path),
            AutostartPlatform::WindowsRunEntry => render_windows_run_value(exe_path),
        }
    }

    /// Returns `true` when Start at Login is currently registered.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        if self.use_windows_registry {
            #[cfg(target_os = "windows")]
            {
                return query_windows_run_registry();
            }
        }
        self.config_file.exists()
    }

    /// Enables or disables Start at Login for `exe_path`, returning the resulting state.
    pub fn set_enabled(&self, enabled: bool, exe_path: &Path) -> Result<bool, String> {
        if self.use_windows_registry {
            #[cfg(target_os = "windows")]
            {
                set_windows_run_registry(enabled, exe_path)?;
                return Ok(enabled);
            }
        }

        if enabled {
            if let Some(parent) = self.config_file.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("failed to create autostart directory: {err}"))?;
            }
            let content = self.render_descriptor(exe_path);
            fs::write(&self.config_file, content)
                .map_err(|err| format!("failed to write autostart config: {err}"))?;
            Ok(true)
        } else {
            if self.config_file.exists() {
                fs::remove_file(&self.config_file)
                    .map_err(|err| format!("failed to remove autostart config: {err}"))?;
            }
            Ok(false)
        }
    }

    /// Toggles Start at Login for `exe_path`, returning the new enabled state.
    pub fn toggle(&self, exe_path: &Path) -> Result<bool, String> {
        let next = !self.is_enabled();
        self.set_enabled(next, exe_path)
    }
}

/// Returns the standard macOS LaunchAgent plist path inside `home_dir`.
#[must_use]
pub fn macos_launch_agent_path(home_dir: &Path) -> PathBuf {
    home_dir
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{AUTOSTART_LABEL}.plist"))
}

/// Returns the standard Linux XDG autostart `.desktop` file path inside `config_dir`.
#[must_use]
pub fn linux_autostart_path(config_dir: &Path) -> PathBuf {
    config_dir.join("autostart").join("opending.desktop")
}

/// Returns the file-backed Windows autostart marker path inside `config_dir`.
#[must_use]
pub fn windows_autostart_stub_path(config_dir: &Path) -> PathBuf {
    config_dir.join("opending").join("autostart.run")
}

/// Renders a valid macOS LaunchAgent XML property list for launching OpenDing at login.
#[must_use]
pub fn render_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped_exe = escape_xml(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AUTOSTART_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped_exe}</string>
        <string>--minimized</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
    )
}

/// Renders a valid Linux XDG `.desktop` autostart entry for launching OpenDing at login.
#[must_use]
pub fn render_linux_desktop_entry(exe_path: &Path) -> String {
    let escaped_exe = exe_path
        .to_string_lossy()
        .replace('\\', r"\\")
        .replace('"', r#"\""#);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name={AUTOSTART_APP_NAME}\n\
         Comment=OpenDing Local-First Task Manager\n\
         Exec=\"{escaped_exe}\" --minimized\n\
         Terminal=false\n\
         Hidden=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Renders the Windows `Run` registry value command string for launching OpenDing at login.
#[must_use]
pub fn render_windows_run_value(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy().replace('"', "");
    format!("\"{raw}\" --minimized")
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn query_windows_run_registry() -> bool {
    std::process::Command::new("reg")
        .args(["query", WINDOWS_RUN_KEY, "/v", AUTOSTART_APP_NAME])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn set_windows_run_registry(enabled: bool, exe_path: &Path) -> Result<(), String> {
    let output = if enabled {
        let value = render_windows_run_value(exe_path);
        std::process::Command::new("reg")
            .args([
                "add",
                WINDOWS_RUN_KEY,
                "/v",
                AUTOSTART_APP_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .output()
            .map_err(|err| format!("failed to run reg.exe add: {err}"))?
    } else {
        std::process::Command::new("reg")
            .args(["delete", WINDOWS_RUN_KEY, "/v", AUTOSTART_APP_NAME, "/f"])
            .output()
            .map_err(|err| format!("failed to run reg.exe delete: {err}"))?
    };

    if output.status.success() || !enabled {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("reg.exe failed: {stderr}"))
    }
}

/// Builds and attaches the resident OpenDing system tray icon, adaptive icon, and right-click menu.
pub fn init_tray(app: &App) -> tauri::Result<()> {
    let start_at_login_checked = app
        .try_state::<DesktopState>()
        .map(|state| state.tray().start_at_login_enabled())
        .unwrap_or(false);

    let quick_entry_item =
        MenuItemBuilder::with_id(TRAY_MENU_QUICK_ENTRY, "Quick Entry").build(app)?;
    let open_item = MenuItemBuilder::with_id(TRAY_MENU_OPEN, "Open Main Window").build(app)?;
    let sep_top = PredefinedMenuItem::separator(app)?;
    let sync_now_item = MenuItemBuilder::with_id(TRAY_MENU_SYNC_NOW, "Sync Now").build(app)?;
    let start_at_login_item =
        CheckMenuItemBuilder::with_id(TRAY_MENU_START_AT_LOGIN, "Start at Login")
            .checked(start_at_login_checked)
            .build(app)?;
    let sep_bottom = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItemBuilder::with_id(TRAY_MENU_QUIT, "Quit").build(app)?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &quick_entry_item,
            &open_item,
            &sep_top,
            &sync_now_item,
            &start_at_login_item,
            &sep_bottom,
            &quit_item,
        ])
        .build()?;

    let dark_surface = app
        .get_webview_window("main")
        .and_then(|win| win.theme().ok())
        .map(|theme| matches!(theme, Theme::Dark))
        .unwrap_or(true);
    let icon_theme = TrayIconTheme::for_platform(cfg!(target_os = "macos"), dark_surface);
    let tray_icon = build_monochrome_tray_icon(icon_theme);

    let initial_tooltip = app
        .try_state::<DesktopState>()
        .map(|state| state.tray().current_tooltip())
        .unwrap_or_else(|| "OpenDing".to_string());

    let start_at_login_handle = start_at_login_item.clone();
    let builder = TrayIconBuilder::with_id(TRAY_ICON_ID)
        .icon(tray_icon)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip(&initial_tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            TRAY_MENU_QUICK_ENTRY => {
                let _ = hud::show_quick_entry(app, None);
            }
            TRAY_MENU_OPEN => show_main_window(app),
            TRAY_MENU_SYNC_NOW => {
                let _ = app.emit(TRAY_SYNC_NOW_EVENT, ());
            }
            TRAY_MENU_START_AT_LOGIN => match toggle_start_at_login(app) {
                Ok(next_enabled) => {
                    let _ = start_at_login_handle.set_checked(next_enabled);
                }
                Err(err) => {
                    eprintln!("warning: failed to toggle Start at Login: {err}");
                    let current = app
                        .try_state::<DesktopState>()
                        .map(|state| state.tray().start_at_login_enabled())
                        .unwrap_or(false);
                    let _ = start_at_login_handle.set_checked(current);
                }
            },
            TRAY_MENU_QUIT => {
                if let Some(state) = app.try_state::<DesktopState>() {
                    state.set_tray_residency(false);
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                handle_tray_left_click(tray.app_handle());
            }
        });

    builder.build(app)?;
    Ok(())
}

/// Dispatches the configured tray left-click action (`OpenQuickEntry` or `OpenMainWindow`).
pub fn handle_tray_left_click(app: &AppHandle) {
    let action = app
        .try_state::<DesktopState>()
        .map(|state| state.tray().left_click_action())
        .unwrap_or_default();

    match action {
        TrayClickAction::OpenQuickEntry => {
            let _ = hud::show_quick_entry(app, None);
        }
        TrayClickAction::OpenMainWindow => show_main_window(app),
    }
}

/// Updates the resident tray tooltip with subtle Inbox/Today counts and sync status.
pub fn update_tray_status(
    app: &AppHandle,
    inbox_count: usize,
    today_count: usize,
    sync_label: &str,
) -> Result<String, String> {
    let tooltip = if let Some(state) = app.try_state::<DesktopState>() {
        state
            .tray()
            .update_status(inbox_count, today_count, sync_label)
    } else {
        format_tray_tooltip(inbox_count, today_count, sync_label)
    };

    if let Some(tray) = app.tray_by_id(TRAY_ICON_ID) {
        tray.set_tooltip(Some(&tooltip))
            .map_err(|err| format!("failed to update tray tooltip: {err}"))?;
    }
    Ok(tooltip)
}

/// Updates the monochrome adaptive tray icon for light/dark OS taskbar changes on Windows/Linux.
pub fn update_tray_icon_theme(app: &AppHandle, dark_surface: bool) -> Result<(), String> {
    let theme = TrayIconTheme::for_platform(cfg!(target_os = "macos"), dark_surface);
    if let Some(tray) = app.tray_by_id(TRAY_ICON_ID) {
        tray.set_icon(Some(build_monochrome_tray_icon(theme)))
            .map_err(|err| format!("failed to update tray icon: {err}"))?;
    }
    Ok(())
}

/// Toggles OS-native Start at Login registration and synchronizes [`TrayState`].
pub fn toggle_start_at_login(app: &AppHandle) -> Result<bool, String> {
    let manager = AutostartManager::for_current_platform()
        .ok_or_else(|| "unable to resolve platform autostart directory".to_string())?;
    let exe_path = std::env::current_exe()
        .map_err(|err| format!("unable to resolve current executable path: {err}"))?;
    let enabled = manager.toggle(&exe_path)?;
    if let Some(state) = app.try_state::<DesktopState>() {
        state.tray().set_start_at_login_cached(enabled);
    }
    Ok(enabled)
}

/// Handles desktop window lifecycle events:
/// - `"main"` `CloseRequested`: hides to the system tray when resident mode is enabled, leaving
///   the tray daemon, local IPC socket, and background sync alive.
/// - `"quick-entry"` `CloseRequested`: always prevents destruction and hides via [`hud::hide_quick_entry`].
/// - `"quick-entry"` `Focused(false)`: delegates to [`hud::on_hud_blur`] (respects sub-picker guard).
pub fn handle_window_event(window: &Window, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => match window.label() {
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
            HUD_WINDOW_LABEL => {
                api.prevent_close();
                let _ = hud::hide_quick_entry(window.app_handle());
            }
            _ => {}
        },
        WindowEvent::Focused(false) if window.label() == HUD_WINDOW_LABEL => {
            let _ = hud::on_hud_blur(window.app_handle());
        }
        WindowEvent::ThemeChanged(theme) if window.label() == "main" => {
            let _ = update_tray_icon_theme(window.app_handle(), matches!(theme, Theme::Dark));
        }
        _ => {}
    }
}

/// Restores, shows, and focuses the `main` application window once startup permits it.
pub fn show_main_window(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window("main") else {
            return;
        };
        let crate::MainWindowOpen::Show { restore_maximized } =
            crate::request_main_window_open(&handle)
        else {
            return;
        };
        let _ = window.unminimize();
        // Apply maximization as part of the intentional reveal so Windows can show it maximized.
        if restore_maximized {
            let _ = window.maximize();
        }
        let _ = window.show();
        let _ = window.set_focus();
    });
}

/// Compatibility shim forwarding to [`hud::show_quick_entry`].
pub fn show_quick_entry(app: &AppHandle, prefill: Option<QuickEntryPrefill>) -> Result<(), String> {
    hud::show_quick_entry(app, prefill)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "opending-tray-test-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tray_tooltip_formatting_includes_subtle_counts_and_sync_status() {
        assert_eq!(format_tray_tooltip(0, 0, ""), "OpenDing");
        assert_eq!(format_tray_tooltip(0, 0, "Synced"), "OpenDing · Synced");
        assert_eq!(
            format_tray_tooltip(3, 0, "Synced"),
            "OpenDing · Inbox 3 · Synced"
        );
        assert_eq!(
            format_tray_tooltip(3, 5, "Syncing..."),
            "OpenDing · Inbox 3 · Today 5 · Syncing..."
        );
        assert_eq!(format_tray_tooltip(0, 2, "   "), "OpenDing · Today 2");
    }

    #[test]
    fn tray_state_tracks_click_action_and_status_updates() {
        let state = TrayState::new();
        assert_eq!(state.left_click_action(), TrayClickAction::OpenQuickEntry);

        state.set_left_click_action(TrayClickAction::OpenMainWindow);
        assert_eq!(state.left_click_action(), TrayClickAction::OpenMainWindow);

        let tooltip = state.update_status(4, 7, "Synced");
        assert_eq!(tooltip, "OpenDing · Inbox 4 · Today 7 · Synced");
        assert_eq!(state.current_tooltip(), tooltip);
        assert_eq!(
            state.status_snapshot(),
            TrayStatusSnapshot {
                inbox_count: 4,
                today_count: 7,
                sync_label: "Synced".to_string(),
            }
        );
    }

    #[test]
    fn monochrome_tray_icon_adapts_palette_by_platform_and_surface() {
        assert_eq!(
            TrayIconTheme::for_platform(true, true),
            TrayIconTheme::MacOsTemplate
        );
        assert_eq!(
            TrayIconTheme::for_platform(true, false),
            TrayIconTheme::MacOsTemplate
        );
        assert_eq!(
            TrayIconTheme::for_platform(false, true),
            TrayIconTheme::DarkSurface
        );
        assert_eq!(
            TrayIconTheme::for_platform(false, false),
            TrayIconTheme::LightSurface
        );

        let (rgba_template, w, h) = generate_monochrome_tray_rgba(TrayIconTheme::MacOsTemplate);
        assert_eq!((w, h), (22, 22));
        assert_eq!(rgba_template.len(), (w * h * 4) as usize);
        let template_pixels: Vec<[u8; 4]> = (0..rgba_template.len())
            .step_by(4)
            .map(|i| {
                [
                    rgba_template[i],
                    rgba_template[i + 1],
                    rgba_template[i + 2],
                    rgba_template[i + 3],
                ]
            })
            .collect();
        assert!(template_pixels.iter().any(|px| px[3] > 0));
        assert!(
            template_pixels
                .iter()
                .filter(|px| px[3] > 0)
                .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
        );

        let (rgba_dark, _, _) = generate_monochrome_tray_rgba(TrayIconTheme::DarkSurface);
        assert!(
            (0..rgba_dark.len())
                .step_by(4)
                .filter(|&i| rgba_dark[i + 3] > 0)
                .all(|i| rgba_dark[i] == 0xF5
                    && rgba_dark[i + 1] == 0xF5
                    && rgba_dark[i + 2] == 0xF7)
        );
    }

    #[test]
    fn autostart_renders_valid_macos_plist_linux_desktop_and_windows_run_entries() {
        let mac_exe = Path::new("/Applications/OpenDing & Notes.app/Contents/MacOS/opending");
        let plist = render_macos_launch_agent_plist(mac_exe);
        assert!(plist.contains("<key>Label</key>"));
        assert!(plist.contains(AUTOSTART_LABEL));
        assert!(plist.contains("OpenDing &amp; Notes.app"));
        assert!(plist.contains("<string>--minimized</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));

        let linux_exe = Path::new("/usr/bin/opending-desktop");
        let desktop = render_linux_desktop_entry(linux_exe);
        assert!(desktop.starts_with("[Desktop Entry]\n"));
        assert!(desktop.contains("Name=OpenDing\n"));
        assert!(desktop.contains("Exec=\"/usr/bin/opending-desktop\" --minimized\n"));
        assert!(desktop.contains("X-GNOME-Autostart-enabled=true\n"));

        let win_exe = Path::new(r"C:\Program Files\OpenDing\opending-desktop.exe");
        let win_val = render_windows_run_value(win_exe);
        assert_eq!(
            win_val,
            r#""C:\Program Files\OpenDing\opending-desktop.exe" --minimized"#
        );
    }

    #[test]
    fn autostart_manager_toggle_creates_and_removes_platform_files() {
        let tmp = unique_temp_dir("autostart");
        let fake_exe = Path::new("/opt/opending/opending-desktop");

        // macOS LaunchAgent cycle
        let mac_mgr = AutostartManager::macos_in_home(&tmp);
        assert!(!mac_mgr.is_enabled());
        assert!(mac_mgr.toggle(fake_exe).unwrap());
        assert!(mac_mgr.is_enabled());
        let plist_disk = fs::read_to_string(mac_mgr.config_file()).unwrap();
        assert!(plist_disk.contains(AUTOSTART_LABEL));
        assert!(!mac_mgr.toggle(fake_exe).unwrap());
        assert!(!mac_mgr.is_enabled());

        // Linux XDG desktop entry cycle
        let linux_mgr = AutostartManager::linux_in_config_dir(&tmp);
        assert!(!linux_mgr.is_enabled());
        assert!(linux_mgr.set_enabled(true, fake_exe).unwrap());
        assert!(linux_mgr.is_enabled());
        assert!(
            linux_mgr
                .config_file()
                .ends_with(Path::new("autostart").join("opending.desktop"))
        );
        let desktop_disk = fs::read_to_string(linux_mgr.config_file()).unwrap();
        assert!(desktop_disk.contains("[Desktop Entry]"));
        assert!(!linux_mgr.set_enabled(false, fake_exe).unwrap());
        assert!(!linux_mgr.is_enabled());

        // Windows stub cycle
        let win_mgr = AutostartManager::windows_in_config_dir(&tmp);
        assert!(win_mgr.toggle(fake_exe).unwrap());
        assert!(win_mgr.is_enabled());
        assert!(!win_mgr.toggle(fake_exe).unwrap());
        assert!(!win_mgr.is_enabled());

        let _ = fs::remove_dir_all(&tmp);
    }
}
