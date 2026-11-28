//! Strict `opending://` deep-link URL parser, security policy enforcement,
//! platform URL scheme registration helpers, and Tauri event dispatcher.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

use crate::DesktopState;
use crate::ipc::QuickEntryPrefill;
use crate::tray;

/// Custom URL scheme registered by OpenDing Desktop.
pub const DEEPLINK_SCHEME: &str = "opending";

/// Tauri event name emitted to the `main` webview when a validated deep link arrives.
pub const DEEPLINK_EVENT_NAME: &str = "opending:deeplink";

/// Maximum accepted raw deep-link URL byte length (8 KiB).
pub const MAX_RAW_URL_BYTES: usize = 8 * 1024;

/// Maximum task title length in Unicode scalar values.
pub const MAX_TITLE_LEN: usize = 500;

/// Maximum task notes length in Unicode scalar values.
pub const MAX_NOTES_LEN: usize = 4_000;

/// Maximum `when` expression length.
pub const MAX_WHEN_LEN: usize = 64;

/// Maximum `deadline` value length.
pub const MAX_DEADLINE_LEN: usize = 32;

/// Maximum destination `list` name length.
pub const MAX_LIST_LEN: usize = 200;

/// Maximum `source_url` length.
pub const MAX_SOURCE_URL_LEN: usize = 2_048;

/// Maximum single tag length.
pub const MAX_TAG_LEN: usize = 64;

/// Maximum number of tags in a single deep link.
pub const MAX_TAGS_COUNT: usize = 32;

/// Maximum single checklist item length.
pub const MAX_CHECKLIST_ITEM_LEN: usize = 300;

/// Maximum number of checklist items in a single deep link.
pub const MAX_CHECKLIST_ITEMS: usize = 50;

/// Maximum search query length.
pub const MAX_SEARCH_QUERY_LEN: usize = 256;

/// Security policy governing deep-link handling.
///
/// By default (`allow_silent_deeplink_add: false`), `opending://add` ALWAYS opens the
/// Quick Entry confirmation card (`requires_confirmation: true`) and never silently creates
/// or mutates workspace items even if an untrusted webpage appends `confirm=false`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepLinkPolicy {
    /// Explicit user desktop setting allowing `opending://add?...&confirm=false` to skip
    /// the confirmation prompt. Defaults to `false`.
    pub allow_silent_deeplink_add: bool,
}

/// Validated payload for `opending://add?...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepLinkAddPayload {
    /// Decoded task title.
    pub title: String,
    /// Optional decoded Markdown notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional scheduling expression (e.g. `today`, `evening`, `tomorrow`, `2026-12-01`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Optional ISO-8601 `YYYY-MM-DD` deadline date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
    /// Cleaned, deduplicated tag names split from comma-delimited `tags`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional destination list/project/area name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<String>,
    /// Cleaned checklist items split by newline from `checklist`.
    #[serde(default)]
    pub checklist: Vec<String>,
    /// Optional sanitized `http://` or `https://` source URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Whether the UI MUST present a confirmation card before creating the task.
    /// Defaults to `true`; can only be `false` when `confirm=false` AND
    /// [`DeepLinkPolicy::allow_silent_deeplink_add`] is explicitly enabled.
    pub requires_confirmation: bool,
}

/// Typed action parsed from a validated `opending://` URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DeepLinkAction {
    /// Add a new task (defaulting to Quick Entry confirmation card).
    Add(DeepLinkAddPayload),
    /// Focus/show an existing item by strict UUID.
    Show {
        /// Strict UUID of the item to reveal.
        id: Uuid,
    },
    /// Open search pre-populated with `query`.
    Search {
        /// Bounded UTF-8 search query string.
        query: String,
    },
}

