//! macOS opt-in active-window context probe via bounded `osascript` AppleScript execution.
//!
//! Only invoked after explicit user opt-in. Uses `kill_on_drop(true)` and an explicit child kill
//! on timeout so a stalled Automation prompt or unresponsive application never blocks Quick Entry
//! past [`crate::autofill::AUTOFILL_TIMEOUT`].

use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::autofill::{AutofillError, CapturedContext, parse_applescript_probe_output};

/// AppleScript helper that strips embedded ASCII `0x1F` (`\x1f`) delimiters from untrusted
/// window/tab/subject strings before joining fields so no column shifting or URL spoofing can occur.
pub(crate) const MACOS_SANITIZE_FIELD_HELPER: &str = r#"
on sanitizeField(rawVal)
    set sepChar to character id 31
    set txt to ""
    try
        set txt to rawVal as text
    on error
        return ""
    end try
    if txt contains sepChar then
        set prevDelims to AppleScript's text item delimiters
        try
            set AppleScript's text item delimiters to sepChar
            set parts to text items of txt
            set AppleScript's text item delimiters to " "
            set txt to parts as text
        end try
        set AppleScript's text item delimiters to prevDelims
    end if
    return txt
end sanitizeField
"#;

/// Targeted AppleScript body probing frontmost application, active browser tab URL/title (Safari,
/// Google Chrome, Arc, Brave Browser, Firefox), Mail subject, or Finder selection.
///
/// Outputs 5 fields delimited by ASCII Unit Separator (`character id 31`):
/// `app_name`, `bundle_id`, `title`, `url`, `selection`.
const MACOS_CONTEXT_SCRIPT_BODY: &str = r#"
set sep to character id 31
set appName to ""
set bundleId to ""
set itemTitle to ""
set itemUrl to ""
set itemSel to ""

tell application "System Events"
    set frontProc to first application process whose frontmost is true
    set appName to name of frontProc
    try
        set bundleId to bundle identifier of frontProc
    end try
    try
        set itemTitle to name of front window of frontProc
    end try
end tell

if bundleId is "com.apple.Safari" then
    try
        tell application id "com.apple.Safari"
            if (count of documents) > 0 then
                set itemTitle to name of front document
                set itemUrl to URL of front document
            end if
        end tell
    end try
else if bundleId is "com.google.Chrome" then
    try
        tell application id "com.google.Chrome"
            if (count of windows) > 0 then
                set activeTab to active tab of front window
                set itemTitle to title of activeTab
                set itemUrl to URL of activeTab
            end if
        end tell
    end try
else if bundleId is "company.thebrowser.Browser" then
    try
        tell application id "company.thebrowser.Browser"
            if (count of windows) > 0 then
                set activeTab to active tab of front window
                set itemTitle to title of activeTab
                set itemUrl to URL of activeTab
            end if
        end tell
    end try
else if bundleId is "com.brave.Browser" then
    try
        tell application id "com.brave.Browser"
            if (count of windows) > 0 then
                set activeTab to active tab of front window
                set itemTitle to title of activeTab
                set itemUrl to URL of activeTab
            end if
        end tell
    end try
else if bundleId is "org.mozilla.firefox" then
    try
        tell application id "org.mozilla.firefox"
            if (count of windows) > 0 then
                set itemTitle to name of front window
            end if
        end tell
    end try
else if bundleId is "com.apple.mail" then
    try
        tell application id "com.apple.mail"
            set selectedMsgs to selection
            if (count of selectedMsgs) > 0 then
                set msg to item 1 of selectedMsgs
                set itemTitle to subject of msg
                try
                    set itemSel to sender of msg
                end try
            end if
        end tell
    end try
else if bundleId is "com.apple.finder" then
    try
        tell application id "com.apple.finder"
            set selectedItems to selection
            if (count of selectedItems) > 0 then
                set firstItem to item 1 of selectedItems
                set itemTitle to name of firstItem
                set itemSel to name of firstItem
                try
                    set itemUrl to URL of firstItem
                on error
                    set itemUrl to POSIX path of (firstItem as alias)
                end try
            end if
        end tell
    end try
end if

return my sanitizeField(appName) & sep & my sanitizeField(bundleId) & sep & my sanitizeField(itemTitle) & sep & my sanitizeField(itemUrl) & sep & my sanitizeField(itemSel)
"#;

/// Probes the frontmost macOS application via `osascript`, killing the child strictly on timeout.
pub async fn probe_active_context(timeout: Duration) -> Result<CapturedContext, AutofillError> {
    let script = format!("{MACOS_SANITIZE_FIELD_HELPER}\n{MACOS_CONTEXT_SCRIPT_BODY}");
    let stdout = run_command_with_timeout("osascript", &["-e", &script], timeout).await?;
    parse_applescript_probe_output(&stdout)
}

/// Runs a subprocess with `kill_on_drop(true)` and terminates it strictly if `timeout` elapses.
pub(crate) async fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, AutofillError> {
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| AutofillError::ProbeFailed(format!("failed to spawn {program}: {err}")))?;

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let detail = if stderr.is_empty() {
                    format!("{program} exited with status {}", output.status)
                } else {
                    stderr
                };
                return Err(AutofillError::ProbeFailed(detail));
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(Err(err)) => Err(AutofillError::ProbeFailed(format!(
            "failed to read {program} output: {err}"
        ))),
        Err(_) => {
            // `child` was moved into `wait_with_output()` and dropped with `kill_on_drop(true)`,
            // which immediately sends SIGKILL to the timed-out subprocess.
            Err(AutofillError::Timeout { timeout_ms })
        }
    }
}
