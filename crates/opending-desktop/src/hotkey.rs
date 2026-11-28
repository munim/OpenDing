//! Cross-OS global hotkey engine (`macOS`, `Windows`, `Linux X11`, and `Linux Wayland Portal`).
//!
//! Persists user-configured shortcuts atomically with `0600` permissions alongside
//! `window-state.json`, validates conflicts against reserved OS/internal combos, registers
//! native global hotkeys via `tauri-plugin-global-shortcut` (or `org.freedesktop.portal.GlobalShortcuts`
//! on Linux Wayland), and NEVER crashes on registration failure or unavailable Wayland portals.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use thiserror::Error;

use crate::DesktopState;
use crate::hud;
use crate::window_platform::{self, DisplayServer};

/// Filename for persisted global hotkey bindings alongside `window-state.json`.
pub const HOTKEYS_FILENAME: &str = "hotkeys.json";

/// Default primary global shortcut for summoning Quick Entry HUD.
pub const DEFAULT_QUICK_ENTRY_SHORTCUT: &str = "Ctrl+Space";

/// Recommended CLI capture command for Wayland compositor fallback keybindings.
pub const WAYLAND_RECOMMENDED_COMMAND: &str = "opending capture";

/// XDG Desktop Portal shortcut ID for primary Quick Entry.
pub const PORTAL_QUICK_ENTRY_ID: &str = "opending-quick-entry";

/// XDG Desktop Portal shortcut ID for secondary Quick Entry with Context.
pub const PORTAL_QUICK_ENTRY_CONTEXT_ID: &str = "opending-quick-entry-context";

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns the platform-appropriate default secondary shortcut for `quick_entry_with_context`.
///
/// Uses `Ctrl+Option+Space` (canonical `Ctrl+Alt+Space`) on macOS and `Ctrl+Alt+Shift+Space`
/// on Windows/Linux to avoid colliding with OS language switchers.
#[must_use]
pub const fn default_quick_entry_with_context_shortcut() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Ctrl+Alt+Space"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl+Alt+Shift+Space"
    }
}

/// Configurable global hotkey action slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeySlot {
    /// Primary Quick Entry HUD trigger (default `Ctrl+Space`).
    QuickEntry,
    /// Optional secondary Quick Entry HUD with context trigger.
    QuickEntryWithContext,
}

impl HotkeySlot {
    /// Human-readable label for UI & portal descriptions.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::QuickEntry => "Quick Entry",
            Self::QuickEntryWithContext => "Quick Entry with Context",
        }
    }
}

/// Persisted global hotkey bindings stored in `hotkeys.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBindings {
    /// Primary Quick Entry shortcut (canonical string, e.g. `"Ctrl+Space"`).
    pub quick_entry: String,
    /// Optional secondary Quick Entry with Context shortcut (`None` disables it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_entry_with_context: Option<String>,
}

impl Default for HotkeyBindings {
    fn default() -> Self {
        Self {
            quick_entry: DEFAULT_QUICK_ENTRY_SHORTCUT.to_string(),
            quick_entry_with_context: Some(default_quick_entry_with_context_shortcut().to_string()),
        }
    }
}

/// Canonical modifier keys ordered deterministically as `Ctrl`, `Alt`, `Shift`, `Super`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierKey {
    /// Control key (`Ctrl` / `⌃`).
    Ctrl,
    /// Alt / Option key (`Alt` / `⌥`).
    Alt,
    /// Shift key (`Shift` / `⇧`).
    Shift,
    /// Super / Command / Windows key (`Super` / `⌘`).
    Super,
}

impl ModifierKey {
    /// Canonical string token accepted by `tauri-plugin-global-shortcut` and persisted in JSON.
    #[must_use]
    pub const fn canonical(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
            Self::Super => "Super",
        }
    }

    /// XDG Desktop Portal GlobalShortcuts trigger syntax segment.
    #[must_use]
    pub const fn portal_token(self) -> &'static str {
        match self {
            Self::Ctrl => "<Control>",
            Self::Alt => "<Alt>",
            Self::Shift => "<Shift>",
            Self::Super => "<Super>",
        }
    }
}

/// Parsed, normalized, and conflict-checked global keyboard shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedShortcut {
    /// Sorted unique modifier keys.
    pub modifiers: Vec<ModifierKey>,
    /// Canonical trigger key name (e.g. `"Space"`, `"K"`, `"F9"`).
    pub key: String,
    /// Canonical string representation (e.g. `"Ctrl+Space"`).
    pub canonical: String,
    /// XDG Desktop Portal accelerator string (e.g. `"<Control>space"`).
    pub portal_trigger: String,
}

/// Validation and conflict errors emitted when parsing or updating a shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HotkeyValidationError {
    /// Input shortcut string was empty.
    #[error("shortcut cannot be empty")]
    Empty,
    /// Missing a non-modifier trigger key.
    #[error("shortcut must include a trigger key (e.g. Ctrl+Space)")]
    MissingTriggerKey,
    /// Multiple non-modifier trigger keys were specified.
    #[error("shortcut may only contain a single trigger key, found '{first}' and '{second}'")]
    MultipleTriggerKeys {
        /// First trigger key encountered.
        first: String,
        /// Second trigger key encountered.
        second: String,
    },
    /// Shortcut has no primary modifier (`Ctrl`, `Alt`, or `Super`).
    #[error("global shortcut must include Ctrl, Alt/Option, or Cmd/Super")]
    MissingModifier,
    /// Unrecognized key token.
    #[error("unsupported shortcut key '{0}'")]
    UnknownKey(String),
    /// Conflicts with a reserved OS/system or internal OpenDing shortcut.
    #[error("shortcut '{shortcut}' conflicts with {reason}")]
    ReservedConflict {
        /// Canonical shortcut string.
        shortcut: String,
        /// Reason the shortcut is reserved.
        reason: String,
    },
    /// Duplicates the other configured global hotkey slot.
    #[error("shortcut '{shortcut}' is already assigned to {other_slot}")]
    DuplicateSlot {
        /// Canonical shortcut string.
        shortcut: String,
        /// Name of the conflicting slot.
        other_slot: String,
    },
}

/// Persistence errors when saving or loading `hotkeys.json`.
#[derive(Debug, Error)]
pub enum HotkeyPersistenceError {
    /// Underlying filesystem I/O failure.
    #[error("hotkey config I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("hotkey config JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Copyable Wayland compositor keybinding snippet for fallback setups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompositorSnippet {
    /// Target compositor or desktop environment name (`Hyprland`, `Sway`, `GNOME`, `KDE Plasma`).
    pub compositor: String,
    /// Concise instructions for where to paste or configure the snippet.
    pub instructions: String,
    /// Copyable command or configuration line(s).
    pub snippet: String,
}

/// Active global hotkey registration backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyBackendKind {
    /// Native macOS Carbon/Cocoa global hotkey backend.
    MacOs,
    /// Native Windows Win32 `RegisterHotKey` backend.
    Windows,
    /// Native Linux X11 `XGrabKey` backend (`x11rb`).
    LinuxX11,
    /// Linux Wayland `org.freedesktop.portal.GlobalShortcuts` D-Bus portal.
    WaylandPortal,
    /// Deterministic test/mock backend.
    Mock,
}

