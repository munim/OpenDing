//! Windows opt-in active-window context probe via Win32 (`GetForegroundWindow` / `GetWindowTextW`).
//!
//! Strictly bounded by [`crate::autofill::AUTOFILL_TIMEOUT`] via `tokio::time::timeout`.

use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

use crate::autofill::{AutofillError, CapturedContext, parse_windows_window_context};

/// Probes the active Win32 foreground window within `timeout`.
pub async fn probe_active_context(timeout: Duration) -> Result<CapturedContext, AutofillError> {
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    match tokio::time::timeout(timeout, tokio::task::spawn_blocking(probe_foreground_sync)).await {
        Ok(Ok(result)) => result,
        Ok(Err(err)) => Err(AutofillError::ProbeFailed(format!(
            "Windows foreground probe task failed: {err}"
        ))),
        Err(_) => Err(AutofillError::Timeout { timeout_ms }),
    }
}

fn probe_foreground_sync() -> Result<CapturedContext, AutofillError> {
    // SAFETY: Win32 foreground window queries are read-only and operate on caller-owned buffers.
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.is_null() {
            return Err(AutofillError::ProbeFailed(
                "no active foreground window".to_string(),
            ));
        }

        let title = read_window_title(hwnd);
        let process_name = read_process_name(hwnd);
        if title.is_empty() && process_name.is_none() {
            return Err(AutofillError::ProbeFailed(
                "foreground window returned empty metadata".to_string(),
            ));
        }

        Ok(parse_windows_window_context(
            process_name.as_deref(),
            &title,
            None,
        ))
    }
}

unsafe fn read_window_title(hwnd: HWND) -> String {
    // SAFETY: Caller supplies a non-null `HWND`.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let buf_len = usize::try_from(len).unwrap_or(0).saturating_add(1);
    let mut buf = vec![0u16; buf_len];
    let written = unsafe {
        GetWindowTextW(
            hwnd,
            buf.as_mut_ptr(),
            i32::try_from(buf.len()).unwrap_or(i32::MAX),
        )
    };
    if written <= 0 {
        return String::new();
    }
    let slice_len = usize::try_from(written).unwrap_or(0).min(buf.len());
    String::from_utf16_lossy(&buf[..slice_len])
}

unsafe fn read_process_name(hwnd: HWND) -> Option<String> {
    let mut pid: u32 = 0;
    // SAFETY: Caller supplies a non-null `HWND` and valid stack pointer for `pid`.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return None;
    }

    // SAFETY: Handle is checked for null and closed unconditionally via `CloseHandle`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut buf = vec![0u16; 1024];
    let mut size = u32::try_from(buf.len()).unwrap_or(1024);
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 || size == 0 {
        return None;
    }

    let path_str = String::from_utf16_lossy(&buf[..usize::try_from(size).unwrap_or(0)]);
    Path::new(&path_str)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
}