/// Typed validation and parsing errors for `opending://` deep links.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DeepLinkError {
    /// Raw URL exceeded [`MAX_RAW_URL_BYTES`].
    #[error("deep-link payload exceeds maximum size of {max} bytes (got {actual})")]
    PayloadTooLarge { max: usize, actual: usize },

    /// URL syntax could not be parsed.
    #[error("malformed deep-link URL: {0}")]
    InvalidUrl(String),

    /// URL scheme was not `opending`.
    #[error("unsupported deep-link scheme '{0}' (expected 'opending')")]
    InvalidScheme(String),

    /// URL contained disallowed credentials, port, path segments, or control characters.
    #[error("unsafe deep-link URL structure: {0}")]
    UnsafeUrl(String),

    /// Host/action was missing or not one of `add`, `show`, `search`.
    #[error("unknown deep-link action '{0}'")]
    UnknownAction(String),

    /// Query percent-encoding was malformed or decoded to invalid UTF-8.
    #[error("invalid percent-encoding or UTF-8 in query parameter '{0}'")]
    InvalidEncoding(String),

    /// Required query parameter was missing or blank.
    #[error("missing required query parameter '{0}'")]
    MissingParameter(&'static str),

    /// Parameter value failed format or syntax validation.
    #[error("invalid value for parameter '{param}': {reason}")]
    InvalidParameter { param: &'static str, reason: String },

    /// `id` parameter for `opending://show` was not a valid UUID.
    #[error("invalid UUID in 'id' parameter: '{0}'")]
    InvalidUuid(String),

    /// Field length or collection cardinality exceeded safety bounds.
    #[error("parameter '{param}' exceeds maximum limit of {max}")]
    FieldTooLong { param: &'static str, max: usize },
}

/// Parses and validates an `opending://` URL using the default secure [`DeepLinkPolicy`]
/// (`allow_silent_deeplink_add = false`, enforcing `requires_confirmation = true`).
pub fn parse_deep_link(raw: &str) -> Result<DeepLinkAction, DeepLinkError> {
    parse_deep_link_with_policy(raw, DeepLinkPolicy::default())
}

/// Parses and validates an `opending://` URL under the supplied [`DeepLinkPolicy`].
pub fn parse_deep_link_with_policy(
    raw: &str,
    policy: DeepLinkPolicy,
) -> Result<DeepLinkAction, DeepLinkError> {
    if raw.len() > MAX_RAW_URL_BYTES {
        return Err(DeepLinkError::PayloadTooLarge {
            max: MAX_RAW_URL_BYTES,
            actual: raw.len(),
        });
    }

    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(DeepLinkError::UnsafeUrl(
            "raw URL contains control characters".to_string(),
        ));
    }

    let parsed = Url::parse(raw).map_err(|err| DeepLinkError::InvalidUrl(err.to_string()))?;

    if !parsed.scheme().eq_ignore_ascii_case(DEEPLINK_SCHEME) {
        return Err(DeepLinkError::InvalidScheme(parsed.scheme().to_string()));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DeepLinkError::UnsafeUrl(
            "credentials are not allowed in deep-link URLs".to_string(),
        ));
    }

    if parsed.port().is_some() {
        return Err(DeepLinkError::UnsafeUrl(
            "ports are not allowed in deep-link URLs".to_string(),
        ));
    }

    let path = parsed.path();
    if !path.is_empty() && path != "/" {
        return Err(DeepLinkError::UnsafeUrl(format!(
            "unexpected path segment '{path}'"
        )));
    }

    let action = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .filter(|host| !host.is_empty())
        .ok_or_else(|| DeepLinkError::UnknownAction(String::new()))?;

    let pairs = parse_query_pairs_strict(parsed.query().unwrap_or(""))?;

    match action.as_str() {
        "add" => parse_add_action(&pairs, policy),
        "show" => parse_show_action(&pairs),
        "search" => parse_search_action(&pairs),
        other => Err(DeepLinkError::UnknownAction(other.to_string())),
    }
}