/// Structured live status of the desktop global hotkey subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HotkeyStatus {
    /// Native OS global shortcuts are active and registered.
    Active {
        /// Active OS backend.
        backend: HotkeyBackendKind,
        /// Registered primary shortcut.
        registered_quick_entry: String,
        /// Registered optional secondary shortcut.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        registered_context: Option<String>,
    },
    /// Linux Wayland `org.freedesktop.portal.GlobalShortcuts` session is active.
    WaylandPortalActive {
        /// Reported portal interface version, when available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        portal_version: Option<u32>,
        /// Registered primary shortcut trigger description.
        registered_quick_entry: String,
        /// Registered secondary shortcut trigger description, if enabled.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        registered_context: Option<String>,
        /// Recommended CLI command for compositor-native overrides.
        recommended_command: String,
        /// Copyable compositor snippets.
        compositor_snippets: Vec<CompositorSnippet>,
    },
    /// Linux Wayland session where the GlobalShortcuts portal is unavailable or denied.
    WaylandFallback {
        /// Non-fatal explanation of why portal registration was skipped or unavailable.
        reason: String,
        /// Recommended CLI command to bind in compositor config (`"opending capture"`).
        recommended_command: String,
        /// Copyable snippets for Hyprland, Sway, GNOME, and KDE Plasma.
        compositor_snippets: Vec<CompositorSnippet>,
    },
    /// OS rejected a shortcut because another application already grabbed it.
    Conflict {
        /// Conflicting action slot.
        slot: HotkeySlot,
        /// Canonical shortcut that conflicted.
        shortcut: String,
        /// Human-readable conflict explanation.
        reason: String,
    },
    /// OS failed to register a shortcut for another non-fatal reason.
    RegistrationFailed {
        /// Failing action slot.
        slot: HotkeySlot,
        /// Canonical shortcut that failed.
        shortcut: String,
        /// Human-readable failure explanation.
        reason: String,
    },
    /// Global hotkey subsystem has not been initialized or is unavailable on this host.
    Unavailable {
        /// Human-readable explanation.
        reason: String,
    },
}

/// Complete status snapshot returned to the frontend by `hotkey_get_status` and `hotkey_update_binding`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyStatusSnapshot {
    /// Currently persisted hotkey bindings.
    pub bindings: HotkeyBindings,
    /// Current runtime registration status.
    pub status: HotkeyStatus,
    /// Detected platform identifier (`macos`, `windows`, `linux-x11`, `linux-wayland`, `unknown`).
    pub platform: String,
    /// Whether the active session is detected as Linux Wayland.
    pub wayland_detected: bool,
    /// Copyable Wayland compositor snippets (populated on Wayland or for reference).
    pub compositor_snippets: Vec<CompositorSnippet>,
}

/// Returns the platform-appropriate path for `hotkeys.json` alongside `window-state.json`.
#[must_use]
pub fn default_hotkeys_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.config_dir().join(HOTKEYS_FILENAME);
    }
    std::env::temp_dir().join("opending").join(HOTKEYS_FILENAME)
}

/// Returns copyable Wayland compositor keybinding snippets invoking `opending capture`.
#[must_use]
pub fn default_wayland_compositor_snippets() -> Vec<CompositorSnippet> {
    vec![
        CompositorSnippet {
            compositor: "Hyprland".to_string(),
            instructions: "Add to ~/.config/hypr/hyprland.conf".to_string(),
            snippet: "bind = CTRL, SPACE, exec, opending capture".to_string(),
        },
        CompositorSnippet {
            compositor: "Sway".to_string(),
            instructions: "Add to ~/.config/sway/config".to_string(),
            snippet: "bindsym Control+space exec opending capture".to_string(),
        },
        CompositorSnippet {
            compositor: "GNOME".to_string(),
            instructions: "Settings -> Keyboard -> Custom Shortcuts -> Command".to_string(),
            snippet: WAYLAND_RECOMMENDED_COMMAND.to_string(),
        },
        CompositorSnippet {
            compositor: "KDE Plasma".to_string(),
            instructions: "System Settings -> Shortcuts -> Add New -> Command or Script"
                .to_string(),
            snippet: WAYLAND_RECOMMENDED_COMMAND.to_string(),
        },
    ]
}

/// Pure Wayland session detector checking `XDG_SESSION_TYPE=wayland` or non-empty `WAYLAND_DISPLAY`.
#[must_use]
pub fn is_wayland_session(xdg_session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    window_platform::detect_linux_display_server(xdg_session_type, wayland_display, None)
        == DisplayServer::Wayland
}

/// Detects whether the current Linux process environment is running under Wayland.
#[must_use]
pub fn detect_current_wayland_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        let xdg = std::env::var("XDG_SESSION_TYPE").ok();
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        is_wayland_session(xdg.as_deref(), wayland.as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Returns a short platform string for the current runtime environment.
#[must_use]
pub fn current_platform_id() -> String {
    match window_platform::capabilities().display_server {
        DisplayServer::MacOs => "macos".to_string(),
        DisplayServer::Windows => "windows".to_string(),
        DisplayServer::X11 => "linux-x11".to_string(),
        DisplayServer::Wayland => "linux-wayland".to_string(),
        DisplayServer::Unknown => "unknown".to_string(),
    }
}

/// Parses and normalizes a user shortcut string without checking OS/internal conflicts.
pub fn parse_and_normalize_shortcut(
    raw: &str,
) -> Result<NormalizedShortcut, HotkeyValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HotkeyValidationError::Empty);
    }

    let mut modifiers = BTreeSet::new();
    let mut trigger_key: Option<(String, String)> = None;

    for raw_part in trimmed.split('+') {
        let token = raw_part.trim();
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(modifier) = parse_modifier(&lower) {
            modifiers.insert(modifier);
            continue;
        }

        let (canonical_key, portal_key) = normalize_key_token(token)?;
        if let Some((ref existing, _)) = trigger_key {
            return Err(HotkeyValidationError::MultipleTriggerKeys {
                first: existing.clone(),
                second: canonical_key,
            });
        }
        trigger_key = Some((canonical_key, portal_key));
    }

    let Some((key, portal_key)) = trigger_key else {
        return Err(HotkeyValidationError::MissingTriggerKey);
    };

    // Global hotkeys must include at least one non-Shift modifier (Ctrl, Alt/Option, or Super/Cmd)
    // so normal typing or bare function keys cannot be hijacked globally.
    let has_primary_modifier = modifiers
        .iter()
        .any(|m| matches!(m, ModifierKey::Ctrl | ModifierKey::Alt | ModifierKey::Super));
    if !has_primary_modifier {
        return Err(HotkeyValidationError::MissingModifier);
    }

    let modifier_vec: Vec<ModifierKey> = modifiers.into_iter().collect();
    let mut canonical_parts: Vec<&str> = modifier_vec.iter().map(|m| m.canonical()).collect();
    canonical_parts.push(&key);
    let canonical = canonical_parts.join("+");

    let mut portal_trigger = String::new();
    for m in &modifier_vec {
        portal_trigger.push_str(m.portal_token());
    }
    portal_trigger.push_str(&portal_key);

    Ok(NormalizedShortcut {
        modifiers: modifier_vec,
        key,
        canonical,
        portal_trigger,
    })
}

