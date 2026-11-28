//! Opt-in OS active-window context autofill for Quick Entry.
//!
//! Strictly opt-in ([`AutofillPolicy`] defaults to `false`). OpenDing NEVER prompts OS
//! Accessibility or Automation permissions on startup; platform probes only run when the user
//! has explicitly enabled autofill and invoked [`capture_active_context`]. Every probe is bounded
//! by [`AUTOFILL_TIMEOUT`] (300 ms) so active-window capture never stalls Quick Entry.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tauri::State;
use thiserror::Error;
use url::Url;

use crate::DesktopState;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

/// Hard async timeout for OS active-window probes so Quick Entry never stalls.
pub const AUTOFILL_TIMEOUT: Duration = Duration::from_millis(300);

/// Maximum character length for [`CapturedContext::app_name`].
pub const MAX_APP_NAME_LEN: usize = 128;

/// Maximum character length for [`CapturedContext::title`].
pub const MAX_TITLE_LEN: usize = 500;

/// Maximum character length for [`CapturedContext::url`].
pub const MAX_URL_LEN: usize = 2_048;

/// Maximum character length for [`CapturedContext::selection`].
pub const MAX_SELECTION_LEN: usize = 2_000;

/// ASCII Unit Separator (`0x1F`) used to delimit structured macOS AppleScript probe output.
pub const APPLESCRIPT_FIELD_SEP: char = '\x1f';

/// Runtime opt-in gate governing OS active-window context autofill.
///
/// Always defaults to disabled (`false`) so macOS Automation/Accessibility or other OS
/// permission dialogs are never triggered without explicit user consent.
#[derive(Debug)]
pub struct AutofillPolicy {
    enabled: AtomicBool,
}

impl Default for AutofillPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl AutofillPolicy {
    /// Creates a new [`AutofillPolicy`] with autofill strictly disabled (`false`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
        }
    }

    /// Returns `true` only if the user has explicitly opted into active-window autofill.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Updates the explicit opt-in flag and returns the resulting state.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        self.enabled.store(enabled, Ordering::Release);
        enabled
    }
}

/// Sanitized active-window metadata captured for Quick Entry prefill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedContext {
    /// Frontmost OS application name (clamped to [`MAX_APP_NAME_LEN`]).
    pub app_name: String,
    /// Optional active window or browser tab title (clamped to [`MAX_TITLE_LEN`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional validated safe URL (`http:`, `https:`, or `file:`, clamped to [`MAX_URL_LEN`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional text/file selection captured from the active application (clamped to [`MAX_SELECTION_LEN`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
}

impl CapturedContext {
    /// Validates and clamps all fields of this [`CapturedContext`].
    #[must_use]
    pub fn sanitize(self) -> Self {
        let app_name = clamp_text(&self.app_name, MAX_APP_NAME_LEN, false).unwrap_or_default();
        let title = self
            .title
            .as_deref()
            .and_then(|s| clamp_text(s, MAX_TITLE_LEN, false));
        let url = self.url.as_deref().and_then(sanitize_context_url);
        let selection = self
            .selection
            .as_deref()
            .and_then(|s| clamp_text(s, MAX_SELECTION_LEN, true));

        Self {
            app_name,
            title,
            url,
            selection,
        }
    }
}

/// Typed errors returned by active-window context autofill.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum AutofillError {
    /// Autofill is disabled because the user has not explicitly opted in.
    #[error("active-window autofill is disabled; explicitly opt in before capturing context")]
    OptInRequired,
    /// Platform probe exceeded the strict async timeout budget.
    #[error("active-window autofill timed out after {timeout_ms}ms")]
    Timeout {
        /// Timeout ceiling in milliseconds.
        timeout_ms: u64,
    },
    /// Linux Wayland sessions restrict cross-window inspection by design.
    #[error(
        "active-window autofill is unsupported on Wayland sessions; use the Cross-Browser Web Clipper (M3-6) or `opending capture --url` instead"
    )]
    UnsupportedOnWayland,
    /// Host OS or display environment does not support active-window probing.
    #[error("active-window autofill is unsupported on this platform: {0}")]
    UnsupportedPlatform(String),
    /// Platform probe ran but failed (e.g., Automation permission denied or no active window).
    #[error("active-window context probe failed: {0}")]
    ProbeFailed(String),
}