fn parse_add_action(
    pairs: &[(String, String)],
    policy: DeepLinkPolicy,
) -> Result<DeepLinkAction, DeepLinkError> {
    let mut title: Option<String> = None;
    let mut notes: Option<String> = None;
    let mut when: Option<String> = None;
    let mut deadline: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut list: Option<String> = None;
    let mut checklist: Vec<String> = Vec::new();
    let mut source_url: Option<String> = None;
    let mut confirm_param: Option<bool> = None;

    for (key, value) in pairs {
        match key.as_str() {
            "title" => {
                reject_control_chars("title", value, false)?;
                let trimmed = value.trim();
                ensure_max_chars("title", trimmed, MAX_TITLE_LEN)?;
                if !trimmed.is_empty() {
                    title = Some(trimmed.to_string());
                }
            }
            "notes" => {
                reject_control_chars("notes", value, true)?;
                let normalized = normalize_newlines(value);
                ensure_max_chars("notes", &normalized, MAX_NOTES_LEN)?;
                if !normalized.trim().is_empty() {
                    notes = Some(normalized);
                }
            }
            "when" => {
                reject_control_chars("when", value, false)?;
                let trimmed = value.trim();
                ensure_max_chars("when", trimmed, MAX_WHEN_LEN)?;
                if !trimmed.is_empty() {
                    when = Some(trimmed.to_string());
                }
            }
            "deadline" => {
                reject_control_chars("deadline", value, false)?;
                let trimmed = value.trim();
                ensure_max_chars("deadline", trimmed, MAX_DEADLINE_LEN)?;
                if !trimmed.is_empty() {
                    validate_iso_date("deadline", trimmed)?;
                    deadline = Some(trimmed.to_string());
                }
            }
            "tags" => {
                reject_control_chars("tags", value, false)?;
                tags = parse_tags_list(value)?;
            }
            "list" => {
                reject_control_chars("list", value, false)?;
                let trimmed = value.trim();
                ensure_max_chars("list", trimmed, MAX_LIST_LEN)?;
                if !trimmed.is_empty() {
                    list = Some(trimmed.to_string());
                }
            }
            "checklist" => {
                reject_control_chars("checklist", value, true)?;
                checklist = parse_checklist_items(value)?;
            }
            "url" | "source_url" => {
                reject_control_chars("url", value, false)?;
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    source_url = Some(validate_safe_external_url(trimmed)?);
                }
            }
            "confirm" => {
                reject_control_chars("confirm", value, false)?;
                confirm_param = Some(parse_bool_flag("confirm", value)?);
            }
            _ => {
                // Ignore unknown harmless query parameters without mutating state.
            }
        }
    }

    let title = title.ok_or(DeepLinkError::MissingParameter("title"))?;

    // SECURITY INVARIANT: External deep links default to opening Quick Entry confirmation.
    // Even `confirm=false` is honored ONLY when `allow_silent_deeplink_add` is explicitly enabled.
    let requested_silent = matches!(confirm_param, Some(false));
    let requires_confirmation = !(requested_silent && policy.allow_silent_deeplink_add);

    Ok(DeepLinkAction::Add(DeepLinkAddPayload {
        title,
        notes,
        when,
        deadline,
        tags,
        list,
        checklist,
        source_url,
        requires_confirmation,
    }))
}

fn parse_show_action(pairs: &[(String, String)]) -> Result<DeepLinkAction, DeepLinkError> {
    let raw_id = pairs
        .iter()
        .rev()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .ok_or(DeepLinkError::MissingParameter("id"))?;

    reject_control_chars("id", raw_id, false)?;

    let id = Uuid::parse_str(raw_id).map_err(|_| DeepLinkError::InvalidUuid(raw_id.to_string()))?;
    Ok(DeepLinkAction::Show { id })
}

fn parse_search_action(pairs: &[(String, String)]) -> Result<DeepLinkAction, DeepLinkError> {
    let raw_query = pairs
        .iter()
        .rev()
        .find(|(k, _)| k == "query")
        .map(|(_, v)| v.as_str())
        .ok_or(DeepLinkError::MissingParameter("query"))?;

    reject_control_chars("query", raw_query, false)?;
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return Err(DeepLinkError::MissingParameter("query"));
    }
    ensure_max_chars("query", trimmed, MAX_SEARCH_QUERY_LEN)?;

    Ok(DeepLinkAction::Search {
        query: trimmed.to_string(),
    })
}

fn parse_query_pairs_strict(query: &str) -> Result<Vec<(String, String)>, DeepLinkError> {
    let mut pairs = Vec::new();
    if query.is_empty() {
        return Ok(pairs);
    }

    for segment in query.split('&') {
        if segment.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match segment.split_once('=') {
            Some((k, v)) => (k, v),
            None => (segment, ""),
        };
        let key = strict_percent_decode(raw_key, "query")?;
        let val = strict_percent_decode(raw_val, &key)?;
        pairs.push((key, val));
    }

    Ok(pairs)
}