/// Validates and normalizes a shortcut, checking reserved OS/system and internal OpenDing combos
/// as well as collisions against an optional sibling binding.
pub fn validate_shortcut(
    raw: &str,
    slot: HotkeySlot,
    other_binding: Option<&str>,
) -> Result<NormalizedShortcut, HotkeyValidationError> {
    let normalized = parse_and_normalize_shortcut(raw)?;

    if let Some(reason) = reserved_conflict_reason(&normalized.canonical) {
        return Err(HotkeyValidationError::ReservedConflict {
            shortcut: normalized.canonical,
            reason: reason.to_string(),
        });
    }

    if let Some(other_raw) = other_binding
        && let Ok(other_norm) = parse_and_normalize_shortcut(other_raw)
        && other_norm.canonical == normalized.canonical
    {
        let other_slot = match slot {
            HotkeySlot::QuickEntry => HotkeySlot::QuickEntryWithContext.label(),
            HotkeySlot::QuickEntryWithContext => HotkeySlot::QuickEntry.label(),
        };
        return Err(HotkeyValidationError::DuplicateSlot {
            shortcut: normalized.canonical,
            other_slot: other_slot.to_string(),
        });
    }

    Ok(normalized)
}

fn parse_modifier(lower: &str) -> Option<ModifierKey> {
    match lower {
        "ctrl" | "control" | "ctl" => Some(ModifierKey::Ctrl),
        "alt" | "option" | "opt" => Some(ModifierKey::Alt),
        "shift" => Some(ModifierKey::Shift),
        "super" | "cmd" | "command" | "meta" | "win" | "cmdorctrl" | "commandorcontrol" => {
            Some(ModifierKey::Super)
        }
        _ => None,
    }
}

fn normalize_key_token(token: &str) -> Result<(String, String), HotkeyValidationError> {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "space" | "spacebar" | " " => Ok(("Space".to_string(), "space".to_string())),
        "enter" | "return" => Ok(("Enter".to_string(), "Return".to_string())),
        "tab" => Ok(("Tab".to_string(), "Tab".to_string())),
        "escape" | "esc" => Ok(("Escape".to_string(), "Escape".to_string())),
        "backspace" => Ok(("Backspace".to_string(), "BackSpace".to_string())),
        "delete" | "del" => Ok(("Delete".to_string(), "Delete".to_string())),
        "insert" | "ins" => Ok(("Insert".to_string(), "Insert".to_string())),
        "home" => Ok(("Home".to_string(), "Home".to_string())),
        "end" => Ok(("End".to_string(), "End".to_string())),
        "pageup" | "pgup" => Ok(("PageUp".to_string(), "Page_Up".to_string())),
        "pagedown" | "pgdn" => Ok(("PageDown".to_string(), "Page_Down".to_string())),
        "up" | "arrowup" => Ok(("ArrowUp".to_string(), "Up".to_string())),
        "down" | "arrowdown" => Ok(("ArrowDown".to_string(), "Down".to_string())),
        "left" | "arrowleft" => Ok(("ArrowLeft".to_string(), "Left".to_string())),
        "right" | "arrowright" => Ok(("ArrowRight".to_string(), "Right".to_string())),
        "minus" | "-" => Ok(("Minus".to_string(), "minus".to_string())),
        "equal" | "=" => Ok(("Equal".to_string(), "equal".to_string())),
        "comma" | "," => Ok(("Comma".to_string(), "comma".to_string())),
        "period" | "." => Ok(("Period".to_string(), "period".to_string())),
        "slash" | "/" => Ok(("Slash".to_string(), "slash".to_string())),
        "backslash" | "\\" => Ok(("Backslash".to_string(), "backslash".to_string())),
        "semicolon" | ";" => Ok(("Semicolon".to_string(), "semicolon".to_string())),
        "quote" | "'" => Ok(("Quote".to_string(), "apostrophe".to_string())),
        "backquote" | "`" => Ok(("Backquote".to_string(), "grave".to_string())),
        "bracketleft" | "[" => Ok(("BracketLeft".to_string(), "bracketleft".to_string())),
        "bracketright" | "]" => Ok(("BracketRight".to_string(), "bracketright".to_string())),
        _ => {
            // Single ASCII letter A-Z
            if token.len() == 1 {
                let ch = token.chars().next().unwrap();
                if ch.is_ascii_alphabetic() {
                    let upper = ch.to_ascii_uppercase();
                    return Ok((upper.to_string(), ch.to_ascii_lowercase().to_string()));
                }
                if ch.is_ascii_digit() {
                    return Ok((ch.to_string(), ch.to_string()));
                }
            }
            // KeyA..KeyZ or Digit0..Digit9 from DOM `KeyboardEvent.code`
            if let Some(rest) = lower.strip_prefix("key")
                && rest.len() == 1
                && rest.chars().all(|c| c.is_ascii_alphabetic())
            {
                let ch = rest.chars().next().unwrap();
                return Ok((
                    ch.to_ascii_uppercase().to_string(),
                    ch.to_ascii_lowercase().to_string(),
                ));
            }
            if let Some(rest) = lower.strip_prefix("digit")
                && rest.len() == 1
                && rest.chars().all(|c| c.is_ascii_digit())
            {
                return Ok((rest.to_string(), rest.to_string()));
            }
            // Function keys F1..F24
            if let Some(rest) = lower.strip_prefix('f')
                && let Ok(num) = rest.parse::<u8>()
                && (1..=24).contains(&num)
            {
                let fkey = format!("F{num}");
                return Ok((fkey.clone(), fkey));
            }
            Err(HotkeyValidationError::UnknownKey(token.to_string()))
        }
    }
}

