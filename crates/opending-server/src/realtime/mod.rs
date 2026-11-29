//! Real-time pub/sub fan-out hub, WebSocket endpoint, and SSE fallback transport.

pub mod hub;
pub mod routes;

#[cfg(test)]
mod tests;

pub use hub::{
    DEFAULT_BROADCAST_CAPACITY, DEFAULT_HEARTBEAT_INTERVAL,
    DEFAULT_PRESENCE_MIN_HEARTBEAT_INTERVAL, DEFAULT_PRESENCE_TTL,
    DEFAULT_PRESENCE_USER_RATE_LIMIT_PER_SEC, EditingPresenceRecord, LiveDeltaEvent,
    MAX_PRESENCE_CLIENT_ID_LEN, MAX_PRESENCE_CLIENT_SEQ_PER_USER, MAX_PRESENCE_FIELD_LEN,
    MAX_PRESENCE_LEASES_PER_USER, MAX_PRESENCE_LEASES_PER_USER_ENTITY, PresenceEntityKind,
    PresenceUpsertOutcome, RealtimeConfig, RealtimeHub, ScopeSubscription, UserEventStream,
    is_op_visible_to_user, is_personal_plan_action, personal_plan_owner,
};
pub use routes::{PresenceHttpAction, PresenceHttpRequest, RealtimeQuery, realtime_router};