fn strict_percent_decode(input: &str, param: &str) -> Result<String, DeepLinkError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;

    while idx < bytes.len() {
        match bytes[idx] {
            b'+' => {
                out.push(b' ');
                idx += 1;
            }
            b'%' => {
                if idx + 2 >= bytes.len() {
                    return Err(DeepLinkError::InvalidEncoding(param.to_string()));
                }
                let hi = hex_nibble(bytes[idx + 1])
                    .ok_or_else(|| DeepLinkError::InvalidEncoding(param.to_string()))?;
                let lo = hex_nibble(bytes[idx + 2])
                    .ok_or_else(|| DeepLinkError::InvalidEncoding(param.to_string()))?;
                out.push((hi << 4) | lo);
                idx += 3;
            }
            byte => {
                out.push(byte);
                idx += 1;
            }
        }
    }

    String::from_utf8(out).map_err(|_| DeepLinkError::InvalidEncoding(param.to_string()))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn reject_control_chars(
    param: &'static str,
    value: &str,
    allow_multiline: bool,
) -> Result<(), DeepLinkError> {
    for ch in value.chars() {
        let disallowed = if allow_multiline {
            ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t'
        } else {
            ch.is_control()
        };
        if disallowed {
            return Err(DeepLinkError::InvalidParameter {
                param,
                reason: "contains disallowed control characters".to_string(),
            });
        }
    }
    Ok(())
}

fn ensure_max_chars(param: &'static str, value: &str, max: usize) -> Result<(), DeepLinkError> {
    if value.chars().count() > max {
        return Err(DeepLinkError::FieldTooLong { param, max });
    }
    Ok(())
}

fn normalize_newlines(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

fn parse_tags_list(raw: &str) -> Result<Vec<String>, DeepLinkError> {
    let mut tags = Vec::new();
    let mut seen = HashSet::new();

    for part in raw.split(',') {
        let cleaned = part.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() {
            continue;
        }
        ensure_max_chars("tags", cleaned, MAX_TAG_LEN)?;
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            if tags.len() >= MAX_TAGS_COUNT {
                return Err(DeepLinkError::FieldTooLong {
                    param: "tags",
                    max: MAX_TAGS_COUNT,
                });
            }
            tags.push(cleaned.to_string());
        }
    }

    Ok(tags)
}

fn parse_checklist_items(raw: &str) -> Result<Vec<String>, DeepLinkError> {
    let normalized = normalize_newlines(raw);
    let mut items = Vec::new();

    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        ensure_max_chars("checklist", trimmed, MAX_CHECKLIST_ITEM_LEN)?;
        if items.len() >= MAX_CHECKLIST_ITEMS {
            return Err(DeepLinkError::FieldTooLong {
                param: "checklist",
                max: MAX_CHECKLIST_ITEMS,
            });
        }
        items.push(trimmed.to_string());
    }

    Ok(items)
}

fn validate_iso_date(param: &'static str, value: &str) -> Result<(), DeepLinkError> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(DeepLinkError::InvalidParameter {
            param,
            reason: "expected ISO date YYYY-MM-DD".to_string(),
        });
    }
    let year: u16 = value[0..4]
        .parse()
        .map_err(|_| DeepLinkError::InvalidParameter {
            param,
            reason: "invalid year in ISO date".to_string(),
        })?;
    let month: u8 = value[5..7]
        .parse()
        .map_err(|_| DeepLinkError::InvalidParameter {
            param,
            reason: "invalid month in ISO date".to_string(),
        })?;
    let day: u8 = value[8..10]
        .parse()
        .map_err(|_| DeepLinkError::InvalidParameter {
            param,
            reason: "invalid day in ISO date".to_string(),
        })?;

    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(DeepLinkError::InvalidParameter {
            param,
            reason: "date out of valid calendar bounds".to_string(),
        });
    }
    Ok(())
}

fn validate_safe_external_url(raw: &str) -> Result<String, DeepLinkError> {
    ensure_max_chars("url", raw, MAX_SOURCE_URL_LEN)?;
    let parsed = Url::parse(raw).map_err(|err| DeepLinkError::UnsafeUrl(err.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(DeepLinkError::UnsafeUrl(format!(
            "rejected unsafe source URL scheme '{scheme}'"
        ))),
    }
}

fn parse_bool_flag(param: &'static str, raw: &str) -> Result<bool, DeepLinkError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(DeepLinkError::InvalidParameter {
            param,
            reason: format!("expected boolean, got '{other}'"),
        }),
    }
}