/// Checks whether a canonical shortcut string conflicts with reserved OS or internal OpenDing combos.
#[must_use]
pub fn reserved_conflict_reason(canonical: &str) -> Option<&'static str> {
    match canonical {
        // Reserved OS shortcuts
        "Super+Space" => Some("macOS Spotlight / OS launcher (Super+Space)"),
        "Super+Tab" => Some("OS application switcher (Super+Tab)"),
        "Alt+Tab" => Some("OS window switcher (Alt+Tab)"),
        "Super+Q" => Some("OS quit application shortcut (Cmd+Q)"),
        "Alt+F4" => Some("OS close window shortcut (Alt+F4)"),
        "Super+W" | "Ctrl+W" => Some("OS close window/tab shortcut"),
        "Super+C" | "Ctrl+C" => Some("OS copy / interrupt shortcut"),
        "Super+V" | "Ctrl+V" => Some("OS paste shortcut"),
        "Super+X" | "Ctrl+X" => Some("OS cut shortcut"),
        "Super+A" | "Ctrl+A" => Some("OS select all shortcut"),
        "Super+Z" | "Ctrl+Z" => Some("OS undo shortcut"),
        "Super+H" => Some("macOS hide application shortcut (Cmd+H)"),
        "Super+M" => Some("macOS minimize window shortcut (Cmd+M)"),
        "Super+L" => Some("OS lock screen shortcut (Super+L)"),
        "Ctrl+Alt+Delete" => Some("OS system security attention shortcut (Ctrl+Alt+Delete)"),
        "Ctrl+Super+Q" => Some("macOS lock screen shortcut (Ctrl+Cmd+Q)"),

        // Reserved internal OpenDing shortcuts
        "Ctrl+K" | "Super+K" => Some("OpenDing Quick Find (Ctrl/Cmd+K)"),
        "Ctrl+N" | "Super+N" => Some("OpenDing New Task (Ctrl/Cmd+N)"),
        "Ctrl+Comma" | "Super+Comma" => Some("OpenDing Preferences (Ctrl/Cmd+,)"),
        _ => None,
    }
}

