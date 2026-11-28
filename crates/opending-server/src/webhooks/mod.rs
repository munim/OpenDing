//! Outbound event webhooks engine: HMAC-SHA256 signing, AES-256-GCM secret encryption at rest,
//! persistent retry queue with exponential backoff, circuit breaker, and management API routes.

pub mod crypto;
pub mod events;
pub mod routes;
pub mod worker;

#[cfg(test)]
mod tests;

pub use crypto::{
    FALLBACK_WEBHOOK_SECRET_KEY_FILENAME, HEADER_DELIVERY_ID, HEADER_EVENT, HEADER_SIGNATURE_256,
    HEADER_TIMESTAMP, MASKED_SECRET_DISPLAY, SECRET_KEY_ENV, SecretCipher, WEBHOOK_SECRET_PREFIX,
    WebhookCryptoError, generate_webhook_secret, sign_payload, verify_signature,
};
pub use events::{
    ALL_WEBHOOK_EVENTS, TEST_PING_EVENT, WebhookEventPayload, WebhookEventType,
    build_share_member_added_event, build_test_ping_event, map_op_to_event,
    validate_subscribed_events,
};
pub use routes::{
    DeleteWebhookResponse, ListDeliveriesQuery, ListDeliveriesResponse, ListWebhooksResponse,
    RedeliverResponse, UpdateWebhookResponse, webhooks_router,
};
pub use worker::{
    CreateWebhookInput, DEFAULT_CIRCUIT_BREAKER_THRESHOLD, DEFAULT_MAX_ATTEMPTS,
    DEFAULT_MAX_CONCURRENCY, DEFAULT_RETRY_BACKOFF_SECS, DEFAULT_WEBHOOK_TIMEOUT,
    DEFAULT_WORKER_POLL_INTERVAL, TestPingResult, UpdateWebhookInput, WebhookConfig,
    WebhookDeliverySummary, WebhookEndpointStatus, WebhookError, WebhookService, WebhookSummary,
    WebhookWithSecret,
};
