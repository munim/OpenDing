//! Self-hosted / public `ntfy` HTTP notification delivery channel.

use reqwest::Client;

use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::reminders::channels::{
    ExternalChannelResult, HttpDeliveryConfig, NotificationPayload, send_with_retries,
};
use crate::reminders::store::NotificationChannelRecord;

/// Dispatches `payload` to an `ntfy` topic endpoint with SSRF validation and bounded retries.
pub async fn send_ntfy(
    client: &Client,
    ssrf: &SsrfPolicy,
    delivery_cfg: HttpDeliveryConfig,
    channel: &NotificationChannelRecord,
    payload: &NotificationPayload,
) -> ExternalChannelResult {
    let url = match ssrf.validate_url(&channel.url).await {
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

    let priority = channel.priority.unwrap_or(3).clamp(1, 5).to_string();
    let auth_header = channel
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|tok| {
            if tok.starts_with("Bearer ") || tok.starts_with("Basic ") {
                tok.to_string()
            } else {
                format!("Bearer {tok}")
            }
        });

    let (ok, status_code, attempts, error) = send_with_retries(delivery_cfg, || {
        let mut req = client
            .post(url.as_str())
            .header("Title", &payload.title)
            .header("Priority", &priority)
            .header("Tags", "bell");
        if !payload.url.is_empty() {
            req = req.header("Click", &payload.url);
        }
        if let Some(auth) = &auth_header {
            req = req.header("Authorization", auth);
        }
        req.body(payload.body.clone())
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