/// Atomically persists [`HotkeyBindings`] to `path` via write-to-temp + `0600` chmod + `rename`.
pub fn save_hotkey_bindings(
    path: &Path,
    bindings: &HotkeyBindings,
) -> Result<(), HotkeyPersistenceError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let payload = serde_json::to_vec_pretty(bindings)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(HOTKEYS_FILENAME);
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);

    let write_result = (|| -> Result<(), HotkeyPersistenceError> {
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

/// Loads [`HotkeyBindings`] from `path`, returning an error on missing or corrupt files.
pub fn try_load_hotkey_bindings(path: &Path) -> Result<HotkeyBindings, HotkeyPersistenceError> {
    let raw = fs::read_to_string(path)?;
    let parsed: HotkeyBindings = serde_json::from_str(&raw)?;
    Ok(parsed)
}

/// Loads [`HotkeyBindings`] from `path`, falling back cleanly to defaults if missing/corrupt/invalid.
#[must_use]
pub fn load_hotkey_bindings(path: &Path) -> HotkeyBindings {
    let Ok(parsed) = try_load_hotkey_bindings(path) else {
        return HotkeyBindings::default();
    };
    let quick_entry = validate_shortcut(&parsed.quick_entry, HotkeySlot::QuickEntry, None)
        .map(|n| n.canonical)
        .unwrap_or_else(|_| DEFAULT_QUICK_ENTRY_SHORTCUT.to_string());
    let quick_entry_with_context = parsed.quick_entry_with_context.as_deref().and_then(|raw| {
        validate_shortcut(raw, HotkeySlot::QuickEntryWithContext, Some(&quick_entry))
            .ok()
            .map(|n| n.canonical)
    });
    HotkeyBindings {
        quick_entry,
        quick_entry_with_context,
    }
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
    {
        let _ = path;
    }
    Ok(())
}

/// Error returned by an OS global hotkey registration backend.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistrarError {
    /// Another application or the OS already holds this global shortcut.
    #[error("shortcut conflict: {0}")]
    Conflict(String),
    /// Non-conflict registration failure.
    #[error("registration failed: {0}")]
    Failed(String),
}

/// Abstract OS global hotkey registrar so [`HotkeyEngine`] is fully unit-testable without a GUI loop.
pub trait HotkeyRegistrar: Send + Sync {
    /// Returns the backend identifier reported in [`HotkeyStatus::Active`].
    fn backend_kind(&self) -> HotkeyBackendKind;
    /// Registers a canonical shortcut for `slot`.
    fn register(
        &self,
        slot: HotkeySlot,
        shortcut: &NormalizedShortcut,
    ) -> Result<(), RegistrarError>;
    /// Unregisters a previously registered shortcut.
    fn unregister(&self, shortcut: &NormalizedShortcut) -> Result<(), RegistrarError>;
}

/// Stateful cross-OS global hotkey manager owned by [`DesktopState`].
#[derive(Debug)]
pub struct HotkeyEngine {
    config_path: PathBuf,
    bindings: Mutex<HotkeyBindings>,
    status: Mutex<HotkeyStatus>,
    wayland_detected: bool,
    platform: String,
}

impl HotkeyEngine {
    /// Creates a new [`HotkeyEngine`] loading persisted bindings from `config_path`.
    #[must_use]
    pub fn new(config_path: PathBuf) -> Self {
        let wayland_detected = detect_current_wayland_session();
        let platform = current_platform_id();
        Self::with_environment(config_path, wayland_detected, platform)
    }

    /// Creates a [`HotkeyEngine`] with explicit environment metadata (deterministic for tests).
    #[must_use]
    pub fn with_environment(
        config_path: PathBuf,
        wayland_detected: bool,
        platform: impl Into<String>,
    ) -> Self {
        let bindings = load_hotkey_bindings(&config_path);
        let initial_status = if wayland_detected {
            HotkeyStatus::WaylandFallback {
                reason: "Wayland global shortcuts portal not initialized yet".to_string(),
                recommended_command: WAYLAND_RECOMMENDED_COMMAND.to_string(),
                compositor_snippets: default_wayland_compositor_snippets(),
            }
        } else {
            HotkeyStatus::Unavailable {
                reason: "global hotkey engine not yet started".to_string(),
            }
        };
        Self {
            config_path,
            bindings: Mutex::new(bindings),
            status: Mutex::new(initial_status),
            wayland_detected,
            platform: platform.into(),
        }
    }

    /// Creates a new [`HotkeyEngine`] using the default config path alongside `window-state.json`.
    #[must_use]
    pub fn new_default() -> Self {
        Self::new(default_hotkeys_path())
    }

    /// Returns the persisted config path (`hotkeys.json`).
    #[must_use]
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Returns whether this engine detected a Linux Wayland session.
    #[must_use]
    pub const fn is_wayland(&self) -> bool {
        self.wayland_detected
    }

    /// Returns the currently configured [`HotkeyBindings`].
    #[must_use]
    pub fn bindings(&self) -> HotkeyBindings {
        self.bindings
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Returns the current [`HotkeyStatus`].
    #[must_use]
    pub fn status(&self) -> HotkeyStatus {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| HotkeyStatus::Unavailable {
                reason: "hotkey status lock unavailable".to_string(),
            })
    }

    /// Updates the current [`HotkeyStatus`].
    pub fn set_status(&self, status: HotkeyStatus) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = status;
        }
    }

    /// Returns the full [`HotkeyStatusSnapshot`] for frontend display.
    #[must_use]
    pub fn snapshot(&self) -> HotkeyStatusSnapshot {
        let bindings = self.bindings();
        let status = self.status();
        let compositor_snippets = if self.wayland_detected
            || matches!(
                status,
                HotkeyStatus::WaylandFallback { .. } | HotkeyStatus::WaylandPortalActive { .. }
            ) {
            default_wayland_compositor_snippets()
        } else {
            Vec::new()
        };
        HotkeyStatusSnapshot {
            bindings,
            status,
            platform: self.platform.clone(),
            wayland_detected: self.wayland_detected,
            compositor_snippets,
        }
    }

    /// Registers all persisted shortcuts against `registrar` without ever panicking.
    pub fn register_current_with(&self, registrar: &dyn HotkeyRegistrar) -> HotkeyStatus {
        let bindings = self.bindings();
        let primary = match validate_shortcut(&bindings.quick_entry, HotkeySlot::QuickEntry, None) {
            Ok(norm) => norm,
            Err(err) => {
                let st = HotkeyStatus::Conflict {
                    slot: HotkeySlot::QuickEntry,
                    shortcut: bindings.quick_entry,
                    reason: err.to_string(),
                };
                self.set_status(st.clone());
                return st;
            }
        };

        if let Err(err) = registrar.register(HotkeySlot::QuickEntry, &primary) {
            let st = status_from_registrar_error(HotkeySlot::QuickEntry, primary.canonical, err);
            self.set_status(st.clone());
            return st;
        }

        let mut registered_context = None;
        if let Some(ref ctx_raw) = bindings.quick_entry_with_context {
            match validate_shortcut(
                ctx_raw,
                HotkeySlot::QuickEntryWithContext,
                Some(&primary.canonical),
            ) {
                Ok(ctx_norm) => {
                    match registrar.register(HotkeySlot::QuickEntryWithContext, &ctx_norm) {
                        Ok(()) => {
                            registered_context = Some(ctx_norm.canonical);
                        }
                        Err(err) => {
                            let st = status_from_registrar_error(
                                HotkeySlot::QuickEntryWithContext,
                                ctx_norm.canonical,
                                err,
                            );
                            self.set_status(st.clone());
                            return st;
                        }
                    }
                }
                Err(err) => {
                    let st = HotkeyStatus::Conflict {
                        slot: HotkeySlot::QuickEntryWithContext,
                        shortcut: ctx_raw.clone(),
                        reason: err.to_string(),
                    };
                    self.set_status(st.clone());
                    return st;
                }
            }
        }

        let st = HotkeyStatus::Active {
            backend: registrar.backend_kind(),
            registered_quick_entry: primary.canonical,
            registered_context,
        };
        self.set_status(st.clone());
        st
    }

    /// Validates, live-rebinds, and atomically persists an updated shortcut for `slot`.
    ///
    /// If OS registration fails, rolls back to the previous binding and surfaces a structured
    /// conflict/registration error without ever crashing.
    pub fn update_binding_with(
        &self,
        slot: HotkeySlot,
        new_shortcut: Option<&str>,
        registrar: Option<&dyn HotkeyRegistrar>,
    ) -> Result<HotkeyStatusSnapshot, String> {
        let current = self.bindings();
        let trimmed = new_shortcut.map(str::trim).filter(|s| !s.is_empty());

        let (validated_new, other_existing) = match slot {
            HotkeySlot::QuickEntry => {
                let raw = trimmed.ok_or_else(|| {
                    "primary Quick Entry shortcut cannot be cleared; choose a valid key combination"
                        .to_string()
                })?;
                let norm = validate_shortcut(
                    raw,
                    HotkeySlot::QuickEntry,
                    current.quick_entry_with_context.as_deref(),
                )
                .map_err(|err| err.to_string())?;
                (Some(norm), current.quick_entry.clone())
            }
            HotkeySlot::QuickEntryWithContext => {
                let norm = match trimmed {
                    Some(raw) => Some(
                        validate_shortcut(
                            raw,
                            HotkeySlot::QuickEntryWithContext,
                            Some(&current.quick_entry),
                        )
                        .map_err(|err| err.to_string())?,
                    ),
                    None => None,
                };
                (
                    norm,
                    current.quick_entry_with_context.clone().unwrap_or_default(),
                )
            }
        };

        let old_norm = if other_existing.is_empty() {
            None
        } else {
            parse_and_normalize_shortcut(&other_existing).ok()
        };

        let mut registrar_mutated = false;
        if let Some(reg) = registrar {
            let unchanged = match (&old_norm, &validated_new) {
                (Some(a), Some(b)) => a.canonical == b.canonical,
                (None, None) => true,
                _ => false,
            };

            if !unchanged {
                if let Some(ref old) = old_norm {
                    let _ = reg.unregister(old);
                }

                if let Some(ref next) = validated_new
                    && let Err(err) = reg.register(slot, next)
                {
                    // Best-effort rollback to previous working shortcut.
                    if let Some(ref old) = old_norm {
                        let _ = reg.register(slot, old);
                    }
                    let failure_msg = err.to_string();
                    self.set_status(status_from_registrar_error(
                        slot,
                        next.canonical.clone(),
                        err,
                    ));
                    return Err(failure_msg);
                }
                registrar_mutated = true;
            }
        }

        let mut updated = current;
        match slot {
            HotkeySlot::QuickEntry => {
                if let Some(ref next) = validated_new {
                    updated.quick_entry = next.canonical.clone();
                }
            }
            HotkeySlot::QuickEntryWithContext => {
                updated.quick_entry_with_context =
                    validated_new.as_ref().map(|n| n.canonical.clone());
            }
        }

        if let Err(err) = save_hotkey_bindings(&self.config_path, &updated) {
            // Roll back OS registrar mutation if persistence failed so runtime state matches disk.
            if registrar_mutated && let Some(reg) = registrar {
                if let Some(ref next) = validated_new {
                    let _ = reg.unregister(next);
                }
                if let Some(ref old) = old_norm {
                    let _ = reg.register(slot, old);
                }
            }
            return Err(format!("failed to persist hotkey config: {err}"));
        }

        if let Ok(mut guard) = self.bindings.lock() {
            *guard = updated.clone();
        }

        if let Some(reg) = registrar {
            let prev_status = self.status();
            let sibling_error = match prev_status {
                HotkeyStatus::Conflict { slot: err_slot, .. }
                | HotkeyStatus::RegistrationFailed { slot: err_slot, .. }
                    if err_slot != slot =>
                {
                    Some(prev_status)
                }
                _ => None,
            };
            if let Some(err_status) = sibling_error {
                self.set_status(err_status);
            } else {
                self.set_status(HotkeyStatus::Active {
                    backend: reg.backend_kind(),
                    registered_quick_entry: updated.quick_entry.clone(),
                    registered_context: updated.quick_entry_with_context.clone(),
                });
            }
        } else if self.wayland_detected {
            // Preserve Wayland portal/fallback status while reflecting persisted preference.
            let current_status = self.status();
            if let HotkeyStatus::WaylandPortalActive {
                portal_version,
                recommended_command,
                compositor_snippets,
                ..
            } = current_status
            {
                self.set_status(HotkeyStatus::WaylandPortalActive {
                    portal_version,
                    registered_quick_entry: updated.quick_entry.clone(),
                    registered_context: updated.quick_entry_with_context.clone(),
                    recommended_command,
                    compositor_snippets,
                });
            }
        }

        Ok(self.snapshot())
    }

    /// Marks the engine as cleanly degraded to Wayland CLI fallback mode.
    pub fn set_wayland_fallback(&self, reason: impl Into<String>) -> HotkeyStatus {
        let status = HotkeyStatus::WaylandFallback {
            reason: reason.into(),
            recommended_command: WAYLAND_RECOMMENDED_COMMAND.to_string(),
            compositor_snippets: default_wayland_compositor_snippets(),
        };
        self.set_status(status.clone());
        status
    }
}