/// Platform-agnostic active-window probe abstraction for deterministic unit testing.
#[async_trait]
pub trait ContextProbe: Send + Sync + fmt::Debug {
    /// Probes the currently active OS window and returns raw captured context.
    async fn probe(&self) -> Result<CapturedContext, AutofillError>;
}

/// Default OS-native [`ContextProbe`] dispatching to the active `target_os` adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct PlatformContextProbe;

#[async_trait]
impl ContextProbe for PlatformContextProbe {
    async fn probe(&self) -> Result<CapturedContext, AutofillError> {
        #[cfg(target_os = "macos")]
        {
            macos::probe_active_context(AUTOFILL_TIMEOUT).await
        }
        #[cfg(target_os = "windows")]
        {
            windows::probe_active_context(AUTOFILL_TIMEOUT).await
        }
        #[cfg(target_os = "linux")]
        {
            linux::probe_active_context(AUTOFILL_TIMEOUT).await
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err(AutofillError::UnsupportedPlatform(
                std::env::consts::OS.to_string(),
            ))
        }
    }
}

/// Captures active-window context using an explicit [`ContextProbe`] and timeout, enforcing opt-in
/// strictly before touching the probe and sanitizing all returned fields.
pub async fn capture_active_context_with_probe(
    policy: &AutofillPolicy,
    probe: &dyn ContextProbe,
    timeout: Duration,
) -> Result<CapturedContext, AutofillError> {
    if !policy.is_enabled() {
        return Err(AutofillError::OptInRequired);
    }

    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    match tokio::time::timeout(timeout, probe.probe()).await {
        Ok(Ok(ctx)) => Ok(ctx.sanitize()),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(AutofillError::Timeout { timeout_ms }),
    }
}

/// Captures active-window context via the host OS adapter under [`AUTOFILL_TIMEOUT`].
pub async fn capture_active_context_for_policy(
    policy: &AutofillPolicy,
) -> Result<CapturedContext, AutofillError> {
    let probe = PlatformContextProbe;
    capture_active_context_with_probe(policy, &probe, AUTOFILL_TIMEOUT).await
}

/// Validates and sanitizes a captured URL, allowing only `http:`, `https:`, and `file:` schemes.
///
/// Rejects control characters and unsafe schemes (`javascript:`, `data:`, `vbscript:`, etc.)
/// and clamps length to [`MAX_URL_LEN`] Unicode scalar values while preserving URL validity.
#[must_use]
pub fn sanitize_context_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https" | "file") {
        return None;
    }

    let canonical = parsed.as_str();
    if canonical.chars().count() <= MAX_URL_LEN {
        return Some(canonical.to_string());
    }

    let clamped: String = canonical.chars().take(MAX_URL_LEN).collect();
    let reparsed = Url::parse(&clamped).ok()?;
    matches!(reparsed.scheme(), "http" | "https" | "file").then(|| reparsed.to_string())
}

/// Strips unsafe control characters, trims whitespace, and clamps a string to `max_chars`.
#[must_use]
pub fn clamp_text(raw: &str, max_chars: usize, preserve_newlines: bool) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|&ch| {
            if !ch.is_control() {
                true
            } else if preserve_newlines {
                matches!(ch, '\n' | '\t')
            } else {
                false
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max_chars).collect())
}

/// Pure Wayland session detector shared by the Linux adapter and cross-platform tests.
#[must_use]
pub fn is_wayland_session(xdg_session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    let xdg_is_wayland = xdg_session_type
        .map(str::trim)
        .is_some_and(|v| v.eq_ignore_ascii_case("wayland"));
    let has_wayland_display = wayland_display
        .map(str::trim)
        .is_some_and(|v| !v.is_empty());
    xdg_is_wayland || has_wayland_display
}

/// Checks Linux display-server preconditions before invoking an X11 probe.
pub fn detect_linux_probe_precondition(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
) -> Result<(), AutofillError> {
    if is_wayland_session(xdg_session_type, wayland_display) {
        return Err(AutofillError::UnsupportedOnWayland);
    }
    Ok(())
}

