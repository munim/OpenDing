//! Self-hosted `Gotify` HTTP notification delivery channel.

use reqwest::Client;
use serde::Serialize;

use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::reminders::channels::{
    ExternalChannelResult, HttpDeliveryConfig, NotificationPayload, send_with_retries,
};
use crate::reminders::store::NotificationChannelRecord;

#[derive(Debug, Serialize)]
struct GotifyMessage<'a> {
    title: &'a str,
    message: &'a str,
    priority: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    extras: Option<serde_json::Value>,
}

/// Normalizes a Gotify base URL so messages post to `/message`.
#[must_use]
pub fn normalize_gotify_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.ends_with("/message") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/message")
    }
}

/// Dispatches `payload` to a Gotify server endpoint with `X-Gotify-Key`, SSRF validation,
/// and bounded retries.
pub async fn send_gotify(
    client: &Client,
    ssrf: &SsrfPolicy,
    delivery_cfg: HttpDeliveryConfig,
    channel: &NotificationChannelRecord,
    payload: &NotificationPayload,
) -> ExternalChannelResult {
    let normalized = normalize_gotify_url(&channel.url);
    let url = match ssrf.validate_url(&normalized).await {
        Ok(u) => u,
        Err(err) => {
            return ExternalChannelResult {
                channel_id: channel.id,
                kind: channel.kind,
                name: channel.name.clone(),
                ok: false,
                status_code: None,
                attempts: 0,
                error: Some(err.to_string()),
            };
        }
    };

    let priority = channel.priority.unwrap_or(5).clamp(0, 10);
    let extras = if payload.url.is_empty() {
        None
    } else {
        Some(serde_json::json!({
            "client::notification": {
                "click": { "url": payload.url }
            }
        }))
    };
    let body = GotifyMessage {
        title: &payload.title,
        message: &payload.body,
        priority,
        extras,
    };
    let token = channel
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let (ok, status_code, attempts, error) = send_with_retries(delivery_cfg, || {
        let mut req = client.post(url.as_str()).json(&body);
        if let Some(tok) = &token {
            req = req.header("X-Gotify-Key", tok);
        }
        req
    })
    .await;

    ExternalChannelResult {
        channel_id: channel.id,
        kind: channel.kind,
        name: channel.name.clone(),
        ok,
        status_code,
        attempts,
        error,
    }
}