fn status_from_registrar_error(
    slot: HotkeySlot,
    shortcut: String,
    err: RegistrarError,
) -> HotkeyStatus {
    match err {
        RegistrarError::Conflict(reason) => HotkeyStatus::Conflict {
            slot,
            shortcut,
            reason,
        },
        RegistrarError::Failed(reason) => HotkeyStatus::RegistrationFailed {
            slot,
            shortcut,
            reason,
        },
    }
}

/// Real Tauri `tauri-plugin-global-shortcut` registrar for macOS, Windows, and Linux X11.
pub struct TauriGlobalShortcutRegistrar {
    app: AppHandle,
}

impl std::fmt::Debug for TauriGlobalShortcutRegistrar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TauriGlobalShortcutRegistrar")
            .finish_non_exhaustive()
    }
}

impl TauriGlobalShortcutRegistrar {
    /// Wraps a Tauri [`AppHandle`] for native global shortcut registration.
    #[must_use]
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl HotkeyRegistrar for TauriGlobalShortcutRegistrar {
    fn backend_kind(&self) -> HotkeyBackendKind {
        #[cfg(target_os = "macos")]
        {
            HotkeyBackendKind::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            HotkeyBackendKind::Windows
        }
        #[cfg(target_os = "linux")]
        {
            HotkeyBackendKind::LinuxX11
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            HotkeyBackendKind::Mock
        }
    }

    fn register(
        &self,
        slot: HotkeySlot,
        shortcut: &NormalizedShortcut,
    ) -> Result<(), RegistrarError> {
        let parsed: Shortcut = shortcut
            .canonical
            .parse()
            .map_err(|err| RegistrarError::Failed(format!("invalid shortcut syntax: {err}")))?;
        let gs = self.app.global_shortcut();
        if gs.is_registered(parsed) {
            let _ = gs.unregister(parsed);
        }

        gs.on_shortcut(parsed, move |app, _sc, event| {
            if event.state == ShortcutState::Pressed {
                dispatch_hotkey_slot(app, slot);
            }
        })
        .map_err(|err| classify_plugin_error(&err.to_string()))
    }

    fn unregister(&self, shortcut: &NormalizedShortcut) -> Result<(), RegistrarError> {
        let parsed: Shortcut = shortcut
            .canonical
            .parse()
            .map_err(|err| RegistrarError::Failed(format!("invalid shortcut syntax: {err}")))?;
        let gs = self.app.global_shortcut();
        if gs.is_registered(parsed) {
            gs.unregister(parsed)
                .map_err(|err| RegistrarError::Failed(err.to_string()))?;
        }
        Ok(())
    }
}

fn classify_plugin_error(message: &str) -> RegistrarError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("already registered")
        || lower.contains("conflict")
        || lower.contains("in use")
        || lower.contains("busy")
    {
        RegistrarError::Conflict(message.to_string())
    } else {
        RegistrarError::Failed(message.to_string())
    }
}

fn dispatch_hotkey_slot(app: &AppHandle, slot: HotkeySlot) {
    match slot {
        HotkeySlot::QuickEntry | HotkeySlot::QuickEntryWithContext => {
            if let Err(err) = hud::show_quick_entry(app, None) {
                eprintln!(
                    "warning: failed to reveal Quick Entry HUD for {}: {err}",
                    slot.label()
                );
            }
        }
    }
}

/// Initializes global hotkeys during Tauri `setup`:
/// - On macOS, Windows, and Linux X11: registers via `tauri-plugin-global-shortcut`.
/// - On Linux Wayland: asynchronously probes `org.freedesktop.portal.GlobalShortcuts` via `ashpd`
///   and falls back cleanly to [`HotkeyStatus::WaylandFallback`] if unavailable.
pub fn init_hotkeys(app: &AppHandle, engine: Arc<HotkeyEngine>) {
    if engine.is_wayland() {
        #[cfg(target_os = "linux")]
        {
            spawn_wayland_portal_task(app.clone(), engine);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = app;
            engine.set_wayland_fallback("Wayland portal is only available on Linux");
        }
        return;
    }

    let registrar = TauriGlobalShortcutRegistrar::new(app.clone());
    let status = engine.register_current_with(&registrar);
    if !matches!(status, HotkeyStatus::Active { .. }) {
        eprintln!("warning: global hotkey registration degraded cleanly: {status:?}");
    }
}

#[cfg(target_os = "linux")]
fn spawn_wayland_portal_task(app: AppHandle, engine: Arc<HotkeyEngine>) {
    tauri::async_runtime::spawn(async move {
        if let Err(reason) = run_wayland_portal_session(app, Arc::clone(&engine)).await {
            engine.set_wayland_fallback(reason);
        }
    });
}

#[cfg(target_os = "linux")]
async fn run_wayland_portal_session(
    app: AppHandle,
    engine: Arc<HotkeyEngine>,
) -> Result<(), String> {
    use ashpd::desktop::CreateSessionOptions;
    use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;

    let proxy = GlobalShortcuts::new()
        .await
        .map_err(|err| format!("org.freedesktop.portal.GlobalShortcuts unavailable: {err}"))?;
    let portal_version = Some(proxy.version());

    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|err| format!("Wayland GlobalShortcuts CreateSession failed: {err}"))?;

    let bindings = engine.bindings();
    let primary_trigger = parse_and_normalize_shortcut(&bindings.quick_entry)
        .map(|n| n.portal_trigger)
        .unwrap_or_else(|_| "<Control>space".to_string());

    let mut requested = vec![
        NewShortcut::new(PORTAL_QUICK_ENTRY_ID, "Open OpenDing Quick Entry")
            .preferred_trigger(primary_trigger.as_str()),
    ];

    let context_trigger = bindings
        .quick_entry_with_context
        .as_deref()
        .and_then(|raw| parse_and_normalize_shortcut(raw).ok())
        .map(|n| n.portal_trigger);
    if let Some(ref trigger) = context_trigger {
        requested.push(
            NewShortcut::new(
                PORTAL_QUICK_ENTRY_CONTEXT_ID,
                "Open OpenDing Quick Entry with Context",
            )
            .preferred_trigger(trigger.as_str()),
        );
    }

    let bound_response = proxy
        .bind_shortcuts(&session, &requested, None, BindShortcutsOptions::default())
        .await
        .map_err(|err| format!("Wayland GlobalShortcuts BindShortcuts request failed: {err}"))?
        .response()
        .map_err(|err| format!("Wayland GlobalShortcuts BindShortcuts rejected: {err}"))?;

    let mut reg_primary = bindings.quick_entry.clone();
    let mut reg_context = bindings.quick_entry_with_context.clone();
    for bound in bound_response.shortcuts() {
        let trigger = bound.trigger_description().trim();
        if trigger.is_empty() {
            continue;
        }
        if bound.id() == PORTAL_QUICK_ENTRY_ID {
            reg_primary = trigger.to_string();
        } else if bound.id() == PORTAL_QUICK_ENTRY_CONTEXT_ID {
            reg_context = Some(trigger.to_string());
        }
    }

    engine.set_status(HotkeyStatus::WaylandPortalActive {
        portal_version,
        registered_quick_entry: reg_primary,
        registered_context: reg_context,
        recommended_command: WAYLAND_RECOMMENDED_COMMAND.to_string(),
        compositor_snippets: default_wayland_compositor_snippets(),
    });

    let stream = proxy
        .receive_activated()
        .await
        .map_err(|err| format!("Wayland GlobalShortcuts Activated stream error: {err}"))?;
    let mut stream = Box::pin(stream);

    // Keep `session` alive for the lifetime of the stream.
    let _keep_session_alive = session;
    while let Some(activated) = stream.next().await {
        match activated.shortcut_id() {
            PORTAL_QUICK_ENTRY_ID => dispatch_hotkey_slot(&app, HotkeySlot::QuickEntry),
            PORTAL_QUICK_ENTRY_CONTEXT_ID => {
                dispatch_hotkey_slot(&app, HotkeySlot::QuickEntryWithContext)
            }
            _ => {}
        }
    }

    Err("Wayland GlobalShortcuts portal session closed".to_string())
}

