//! Linux active-window context probe with clean Wayland detection and X11 fallback.
//!
//! Wayland sessions intentionally forbid global window inspection by unprivileged clients; when
//! `XDG_SESSION_TYPE=wayland` or `WAYLAND_DISPLAY` is set, this adapter returns
//! [`AutofillError::UnsupportedOnWayland`] immediately with guidance to use the Cross-Browser
//! Web Clipper (`M3-6`) or `opending capture --url`.

use std::env;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::autofill::{
    AutofillError, CapturedContext, detect_linux_probe_precondition, extract_embedded_safe_url,
};

/// Probes the active Linux window, immediately returning [`AutofillError::UnsupportedOnWayland`]
/// on Wayland sessions.
pub async fn probe_active_context(timeout: Duration) -> Result<CapturedContext, AutofillError> {
    let xdg_session = env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = env::var("WAYLAND_DISPLAY").ok();
    detect_linux_probe_precondition(xdg_session.as_deref(), wayland_display.as_deref())?;

    let has_x11 = env::var("DISPLAY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    if !has_x11 {
        return Err(AutofillError::UnsupportedPlatform(
            "no active X11 DISPLAY detected; use the Cross-Browser Web Clipper (M3-6) or `opending capture --url`"
                .to_string(),
        ));
    }

    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let child = Command::new("xdotool")
        .args(["getactivewindow", "getwindowname"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| {
            AutofillError::UnsupportedPlatform(format!(
                "X11 active-window probe requires `xdotool`: {err}"
            ))
        })?;

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(AutofillError::ProbeFailed(if stderr.is_empty() {
                    format!("xdotool exited with status {}", output.status)
                } else {
                    stderr
                }));
            }
            let title = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if title.is_empty() {
                return Err(AutofillError::ProbeFailed(
                    "active X11 window has no title".to_string(),
                ));
            }
            let url = extract_embedded_safe_url(&title);
            Ok(CapturedContext {
                app_name: "X11".to_string(),
                title: Some(title),
                url,
                selection: None,
            }
            .sanitize())
        }
        Ok(Err(err)) => Err(AutofillError::ProbeFailed(format!(
            "failed to read xdotool output: {err}"
        ))),
        Err(_) => Err(AutofillError::Timeout { timeout_ms }),
    }
}