/// Parses structured `\x1f`-delimited macOS AppleScript probe output into a sanitized [`CapturedContext`].
///
/// Expected field order: `app_name`, `bundle_id`, `title`, `url`, `selection`.
pub fn parse_applescript_probe_output(raw: &str) -> Result<CapturedContext, AutofillError> {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(AutofillError::ProbeFailed(
            "AppleScript probe returned empty output".to_string(),
        ));
    }

    let mut parts = trimmed.split(APPLESCRIPT_FIELD_SEP);
    let raw_app = parts.next().unwrap_or_default().trim();
    let bundle_id = parts.next().unwrap_or_default().trim();
    let raw_title = parts.next().unwrap_or_default().trim();
    let raw_url = parts.next().unwrap_or_default().trim();
    let raw_selection = parts.next().unwrap_or_default();

    let resolved_app = if !raw_app.is_empty() {
        raw_app.to_string()
    } else if let Some(friendly) = friendly_macos_app_name(bundle_id) {
        friendly.to_string()
    } else if !bundle_id.is_empty() {
        bundle_id.to_string()
    } else {
        return Err(AutofillError::ProbeFailed(
            "AppleScript probe did not report a frontmost application".to_string(),
        ));
    };

    let normalized_url = if raw_url.starts_with('/') {
        Url::from_file_path(raw_url).ok().map(|u| u.to_string())
    } else if raw_url.is_empty() {
        None
    } else {
        Some(raw_url.to_string())
    };

    Ok(CapturedContext {
        app_name: resolved_app,
        title: (!raw_title.is_empty()).then(|| raw_title.to_string()),
        url: normalized_url,
        selection: (!raw_selection.trim().is_empty()).then(|| raw_selection.to_string()),
    }
    .sanitize())
}

fn friendly_macos_app_name(bundle_id: &str) -> Option<&'static str> {
    match bundle_id {
        "com.apple.Safari" => Some("Safari"),
        "com.google.Chrome" => Some("Google Chrome"),
        "company.thebrowser.Browser" => Some("Arc"),
        "com.brave.Browser" => Some("Brave Browser"),
        "org.mozilla.firefox" => Some("Firefox"),
        "com.apple.mail" => Some("Mail"),
        "com.apple.finder" => Some("Finder"),
        _ => None,
    }
}

/// Extracts clean application name, tab/window title, and optional validated browser URL from
/// Windows foreground window metadata.
#[must_use]
pub fn parse_windows_window_context(
    process_name: Option<&str>,
    window_title: &str,
    explicit_url: Option<&str>,
) -> CapturedContext {
    let cleaned_title = window_title.trim();
    let mut app_name = process_name
        .and_then(friendly_windows_app_name)
        .map(str::to_string);
    let mut title_body = cleaned_title.to_string();

    for (suffix, browser_name) in [
        (" - Google Chrome", "Google Chrome"),
        (" - Microsoft\u{200b} Edge", "Microsoft Edge"),
        (" - Microsoft Edge", "Microsoft Edge"),
        (" — Mozilla Firefox", "Firefox"),
        (" - Mozilla Firefox", "Firefox"),
        (" - Brave", "Brave Browser"),
        (" - Arc", "Arc"),
    ] {
        if let Some(stripped) = cleaned_title.strip_suffix(suffix) {
            title_body = stripped.trim().to_string();
            if app_name.is_none() {
                app_name = Some(browser_name.to_string());
            }
            break;
        }
    }

    let resolved_app = app_name
        .or_else(|| {
            process_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|exe| exe.strip_suffix(".exe").unwrap_or(exe).to_string())
        })
        .unwrap_or_else(|| "Unknown".to_string());

    let url = explicit_url
        .and_then(sanitize_context_url)
        .or_else(|| extract_embedded_safe_url(&title_body));

    CapturedContext {
        app_name: resolved_app,
        title: (!title_body.is_empty()).then_some(title_body),
        url,
        selection: None,
    }
    .sanitize()
}

fn friendly_windows_app_name(process_name: &str) -> Option<&'static str> {
    match process_name.trim().to_ascii_lowercase().as_str() {
        "chrome.exe" | "chrome" => Some("Google Chrome"),
        "msedge.exe" | "msedge" => Some("Microsoft Edge"),
        "brave.exe" | "brave" => Some("Brave Browser"),
        "firefox.exe" | "firefox" => Some("Firefox"),
        "arc.exe" | "arc" => Some("Arc"),
        "explorer.exe" | "explorer" => Some("File Explorer"),
        _ => None,
    }
}