// ============================================================================
// Tauri v2 IPC Commands
// ============================================================================

/// Tauri command returning the current global hotkey bindings, registration status,
/// and Wayland compositor snippets.
#[tauri::command]
pub fn hotkey_get_status(state: State<'_, DesktopState>) -> HotkeyStatusSnapshot {
    state.hotkeys().snapshot()
}

/// Tauri command validating, live-rebinding, and persisting a global hotkey binding.
#[tauri::command]
pub fn hotkey_update_binding(
    app: AppHandle,
    state: State<'_, DesktopState>,
    slot: HotkeySlot,
    shortcut: Option<String>,
) -> Result<HotkeyStatusSnapshot, String> {
    let engine = state.hotkeys();
    if engine.is_wayland() {
        engine.update_binding_with(slot, shortcut.as_deref(), None)
    } else {
        let registrar = TauriGlobalShortcutRegistrar::new(app);
        engine.update_binding_with(slot, shortcut.as_deref(), Some(&registrar))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[derive(Debug, Default)]
    struct MockRegistrar {
        registered: Mutex<HashSet<String>>,
        conflict_on: Mutex<HashSet<String>>,
        fail_on: Mutex<HashSet<String>>,
    }

    impl MockRegistrar {
        fn with_conflict(shortcut: &str) -> Self {
            let s = Self::default();
            s.conflict_on.lock().unwrap().insert(shortcut.to_string());
            s
        }

        fn registered_list(&self) -> HashSet<String> {
            self.registered.lock().unwrap().clone()
        }
    }

    impl HotkeyRegistrar for MockRegistrar {
        fn backend_kind(&self) -> HotkeyBackendKind {
            HotkeyBackendKind::Mock
        }

        fn register(
            &self,
            _slot: HotkeySlot,
            shortcut: &NormalizedShortcut,
        ) -> Result<(), RegistrarError> {
            if self
                .conflict_on
                .lock()
                .unwrap()
                .contains(&shortcut.canonical)
            {
                return Err(RegistrarError::Conflict(format!(
                    "{} is already claimed by another application",
                    shortcut.canonical
                )));
            }
            if self.fail_on.lock().unwrap().contains(&shortcut.canonical) {
                return Err(RegistrarError::Failed("os backend error".to_string()));
            }
            self.registered
                .lock()
                .unwrap()
                .insert(shortcut.canonical.clone());
            Ok(())
        }

        fn unregister(&self, shortcut: &NormalizedShortcut) -> Result<(), RegistrarError> {
            self.registered.lock().unwrap().remove(&shortcut.canonical);
            Ok(())
        }
    }

    fn temp_config_path(label: &str) -> PathBuf {
        let id = uuid::Uuid::now_v7().simple().to_string();
        std::env::temp_dir()
            .join(format!("opending-hotkey-test-{label}-{id}"))
            .join(HOTKEYS_FILENAME)
    }

    #[test]
    fn parse_and_normalize_handles_aliases_order_and_portal_syntax() {
        let norm = parse_and_normalize_shortcut("option + control + space").unwrap();
        assert_eq!(norm.canonical, "Ctrl+Alt+Space");
        assert_eq!(norm.portal_trigger, "<Control><Alt>space");

        let shift_norm = parse_and_normalize_shortcut("Shift+Alt+Ctrl+Space").unwrap();
        assert_eq!(shift_norm.canonical, "Ctrl+Alt+Shift+Space");
        assert_eq!(shift_norm.portal_trigger, "<Control><Alt><Shift>space");

        let dom_code = parse_and_normalize_shortcut("Cmd+Shift+KeyJ").unwrap();
        assert_eq!(dom_code.canonical, "Shift+Super+J");
        assert_eq!(dom_code.portal_trigger, "<Shift><Super>j");

        let fkey = parse_and_normalize_shortcut("ctrl+f12").unwrap();
        assert_eq!(fkey.canonical, "Ctrl+F12");
        assert_eq!(fkey.portal_trigger, "<Control>F12");
    }

    #[test]
    fn validation_rejects_bare_keys_reserved_os_combos_and_duplicates() {
        assert!(matches!(
            validate_shortcut("", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::Empty)
        ));
        assert!(matches!(
            validate_shortcut("Space", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::MissingModifier)
        ));
        assert!(matches!(
            validate_shortcut("Shift+A", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::MissingModifier)
        ));
        assert!(matches!(
            validate_shortcut("Cmd+Space", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::ReservedConflict { .. })
        ));
        assert!(matches!(
            validate_shortcut("Alt+Tab", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::ReservedConflict { .. })
        ));
        assert!(matches!(
            validate_shortcut("Ctrl+C", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::ReservedConflict { .. })
        ));
        assert!(matches!(
            validate_shortcut("Ctrl+K", HotkeySlot::QuickEntry, None),
            Err(HotkeyValidationError::ReservedConflict { .. })
        ));
        assert!(matches!(
            validate_shortcut(
                "Ctrl+Space",
                HotkeySlot::QuickEntryWithContext,
                Some("Ctrl+Space")
            ),
            Err(HotkeyValidationError::DuplicateSlot { .. })
        ));

        // Valid custom shortcut passes cleanly.
        let ok = validate_shortcut(
            "Ctrl+Shift+Space",
            HotkeySlot::QuickEntry,
            Some("Ctrl+Alt+Space"),
        )
        .unwrap();
        assert_eq!(ok.canonical, "Ctrl+Shift+Space");
    }

    #[test]
    fn hotkey_bindings_persist_atomically_with_0600_permissions() {
        let path = temp_config_path("persist");
        let bindings = HotkeyBindings {
            quick_entry: "Ctrl+Shift+Space".to_string(),
            quick_entry_with_context: Some("Ctrl+Alt+J".to_string()),
        };

        save_hotkey_bindings(&path, &bindings).expect("save hotkeys.json");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "hotkeys.json must have owner-only 0600 mode");
        }

        let loaded = load_hotkey_bindings(&path);
        assert_eq!(loaded, bindings);

        // Corrupt JSON falls back cleanly to defaults.
        fs::write(&path, "{not-valid-json").unwrap();
        assert_eq!(load_hotkey_bindings(&path), HotkeyBindings::default());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn hotkey_engine_rebinds_and_rolls_back_on_os_conflict_without_crashing() {
        let path = temp_config_path("engine");
        let engine = HotkeyEngine::with_environment(path.clone(), false, "macos");
        let registrar = MockRegistrar::with_conflict("Ctrl+Shift+P");

        let status = engine.register_current_with(&registrar);
        assert!(matches!(
            status,
            HotkeyStatus::Active {
                backend: HotkeyBackendKind::Mock,
                ..
            }
        ));
        assert!(registrar.registered_list().contains("Ctrl+Space"));

        // Updating to a conflicting shortcut fails cleanly and restores the previous shortcut.
        let err = engine
            .update_binding_with(
                HotkeySlot::QuickEntry,
                Some("Ctrl+Shift+P"),
                Some(&registrar),
            )
            .unwrap_err();
        assert!(err.contains("already claimed"));
        assert!(registrar.registered_list().contains("Ctrl+Space"));
        assert!(matches!(
            engine.status(),
            HotkeyStatus::Conflict {
                slot: HotkeySlot::QuickEntry,
                ..
            }
        ));
        assert_eq!(engine.bindings().quick_entry, "Ctrl+Space");

        // Updating to a free shortcut succeeds, persists, and unregisters the old one.
        let snap = engine
            .update_binding_with(
                HotkeySlot::QuickEntry,
                Some("Ctrl+Shift+O"),
                Some(&registrar),
            )
            .unwrap();
        assert_eq!(snap.bindings.quick_entry, "Ctrl+Shift+O");
        assert!(matches!(snap.status, HotkeyStatus::Active { .. }));
        assert!(registrar.registered_list().contains("Ctrl+Shift+O"));
        assert!(!registrar.registered_list().contains("Ctrl+Space"));

        // Optional secondary slot can be cleared cleanly.
        let cleared = engine
            .update_binding_with(HotkeySlot::QuickEntryWithContext, None, Some(&registrar))
            .unwrap();
        assert_eq!(cleared.bindings.quick_entry_with_context, None);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn wayland_detection_and_portal_fallback_status_include_cli_snippets() {
        assert!(is_wayland_session(Some("wayland"), None));
        assert!(is_wayland_session(None, Some("wayland-0")));
        assert!(!is_wayland_session(Some("x11"), None));
        assert!(!is_wayland_session(None, None));

        let path = temp_config_path("wayland");
        let engine = HotkeyEngine::with_environment(path.clone(), true, "linux-wayland");
        let fallback =
            engine.set_wayland_fallback("org.freedesktop.portal.GlobalShortcuts missing");

        match fallback {
            HotkeyStatus::WaylandFallback {
                recommended_command,
                compositor_snippets,
                ..
            } => {
                assert_eq!(recommended_command, "opending capture");
                let names: Vec<&str> = compositor_snippets
                    .iter()
                    .map(|s| s.compositor.as_str())
                    .collect();
                assert!(names.contains(&"Hyprland"));
                assert!(names.contains(&"Sway"));
                assert!(names.contains(&"GNOME"));
                assert!(names.contains(&"KDE Plasma"));
                assert!(
                    compositor_snippets
                        .iter()
                        .all(|s| s.snippet.contains("opending capture"))
                );
            }
            other => panic!("expected WaylandFallback, got {other:?}"),
        }

        let snap = engine.snapshot();
        assert!(snap.wayland_detected);
        assert_eq!(snap.compositor_snippets.len(), 4);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn update_binding_preserves_sibling_conflict_and_rolls_back_on_save_failure() {
        // 1. Sibling slot conflict is preserved when updating the other slot.
        let path = temp_config_path("sibling-conflict");
        let secondary_default = default_quick_entry_with_context_shortcut();
        let engine = HotkeyEngine::with_environment(path.clone(), false, "macos");
        let registrar = MockRegistrar::with_conflict(secondary_default);

        let initial = engine.register_current_with(&registrar);
        assert!(matches!(
            initial,
            HotkeyStatus::Conflict {
                slot: HotkeySlot::QuickEntryWithContext,
                ..
            }
        ));

        let after_primary_update = engine
            .update_binding_with(
                HotkeySlot::QuickEntry,
                Some("Ctrl+Shift+O"),
                Some(&registrar),
            )
            .unwrap();
        assert_eq!(after_primary_update.bindings.quick_entry, "Ctrl+Shift+O");
        assert!(
            matches!(
                after_primary_update.status,
                HotkeyStatus::Conflict {
                    slot: HotkeySlot::QuickEntryWithContext,
                    ..
                }
            ),
            "updating QuickEntry must not mask existing conflict on QuickEntryWithContext"
        );

        // Resolving the conflicting secondary slot transitions status cleanly to Active.
        let resolved = engine
            .update_binding_with(
                HotkeySlot::QuickEntryWithContext,
                Some("Ctrl+Alt+Y"),
                Some(&registrar),
            )
            .unwrap();
        assert!(matches!(resolved.status, HotkeyStatus::Active { .. }));
        let _ = fs::remove_dir_all(path.parent().unwrap());

        // 2. Persistence failure rolls back the OS registrar mutation cleanly.
        let fail_path = temp_config_path("save-fail");
        fs::create_dir_all(&fail_path).unwrap();
        // Put a child file inside `fail_path` so `rename(tmp, fail_path)` always fails on Unix & Windows.
        fs::write(fail_path.join("blocker"), b"dir").unwrap();

        let fail_engine = HotkeyEngine::with_environment(fail_path.clone(), false, "macos");
        let fail_reg = MockRegistrar::default();
        assert!(matches!(
            fail_engine.register_current_with(&fail_reg),
            HotkeyStatus::Active { .. }
        ));
        assert!(fail_reg.registered_list().contains("Ctrl+Space"));

        let err = fail_engine
            .update_binding_with(
                HotkeySlot::QuickEntry,
                Some("Ctrl+Shift+Z"),
                Some(&fail_reg),
            )
            .unwrap_err();
        assert!(err.contains("failed to persist hotkey config"));
        assert!(
            fail_reg.registered_list().contains("Ctrl+Space"),
            "previous shortcut must be re-registered after save failure"
        );
        assert!(
            !fail_reg.registered_list().contains("Ctrl+Shift+Z"),
            "unpersisted shortcut must be unregistered after save failure"
        );
        assert_eq!(fail_engine.bindings().quick_entry, "Ctrl+Space");

        let _ = fs::remove_dir_all(fail_path.parent().unwrap());
    }
}