/// Extracts the first `opending://` deep-link argument from process CLI arguments.
#[must_use]
pub fn extract_deep_link_from_args<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().find_map(|arg| {
        let trimmed = arg.as_ref().trim();
        let prefix = "opending://";
        if trimmed.len() >= prefix.len() && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix) {
            Some(trimmed.to_string())
        } else {
            None
        }
    })
}

/// Returns whether an `opending://add` deep link should be emitted to the `main` webview.
///
/// Only emits to `main` when confirmation is explicitly bypassed (`requires_confirmation == false`)
/// or when the dedicated `quick-entry` overlay could not be shown, preventing duplicate surfaces.
#[must_use]
pub const fn should_emit_add_to_main(requires_confirmation: bool, quick_entry_shown: bool) -> bool {
    !requires_confirmation || !quick_entry_shown
}

/// Tauri command draining the next buffered cold-start deep-link action once the `main`
/// webview has mounted and attached its event listeners.
#[tauri::command]
pub fn take_pending_deep_link(state: State<'_, DesktopState>) -> Option<DeepLinkAction> {
    state.take_pending_deep_link()
}

/// Parses, validates, and dispatches an `opending://` URL to the running Tauri desktop app.
pub fn dispatch_deep_link(
    app: &AppHandle,
    raw_url: &str,
    policy: DeepLinkPolicy,
) -> Result<DeepLinkAction, DeepLinkError> {
    let action = parse_deep_link_with_policy(raw_url, policy)?;

    match &action {
        DeepLinkAction::Add(payload) => {
            let quick_entry_shown = if payload.requires_confirmation {
                let prefill = QuickEntryPrefill {
                    title: Some(payload.title.clone()),
                    notes: payload.notes.clone(),
                    url: payload.source_url.clone(),
                };
                tray::show_quick_entry(app, Some(prefill)).is_ok()
            } else {
                false
            };

            if should_emit_add_to_main(payload.requires_confirmation, quick_entry_shown) {
                tray::show_main_window(app);
                if let Some(main_window) = app.get_webview_window("main") {
                    let _ = main_window.emit(DEEPLINK_EVENT_NAME, &action);
                }
            }
        }
        DeepLinkAction::Show { .. } | DeepLinkAction::Search { .. } => {
            tray::show_main_window(app);
            if let Some(main_window) = app.get_webview_window("main") {
                let _ = main_window.emit(DEEPLINK_EVENT_NAME, &action);
            }
        }
    }

    Ok(action)
}

/// Generates the macOS `Info.plist` `CFBundleURLTypes` XML fragment registering `opending://`.
#[must_use]
pub fn macos_url_types_plist_fragment() -> String {
    format!(
        r#"<key>CFBundleURLTypes</key>
<array>
  <dict>
    <key>CFBundleURLName</key>
    <string>dev.opending.desktop</string>
    <key>CFBundleURLSchemes</key>
    <array>
      <string>{DEEPLINK_SCHEME}</string>
    </array>
  </dict>
</array>"#
    )
}

/// Generates a Linux XDG `.desktop` entry registering `x-scheme-handler/opending;`.
pub fn linux_desktop_entry(exec_path: &str) -> Result<String, DeepLinkError> {
    let trimmed = exec_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(DeepLinkError::UnsafeUrl(
            "invalid executable path for Linux desktop entry".to_string(),
        ));
    }

    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=OpenDing\n\
         Exec={trimmed} %u\n\
         Terminal=false\n\
         Categories=Office;ProjectManagement;\n\
         MimeType=x-scheme-handler/{DEEPLINK_SCHEME};\n"
    ))
}

/// Windows registry key/value entry representing a custom URL protocol registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsRegistryEntry {
    /// Registry subkey under `HKEY_CURRENT_USER`.
    pub subkey: String,
    /// Value name (`""` denotes the `(Default)` value).
    pub name: String,
    /// Value string data.
    pub value: String,
}

