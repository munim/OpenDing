//! Notification delivery channels (WS, Web Push VAPID/RFC 8291, ntfy, Gotify, Apprise)
//! and SSRF protection policy.

pub mod apprise;
pub mod gotify;
pub mod ntfy;
pub mod ssrf;
pub mod web_push;
pub mod ws;

use std::sync::Arc;
use std::time::Duration;

use opending_core::{ReminderId, TaskId, Timestamp};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::reminders::channels::ssrf::{SsrfPolicy, SsrfSafeResolver};
use crate::reminders::store::NotificationChannelKind;

/// Default per-request outbound HTTP timeout for notification channels.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// Default maximum retry attempts after an initial transient failure.
pub const DEFAULT_MAX_RETRIES: u32 = 2;

/// Default base backoff delay before the first retry.
pub const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_millis(150);

/// Structured reminder notification payload shared across delivery channels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPayload {
    /// Reminder identifier (nil UUID for test notifications).
    pub reminder_id: ReminderId,
    /// Task identifier (nil UUID for test notifications).
    pub task_id: TaskId,
    /// Primary notification title.
    pub title: String,
    /// Human-readable notification body.
    pub body: String,
    /// Deep-link URL to open the task in OpenDing.
    pub url: String,
    /// Exact UTC fire timestamp (epoch ms).
    pub fire_at_utc_ms: Timestamp,
    /// IANA timezone associated with the reminder.
    pub timezone: String,
}

/// Retry and timeout tuning for outbound HTTP delivery channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpDeliveryConfig {
    /// Per-attempt request timeout.
    pub timeout: Duration,
    /// Number of retry attempts on transient network / 5xx / 429 failures.
    pub max_retries: u32,
    /// Base exponential backoff delay between retries.
    pub retry_base_delay: Duration,
}

impl Default for HttpDeliveryConfig {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_HTTP_TIMEOUT,
            max_retries: DEFAULT_MAX_RETRIES,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
        }
    }
}

/// Outcome of delivering a notification to a single external channel (`ntfy`, `Gotify`, `Apprise`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalChannelResult {
    /// Channel identifier.
    pub channel_id: Uuid,
    /// Channel kind (`ntfy`, `gotify`, `apprise`).
    pub kind: NotificationChannelKind,
    /// Channel display name.
    pub name: String,
    /// `true` if delivery succeeded (HTTP 2xx).
    pub ok: bool,
    /// HTTP status code if a response was received.
    pub status_code: Option<u16>,
    /// Number of attempts made (including initial try).
    pub attempts: u32,
    /// Optional error message on failure.
    pub error: Option<String>,
}

/// Builds a hardened non-redirecting [`reqwest::Client`] pinned to [`SsrfSafeResolver`]
/// so DNS resolution is validated at connect time (eliminating DNS rebinding TOCTOU).
#[must_use]
pub fn build_http_client(timeout: Duration, ssrf_policy: SsrfPolicy) -> Client {
    Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(SsrfSafeResolver::new(ssrf_policy)))
        .user_agent(concat!("OpenDing/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_else(|_| Client::new())
}

/// Returns `true` for HTTP status codes eligible for bounded retry.
#[must_use]
pub const fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    let code = status.as_u16();
    code >= 500 || code == 429 || code == 408
}

/// Executes an outbound HTTP request builder closure with bounded retries and exponential backoff.
pub(crate) async fn send_with_retries<F>(
    config: HttpDeliveryConfig,
    mut build_request: F,
) -> (bool, Option<u16>, u32, Option<String>)
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    let total_attempts = config.max_retries.saturating_add(1);
    let mut last_status = None;
    let mut last_err = None;

    for attempt in 1..=total_attempts {
        match build_request().timeout(config.timeout).send().await {
            Ok(resp) => {
                let status = resp.status();
                last_status = Some(status.as_u16());
                if status.is_success() {
                    return (true, Some(status.as_u16()), attempt, None);
                }
                let body_preview = resp.text().await.unwrap_or_default();
                let trimmed = body_preview.trim();
                let msg = if trimmed.is_empty() {
                    format!("HTTP {}", status.as_u16())
                } else {
                    let snippet: String = trimmed.chars().take(160).collect();
                    format!("HTTP {}: {snippet}", status.as_u16())
                };
                last_err = Some(msg);
                if !is_retryable_status(status) || attempt == total_attempts {
                    return (false, last_status, attempt, last_err);
                }
            }
            Err(err) => {
                last_err = Some(err.to_string());
                if attempt == total_attempts {
                    return (false, last_status, attempt, last_err);
                }
            }
        }

        let shift = (attempt - 1).min(5);
        let delay = config.retry_base_delay.saturating_mul(1u32 << shift);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }

    (false, last_status, total_attempts, last_err)
}