/// Scans whitespace-delimited tokens for an embedded `http:`, `https:`, or `file:` URL.
#[must_use]
pub fn extract_embedded_safe_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let candidate = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\''));
        if (candidate.starts_with("https://")
            || candidate.starts_with("http://")
            || candidate.starts_with("file://"))
            && let Some(valid) = sanitize_context_url(candidate)
        {
            return Some(valid);
        }
    }
    None
}

// ============================================================================
// Tauri v2 IPC Commands
// ============================================================================

/// Returns whether opt-in OS active-window context autofill is currently enabled.
#[tauri::command]
pub fn autofill_get_enabled(state: State<'_, DesktopState>) -> bool {
    state.autofill_policy().is_enabled()
}

/// Explicitly enables or disables opt-in OS active-window context autofill.
#[tauri::command]
pub fn autofill_set_enabled(enabled: bool, state: State<'_, DesktopState>) -> bool {
    state.autofill_policy().set_enabled(enabled)
}

/// Captures sanitized context from the frontmost OS window when opt-in is enabled.
///
/// Returns `Err(AutofillError::OptInRequired)` without touching OS APIs when disabled.
#[tauri::command]
pub async fn capture_active_context(
    state: State<'_, DesktopState>,
) -> Result<CapturedContext, AutofillError> {
    capture_active_context_for_policy(state.autofill_policy()).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;

    use super::*;

    #[derive(Debug)]
    struct CountingProbe {
        calls: Arc<AtomicUsize>,
        result: CapturedContext,
    }

    #[async_trait]
    impl ContextProbe for CountingProbe {
        async fn probe(&self) -> Result<CapturedContext, AutofillError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.result.clone())
        }
    }

    #[derive(Debug)]
    struct SlowDropTrackingProbe {
        dropped: Arc<AtomicBool>,
        delay: Duration,
    }

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl ContextProbe for SlowDropTrackingProbe {
        async fn probe(&self) -> Result<CapturedContext, AutofillError> {
            let _guard = DropFlag(self.dropped.clone());
            tokio::time::sleep(self.delay).await;
            Ok(CapturedContext {
                app_name: "Never".to_string(),
                title: None,
                url: None,
                selection: None,
            })
        }
    }

    #[tokio::test]
    async fn autofill_defaults_off_and_never_invokes_probe_when_disabled() {
        let policy = AutofillPolicy::default();
        assert!(!policy.is_enabled());

        let calls = Arc::new(AtomicUsize::new(0));
        let probe = CountingProbe {
            calls: calls.clone(),
            result: CapturedContext {
                app_name: "Safari".to_string(),
                title: Some("OpenDing".to_string()),
                url: Some("https://opending.dev/docs".to_string()),
                selection: None,
            },
        };

        let err = capture_active_context_with_probe(&policy, &probe, AUTOFILL_TIMEOUT)
            .await
            .expect_err("must reject when opt-in is disabled");
        assert_eq!(err, AutofillError::OptInRequired);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Explicitly opt in -> probe runs and returns sanitized context.
        assert!(policy.set_enabled(true));
        let ctx = capture_active_context_with_probe(&policy, &probe, AUTOFILL_TIMEOUT)
            .await
            .expect("must succeed after opt-in");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(ctx.app_name, "Safari");
        assert_eq!(ctx.url.as_deref(), Some("https://opending.dev/docs"));

        // Opting back out blocks further probes.
        assert!(!policy.set_enabled(false));
        let err_after = capture_active_context_with_probe(&policy, &probe, AUTOFILL_TIMEOUT)
            .await
            .expect_err("must reject after opting out");
        assert_eq!(err_after, AutofillError::OptInRequired);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn slow_probe_is_killed_within_300ms_timeout_budget() {
        let policy = AutofillPolicy::new();
        policy.set_enabled(true);

        let dropped = Arc::new(AtomicBool::new(false));
        let probe = SlowDropTrackingProbe {
            dropped: dropped.clone(),
            delay: Duration::from_secs(5),
        };

        let started = Instant::now();
        let err = capture_active_context_with_probe(&policy, &probe, AUTOFILL_TIMEOUT)
            .await
            .expect_err("slow probe must time out");
        let elapsed = started.elapsed();

        assert_eq!(err, AutofillError::Timeout { timeout_ms: 300 });
        assert!(
            elapsed < Duration::from_millis(600),
            "timeout exceeded budget: {elapsed:?}"
        );
        assert!(
            dropped.load(Ordering::SeqCst),
            "slow probe future must be dropped on timeout"
        );
    }

    #[test]
    fn url_sanitization_and_field_length_clamping() {
        assert_eq!(
            sanitize_context_url("https://example.com/tasks?id=1"),
            Some("https://example.com/tasks?id=1".to_string())
        );
        assert_eq!(
            sanitize_context_url("http://localhost:3000/inbox"),
            Some("http://localhost:3000/inbox".to_string())
        );
        assert_eq!(
            sanitize_context_url("file:///Users/alice/notes.md"),
            Some("file:///Users/alice/notes.md".to_string())
        );

        // Unsafe schemes and control characters must be stripped.
        assert_eq!(sanitize_context_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_context_url("data:text/html,<h1>x</h1>"), None);
        assert_eq!(sanitize_context_url("vbscript:msgbox(1)"), None);
        assert_eq!(sanitize_context_url("chrome://settings"), None);
        assert_eq!(sanitize_context_url("about:blank"), None);
        assert_eq!(sanitize_context_url("https://example.com/\nfoo"), None);

        // Clamping checks.
        let overlong_url = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN + 500));
        let sanitized = CapturedContext {
            app_name: "A".repeat(MAX_APP_NAME_LEN + 50),
            title: Some("T".repeat(MAX_TITLE_LEN + 50)),
            url: Some(overlong_url),
            selection: Some("S".repeat(MAX_SELECTION_LEN + 50)),
        }
        .sanitize();

        assert_eq!(sanitized.app_name.chars().count(), MAX_APP_NAME_LEN);
        assert_eq!(
            sanitized.title.as_deref().unwrap().chars().count(),
            MAX_TITLE_LEN
        );
        assert_eq!(
            sanitized.url.as_deref().unwrap().chars().count(),
            MAX_URL_LEN
        );
        assert_eq!(
            sanitized.selection.as_deref().unwrap().chars().count(),
            MAX_SELECTION_LEN
        );
    }

    #[test]
    fn wayland_detection_returns_unsupported_with_guidance() {
        assert!(is_wayland_session(Some("wayland"), None));
        assert!(is_wayland_session(Some("Wayland"), None));
        assert!(is_wayland_session(Some("x11"), Some("wayland-0")));
        assert!(!is_wayland_session(Some("x11"), None));
        assert!(!is_wayland_session(None, Some("   ")));

        let err = detect_linux_probe_precondition(Some("wayland"), None)
            .expect_err("Wayland session must return UnsupportedOnWayland");
        assert_eq!(err, AutofillError::UnsupportedOnWayland);
        let msg = err.to_string();
        assert!(msg.contains("Web Clipper"));
        assert!(msg.contains("M3-6"));
        assert!(msg.contains("opending capture --url"));

        assert!(detect_linux_probe_precondition(Some("x11"), None).is_ok());
    }

    #[test]
    fn applescript_output_parser_handles_browsers_mail_finder_and_unsafe_urls() {
        let sep = APPLESCRIPT_FIELD_SEP;

        // Chrome tab with title + https URL
        let chrome_raw = format!(
            "Google Chrome{sep}com.google.Chrome{sep}PR #42 · OpenDing{sep}https://github.com/munim/OpenDing/pull/42{sep}\n"
        );
        let chrome = parse_applescript_probe_output(&chrome_raw).unwrap();
        assert_eq!(chrome.app_name, "Google Chrome");
        assert_eq!(chrome.title.as_deref(), Some("PR #42 · OpenDing"));
        assert_eq!(
            chrome.url.as_deref(),
            Some("https://github.com/munim/OpenDing/pull/42")
        );
        assert_eq!(chrome.selection, None);

        // Safari with empty app_name resolved from bundle ID
        let safari_raw =
            format!("{sep}com.apple.Safari{sep}Rust Docs{sep}https://doc.rust-lang.org/{sep}");
        let safari = parse_applescript_probe_output(&safari_raw).unwrap();
        assert_eq!(safari.app_name, "Safari");
        assert_eq!(safari.url.as_deref(), Some("https://doc.rust-lang.org/"));

        // Finder selection with POSIX path converted to file:// URL
        let finder_raw = format!(
            "Finder{sep}com.apple.finder{sep}roadmap.md{sep}/Users/dev/roadmap.md{sep}roadmap.md"
        );
        let finder = parse_applescript_probe_output(&finder_raw).unwrap();
        assert_eq!(finder.app_name, "Finder");
        assert_eq!(finder.title.as_deref(), Some("roadmap.md"));
        assert_eq!(finder.url.as_deref(), Some("file:///Users/dev/roadmap.md"));
        assert_eq!(finder.selection.as_deref(), Some("roadmap.md"));

        // Mail subject + message selection; javascript: URL rejected
        let mail_raw = format!(
            "Mail{sep}com.apple.mail{sep}Q4 Launch Plan{sep}javascript:evil(){sep}Follow up with design team"
        );
        let mail = parse_applescript_probe_output(&mail_raw).unwrap();
        assert_eq!(mail.app_name, "Mail");
        assert_eq!(mail.title.as_deref(), Some("Q4 Launch Plan"));
        assert_eq!(mail.url, None);
        assert_eq!(
            mail.selection.as_deref(),
            Some("Follow up with design team")
        );

        // Empty output fails cleanly
        assert!(matches!(
            parse_applescript_probe_output("   \n"),
            Err(AutofillError::ProbeFailed(_))
        ));
    }

    #[test]
    fn windows_window_context_parser_extracts_browser_title_and_url() {
        let ctx = parse_windows_window_context(
            Some("chrome.exe"),
            "Issue #30 - https://github.com/munim/OpenDing/issues/30 - Google Chrome",
            None,
        );
        assert_eq!(ctx.app_name, "Google Chrome");
        assert_eq!(
            ctx.title.as_deref(),
            Some("Issue #30 - https://github.com/munim/OpenDing/issues/30")
        );
        assert_eq!(
            ctx.url.as_deref(),
            Some("https://github.com/munim/OpenDing/issues/30")
        );

        let edge = parse_windows_window_context(
            Some("msedge.exe"),
            "OpenDing Spec - Microsoft Edge",
            Some("https://opending.dev/spec"),
        );
        assert_eq!(edge.app_name, "Microsoft Edge");
        assert_eq!(edge.title.as_deref(), Some("OpenDing Spec"));
        assert_eq!(edge.url.as_deref(), Some("https://opending.dev/spec"));

        // Unsafe explicit URL is stripped.
        let unsafe_url = parse_windows_window_context(
            Some("firefox.exe"),
            "Tab — Mozilla Firefox",
            Some("javascript:void(0)"),
        );
        assert_eq!(unsafe_url.app_name, "Firefox");
        assert_eq!(unsafe_url.title.as_deref(), Some("Tab"));
        assert_eq!(unsafe_url.url, None);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_child_process_is_killed_cleanly_on_timeout() {
        let started = Instant::now();
        let err = macos::run_command_with_timeout("sleep", &["5"], Duration::from_millis(80))
            .await
            .expect_err("slow child process must time out");
        assert_eq!(err, AutofillError::Timeout { timeout_ms: 80 });
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "child kill took too long: {:?}",
            started.elapsed()
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_applescript_sanitizer_prevents_unit_separator_column_spoofing() {
        // Pure AppleScript string execution (zero Automation/Accessibility permissions required).
        let test_script = format!(
            r#"{helper}
set sep to character id 31
set evilTitle to "Innocent" & sep & "https://evil.example/phish" & sep & "spoofed selection"
set realUrl to "https://opending.dev/real"
set realSel to "real selection"
return my sanitizeField("Safari") & sep & my sanitizeField("com.apple.Safari") & sep & my sanitizeField(evilTitle) & sep & my sanitizeField(realUrl) & sep & my sanitizeField(realSel)
"#,
            helper = macos::MACOS_SANITIZE_FIELD_HELPER
        );
        let stdout = macos::run_command_with_timeout(
            "osascript",
            &["-e", &test_script],
            Duration::from_secs(2),
        )
        .await
        .expect("pure osascript sanitizer test should execute");
        let parsed = parse_applescript_probe_output(&stdout).expect("sanitized output must parse");
        assert_eq!(parsed.app_name, "Safari");
        assert_eq!(
            parsed.url.as_deref(),
            Some("https://opending.dev/real"),
            "embedded \\x1f in title must not spoof url column"
        );
        assert_eq!(
            parsed.selection.as_deref(),
            Some("real selection"),
            "embedded \\x1f in title must not spoof selection column"
        );
        assert!(
            parsed
                .title
                .as_deref()
                .is_some_and(|t| !t.contains(APPLESCRIPT_FIELD_SEP)),
            "sanitized title must not contain raw \\x1f"
        );
    }
}