/// Generates the Windows `HKCU\Software\Classes\opending` registry entries for URL protocol registration.
pub fn windows_registry_entries(
    exe_path: &str,
) -> Result<Vec<WindowsRegistryEntry>, DeepLinkError> {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c == '"') {
        return Err(DeepLinkError::UnsafeUrl(
            "invalid executable path for Windows registry entry".to_string(),
        ));
    }

    Ok(vec![
        WindowsRegistryEntry {
            subkey: format!("Software\\Classes\\{DEEPLINK_SCHEME}"),
            name: String::new(),
            value: "URL:OpenDing Protocol".to_string(),
        },
        WindowsRegistryEntry {
            subkey: format!("Software\\Classes\\{DEEPLINK_SCHEME}"),
            name: "URL Protocol".to_string(),
            value: String::new(),
        },
        WindowsRegistryEntry {
            subkey: format!("Software\\Classes\\{DEEPLINK_SCHEME}\\shell\\open\\command"),
            name: String::new(),
            value: format!("\"{trimmed}\" \"%1\""),
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_with_percent_encoding_tags_and_checklist_lines() {
        let url = "opending://add?title=Prepare%20Q4%20budget&notes=Line%201%0ALine%202&when=today&deadline=2026-12-15&tags=finance%2C%20%23Urgent%2Cfinance&list=Work%20Ops&checklist=Gather%20receipts%0AReview%20forecast%0D%0A%0ASend%20summary&url=https%3A%2F%2Fexample.com%2Fdoc";
        let action = parse_deep_link(url).expect("valid add deep link");

        assert_eq!(
            action,
            DeepLinkAction::Add(DeepLinkAddPayload {
                title: "Prepare Q4 budget".to_string(),
                notes: Some("Line 1\nLine 2".to_string()),
                when: Some("today".to_string()),
                deadline: Some("2026-12-15".to_string()),
                tags: vec!["finance".to_string(), "Urgent".to_string()],
                list: Some("Work Ops".to_string()),
                checklist: vec![
                    "Gather receipts".to_string(),
                    "Review forecast".to_string(),
                    "Send summary".to_string(),
                ],
                source_url: Some("https://example.com/doc".to_string()),
                requires_confirmation: true,
            })
        );
    }

    #[test]
    fn enforces_default_confirmation_invariant_even_when_confirm_false() {
        let url = "opending://add?title=Untrusted%20webpage%20task&confirm=false";

        // Default policy MUST force requires_confirmation = true.
        let default_parsed = parse_deep_link(url).expect("default parse succeeds");
        match default_parsed {
            DeepLinkAction::Add(payload) => assert!(payload.requires_confirmation),
            other => panic!("expected Add, got {other:?}"),
        }

        // Only explicit desktop setting allow_silent_deeplink_add honors confirm=false.
        let silent_policy = DeepLinkPolicy {
            allow_silent_deeplink_add: true,
        };
        let silent_parsed =
            parse_deep_link_with_policy(url, silent_policy).expect("silent policy parse succeeds");
        match silent_parsed {
            DeepLinkAction::Add(payload) => assert!(!payload.requires_confirmation),
            other => panic!("expected Add, got {other:?}"),
        }

        // Even with silent policy enabled, omitting confirm keeps confirmation enabled.
        let omitted_confirm =
            parse_deep_link_with_policy("opending://add?title=Still%20confirm", silent_policy)
                .expect("omitted confirm succeeds");
        match omitted_confirm {
            DeepLinkAction::Add(payload) => assert!(payload.requires_confirmation),
            other => panic!("expected Add, got {other:?}"),
        }
    }

    #[test]
    fn parses_show_with_valid_uuid_and_rejects_invalid_uuid() {
        let id = Uuid::new_v4();
        let valid = format!("opending://show?id={id}");
        assert_eq!(parse_deep_link(&valid), Ok(DeepLinkAction::Show { id }));

        assert!(matches!(
            parse_deep_link("opending://show?id=not-a-uuid"),
            Err(DeepLinkError::InvalidUuid(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://show"),
            Err(DeepLinkError::MissingParameter("id"))
        ));
    }

    #[test]
    fn parses_search_and_validates_bounds() {
        let parsed = parse_deep_link("opending://search?query=quarterly+review%202026")
            .expect("valid search link");
        assert_eq!(
            parsed,
            DeepLinkAction::Search {
                query: "quarterly review 2026".to_string(),
            }
        );

        let oversized_query = format!(
            "opending://search?query={}",
            "a".repeat(MAX_SEARCH_QUERY_LEN + 1)
        );
        assert!(matches!(
            parse_deep_link(&oversized_query),
            Err(DeepLinkError::FieldTooLong { param: "query", .. })
        ));
    }

    #[test]
    fn rejects_unknown_hosts_non_opending_schemes_and_unsafe_urls() {
        assert!(matches!(
            parse_deep_link("https://example.com/add?title=hi"),
            Err(DeepLinkError::InvalidScheme(_))
        ));
        assert!(matches!(
            parse_deep_link("javascript:alert(1)"),
            Err(DeepLinkError::InvalidScheme(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://delete?id=1234"),
            Err(DeepLinkError::UnknownAction(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://edit?title=mutate"),
            Err(DeepLinkError::UnknownAction(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://add?title=XSS&url=javascript%3Aalert(1)"),
            Err(DeepLinkError::UnsafeUrl(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://user:pass@add?title=nope"),
            Err(DeepLinkError::UnsafeUrl(_))
        ));
        assert!(matches!(
            parse_deep_link("opending://add/nested?title=nope"),
            Err(DeepLinkError::UnsafeUrl(_))
        ));
    }

    #[test]
    fn rejects_oversized_payloads_and_bad_percent_encoding() {
        let huge = format!(
            "opending://add?title={}",
            "x".repeat(MAX_RAW_URL_BYTES + 10)
        );
        assert!(matches!(
            parse_deep_link(&huge),
            Err(DeepLinkError::PayloadTooLarge { .. })
        ));

        let long_title = format!("opending://add?title={}", "t".repeat(MAX_TITLE_LEN + 1));
        assert!(matches!(
            parse_deep_link(&long_title),
            Err(DeepLinkError::FieldTooLong { param: "title", .. })
        ));

        assert!(matches!(
            parse_deep_link("opending://add?title=bad%ZZescape"),
            Err(DeepLinkError::InvalidEncoding(_))
        ));
    }

    #[test]
    fn generates_platform_scheme_registration_configs() {
        let plist = macos_url_types_plist_fragment();
        assert!(plist.contains("CFBundleURLTypes"));
        assert!(plist.contains("<string>opending</string>"));

        let desktop = linux_desktop_entry("/usr/bin/opending-desktop").unwrap();
        assert!(desktop.contains("MimeType=x-scheme-handler/opending;"));
        assert!(desktop.contains("Exec=/usr/bin/opending-desktop %u"));
        assert!(linux_desktop_entry("/usr/bin/bad\nExec=evil").is_err());

        let reg = windows_registry_entries(r"C:\Program Files\OpenDing\opending.exe").unwrap();
        assert_eq!(reg.len(), 3);
        assert_eq!(reg[0].subkey, r"Software\Classes\opending");
        assert_eq!(reg[1].name, "URL Protocol");
        assert_eq!(
            reg[2].value,
            r#""C:\Program Files\OpenDing\opending.exe" "%1""#
        );
        assert!(windows_registry_entries("C:\\bad\"quote.exe").is_err());
    }

    #[test]
    fn extracts_deep_link_from_cli_args() {
        let found = extract_deep_link_from_args(["--minimized", "opending://search?query=inbox"]);
        assert_eq!(found.as_deref(), Some("opending://search?query=inbox"));
        assert_eq!(
            extract_deep_link_from_args(["--minimized", "https://example.com"]),
            None
        );
    }

    #[test]
    fn add_deep_link_only_emits_to_main_when_quick_entry_unavailable_or_bypassed() {
        assert!(!should_emit_add_to_main(true, true));
        assert!(should_emit_add_to_main(true, false));
        assert!(should_emit_add_to_main(false, false));
        assert!(should_emit_add_to_main(false, true));
    }

    #[test]
    fn desktop_state_buffers_and_drains_pending_startup_deep_links_fifo() {
        let storage = crate::storage::SqliteStorage::open_in_memory().unwrap();
        let state = DesktopState::new(storage);
        assert_eq!(state.take_pending_deep_link(), None);

        let first = parse_deep_link("opending://search?query=roadmap").unwrap();
        let second = parse_deep_link("opending://add?title=Cold+start+task").unwrap();
        state.queue_pending_deep_link(first.clone());
        state.queue_pending_deep_link(second.clone());

        assert_eq!(state.take_pending_deep_link(), Some(first));
        assert_eq!(state.take_pending_deep_link(), Some(second));
        assert_eq!(state.take_pending_deep_link(), None);
    }
}
