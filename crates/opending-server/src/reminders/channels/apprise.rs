//! Self-hosted `Apprise` API HTTP notification delivery channel.

use reqwest::Client;
use serde::Serialize;

use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::reminders::channels::{
    ExternalChannelResult, HttpDeliveryConfig, NotificationPayload, send_with_retries,
};
use crate::reminders::store::NotificationChannelRecord;

#[derive(Debug, Serialize)]
struct ApprisePayload<'a> {
    title: &'a str,
    body: &'a str,
    #[serde(rename = "type")]
    notify_type: &'a str,
}

/// Dispatches `payload` to an Apprise API endpoint with SSRF validation and bounded retries.
pub async fn send_apprise(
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

    let body = ApprisePayload {
        title: &payload.title,
        body: &payload.body,
        notify_type: "info",
    };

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
        let mut req = client.post(url.as_str()).json(&body);
        if let Some(auth) = &auth_header {
            req = req.header("Authorization", auth);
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
