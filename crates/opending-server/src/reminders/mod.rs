//! Authoritative reminder scheduler, IANA TZ/DST fire-time computation, durable at-most-once
//! delivery tracking, multi-channel notification dispatch (WS, Web Push VAPID/RFC 8291, ntfy,
//! Gotify, Apprise), SSRF protection, and `/api/v1/notifications/*` HTTP routes.

pub mod channels;
pub mod routes;
pub mod scheduler;
pub mod store;
pub mod tz;

#[cfg(test)]
mod tests;

pub use channels::ssrf::{ALLOW_PRIVATE_WEBHOOKS_ENV, SsrfError, SsrfPolicy, SsrfSafeResolver};
pub use channels::web_push::{WebPushDeliveryResult, WebPushError};
pub use channels::ws::{ReminderClearReason, ReminderWsEvent, ReminderWsSubscription, WsChannel};
pub use channels::{ExternalChannelResult, HttpDeliveryConfig, NotificationPayload};
pub use routes::{
    CreateChannelRequest, DeleteChannelResponse, ListChannelsResponse, SnoozeReminderRequest,
    SubscribeWebPushRequest, SubscribeWebPushResponse, TestNotificationRequest,
    UnsubscribeWebPushRequest, UnsubscribeWebPushResponse, VapidPublicKeyResponse, WebPushKeysDto,
    reminders_router,
};
pub use scheduler::{
    DEFAULT_POLL_INTERVAL, DismissResult, DispatchReport, POLL_INTERVAL_SECS_ENV, PollReport,
    ReminderConfig, ReminderError, ReminderService, SnoozeResult,
};
pub use store::{
    NotificationChannelKind, NotificationChannelRecord, NotificationChannelSummary,
    PushSubscriptionRecord, REMINDERS_DB_PATH_ENV, ReminderStore, ReminderStoreError,
    VAPID_PRIVATE_KEY_ENV, VAPID_SUBJECT_ENV, VapidKeypair,
};
pub use tz::{SnoozePreset, TzError, compute_fire_at_utc, compute_snooze_until, resolve_timezone};
