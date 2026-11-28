//! Scoped in-memory pub/sub hub (`RealtimeHub`) with automatic channel pruning,
//! deduplicated multi-scope fan-out, and strict `UserTaskPlan` isolation.

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::Stream;
use opending_core::wire::ServerOpRecord;
use opending_core::{DomainAction, OrderContext, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_stream::StreamMap;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use uuid::Uuid;

use crate::sharing::{ResourceType, share_scope_key, user_scope_key};

/// Default per-scope broadcast channel capacity.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 256;

/// Default WebSocket / SSE heartbeat interval (30 seconds).
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// Maximum number of recent event IDs retained per connection for cross-scope deduplication.
const DEDUP_WINDOW_SIZE: usize = 1024;

/// Compact live delta frame pushed over WebSocket (`/api/v1/realtime/ws`) and
/// Server-Sent Events (`/api/v1/realtime/sse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveDeltaEvent {
    /// New server-sequenced operations are available on one of the client's subscribed scopes.
    OpsAvailable {
        /// Highest server sequence number included in this batch.
        latest_seq: u64,
        /// Ordered operation records.
        ops: Vec<ServerOpRecord>,
    },
    /// Access to a shared Area or Project has been revoked for the connected user.
    ScopeRevoked {
        /// Container kind (`area` or `project`).
        resource_type: ResourceType,
        /// Container identifier.
        resource_id: Uuid,
    },
    /// Periodic keep-alive frame with server timestamp.
    Heartbeat {
        /// Authoritative server wall-clock time (UTC epoch ms).
        server_time_ms: Timestamp,
    },
    /// Signals that the live stream lagged behind and the client should catch up via `/sync/pull`.
    ResyncRequired {
        /// Machine-readable reason code (e.g. `"stream_lagged"`).
        reason: String,
    },
}

impl LiveDeltaEvent {
    /// Returns the SSE event name corresponding to this frame variant.
    #[must_use]
    pub const fn event_name(&self) -> &'static str {
        match self {
            Self::OpsAvailable { .. } => "ops_available",
            Self::ScopeRevoked { .. } => "scope_revoked",
            Self::Heartbeat { .. } => "heartbeat",
            Self::ResyncRequired { .. } => "resync_required",
        }
    }
}

/// Runtime configuration for [`RealtimeHub`] and live transport endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealtimeConfig {
    /// Capacity of each per-scope `tokio::sync::broadcast` ring buffer.
    pub channel_capacity: usize,
    /// Interval between heartbeat frames / WebSocket pings / SSE keep-alive comments.
    pub heartbeat_interval: Duration,
}

impl Default for RealtimeConfig {
    fn default() -> Self {
        Self {
            channel_capacity: DEFAULT_BROADCAST_CAPACITY,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
        }
    }
}

#[derive(Debug, Clone)]
struct HubEnvelope {
    event_id: u64,
    event: Arc<LiveDeltaEvent>,
}

#[derive(Debug)]
struct HubInner {
    channels: RwLock<HashMap<String, broadcast::Sender<HubEnvelope>>>,
    next_event_id: AtomicU64,
    config: RealtimeConfig,
    metrics: RwLock<Option<Arc<crate::observability::MetricsRegistry>>>,
}

/// Scoped broadcast pub/sub hub keyed by `user:{id}`, `area:{id}`, and `project:{id}`.
///
/// Empty scope channels are automatically pruned when their last subscriber disconnects
/// or unsubscribes.
#[derive(Debug, Clone)]
pub struct RealtimeHub {
    inner: Arc<HubInner>,
}

impl Default for RealtimeHub {
    fn default() -> Self {
        Self::new(RealtimeConfig::default())
    }
}

impl RealtimeHub {
    /// Creates a new [`RealtimeHub`] with the given [`RealtimeConfig`].
    #[must_use]
    pub fn new(config: RealtimeConfig) -> Self {
        let capacity = config.channel_capacity.max(1);
        let heartbeat_interval = if config.heartbeat_interval.is_zero() {
            DEFAULT_HEARTBEAT_INTERVAL
        } else {
            config.heartbeat_interval
        };
        Self {
            inner: Arc::new(HubInner {
                channels: RwLock::new(HashMap::new()),
                next_event_id: AtomicU64::new(1),
                config: RealtimeConfig {
                    channel_capacity: capacity,
                    heartbeat_interval,
                },
                metrics: RwLock::new(None),
            }),
        }
    }

    /// Attaches a Prometheus [`crate::observability::MetricsRegistry`] to track active WS connections.
    pub fn attach_metrics(&self, metrics: Arc<crate::observability::MetricsRegistry>) {
        let mut guard = self
            .inner
            .metrics
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(metrics);
    }

    /// Returns the attached Prometheus [`crate::observability::MetricsRegistry`], if configured.
    #[must_use]
    pub fn metrics(&self) -> Option<Arc<crate::observability::MetricsRegistry>> {
        self.inner
            .metrics
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Creates a [`RealtimeHub`] with a custom heartbeat interval (useful in tests).
    #[must_use]
    pub fn with_heartbeat_interval(heartbeat_interval: Duration) -> Self {
        Self::new(RealtimeConfig {
            heartbeat_interval,
            ..RealtimeConfig::default()
        })
    }

    /// Returns the configured [`RealtimeConfig`].
    #[must_use]
    pub fn config(&self) -> RealtimeConfig {
        self.inner.config
    }

    /// Returns the configured heartbeat interval.
    #[must_use]
    pub fn heartbeat_interval(&self) -> Duration {
        self.inner.config.heartbeat_interval
    }

    /// Subscribes to a single scope key, creating the broadcast channel on demand.
    ///
    /// Dropping the returned [`ScopeSubscription`] automatically prunes the scope
    /// from the hub if no other subscribers remain.
    #[must_use]
    pub fn subscribe(&self, scope: impl Into<String>) -> ScopeSubscription {
        ScopeSubscription {
            inner: self.subscribe_raw(scope.into()),
        }
    }

    fn subscribe_raw(&self, scope: String) -> RawScopeSubscription {
        let rx = {
            let mut map = self
                .inner
                .channels
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let sender = map
                .entry(scope.clone())
                .or_insert_with(|| broadcast::channel(self.inner.config.channel_capacity).0);
            sender.subscribe()
        };

        RawScopeSubscription {
            stream: BroadcastStream::new(rx),
            _guard: ScopePruneGuard {
                hub: self.clone(),
                scope,
            },
        }
    }

    /// Subscribes a connected user to all provided authorized scope keys with built-in
    /// cross-scope event deduplication, automatic revocation unsubscribe, and
    /// defense-in-depth `UserTaskPlan` isolation.
    #[must_use]
    pub fn subscribe_user_scopes<I, S>(&self, user_id: UserId, scopes: I) -> UserEventStream
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut streams = StreamMap::new();
        for scope in scopes {
            let key = scope.into();
            if !streams.contains_key(&key) {
                let sub = self.subscribe_raw(key.clone());
                streams.insert(key, sub);
            }
        }
        UserEventStream {
            user_id,
            streams,
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
        }
    }

    /// Publishes an event to a single scope key. Returns the number of active receivers notified.
    pub fn publish(&self, scope: &str, event: LiveDeltaEvent) -> usize {
        self.publish_to_scopes(&[scope.to_string()], event)
    }

    /// Publishes an event to one or more scope keys under a single deduplication event ID.
    ///
    /// Enforces the critical security invariant that `UserTaskPlan` operations
    /// (`AssignPersonalPlan` and `ReorderItem` on `OrderContext::PersonalToday`) are NEVER
    /// broadcast over `area:*` or `project:*` channels — they are strictly routed to
    /// `user:{owner_id}`.
    pub fn publish_to_scopes(&self, scopes: &[String], event: LiveDeltaEvent) -> usize {
        if scopes.is_empty() {
            return 0;
        }

        // Enforce strict UserTaskPlan isolation at the hub boundary.
        let filtered_scopes: Vec<String> = match &event {
            LiveDeltaEvent::OpsAvailable { ops, .. }
                if ops
                    .iter()
                    .any(|rec| is_personal_plan_action(&rec.envelope.action)) =>
            {
                let mut allowed_user_scopes = HashSet::new();
                for rec in ops {
                    if let Some(uid) = personal_plan_owner(&rec.envelope.action) {
                        allowed_user_scopes.insert(user_scope_key(uid));
                    }
                }
                scopes
                    .iter()
                    .filter(|scope| allowed_user_scopes.contains(scope.as_str()))
                    .cloned()
                    .collect()
            }
            _ => scopes.to_vec(),
        };

        if filtered_scopes.is_empty() {
            return 0;
        }

        let event_id = self.inner.next_event_id.fetch_add(1, Ordering::Relaxed);
        let envelope = HubEnvelope {
            event_id,
            event: Arc::new(event),
        };

        let mut unique_scopes = HashSet::with_capacity(filtered_scopes.len());
        let mut delivered = 0usize;
        let mut stale_scopes = Vec::new();

        {
            let map = self
                .inner
                .channels
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for scope in &filtered_scopes {
                if !unique_scopes.insert(scope.as_str()) {
                    continue;
                }
                if let Some(sender) = map.get(scope.as_str()) {
                    match sender.send(envelope.clone()) {
                        Ok(count) => delivered += count,
                        Err(_) => stale_scopes.push(scope.clone()),
                    }
                }
            }
        }

        for scope in stale_scopes {
            self.prune_scope_if_empty(&scope);
        }

        delivered
    }

    /// Convenience helper publishing a [`LiveDeltaEvent::ScopeRevoked`] frame strictly
    /// to `user:{user_id}`.
    pub fn publish_scope_revoked(
        &self,
        user_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
    ) -> usize {
        self.publish(
            &user_scope_key(user_id),
            LiveDeltaEvent::ScopeRevoked {
                resource_type,
                resource_id,
            },
        )
    }

    /// Removes a scope channel if it currently has zero active receivers.
    pub fn prune_scope_if_empty(&self, scope: &str) {
        let mut map = self
            .inner
            .channels
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map
            .get(scope)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            map.remove(scope);
        }
    }

    /// Removes all scope channels with zero active receivers.
    pub fn prune_empty_scopes(&self) {
        let mut map = self
            .inner
            .channels
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|_, sender| sender.receiver_count() > 0);
    }

    /// Returns the number of currently tracked active scope channels.
    #[must_use]
    pub fn active_scope_count(&self) -> usize {
        self.inner
            .channels
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Returns the number of active subscribers for `scope`.
    #[must_use]
    pub fn subscriber_count(&self, scope: &str) -> usize {
        self.inner
            .channels
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(scope)
            .map_or(0, broadcast::Sender::receiver_count)
    }
}

#[derive(Debug)]
struct ScopePruneGuard {
    hub: RealtimeHub,
    scope: String,
}

impl Drop for ScopePruneGuard {
    fn drop(&mut self) {
        self.hub.prune_scope_if_empty(&self.scope);
    }
}

struct RawScopeSubscription {
    stream: BroadcastStream<HubEnvelope>,
    _guard: ScopePruneGuard,
}

impl Stream for RawScopeSubscription {
    type Item = Result<HubEnvelope, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.stream).poll_next(cx)
    }
}

/// RAII subscription to a single [`RealtimeHub`] scope.
///
/// Field declaration order guarantees the broadcast receiver is dropped BEFORE
/// [`ScopePruneGuard::drop`] checks `receiver_count() == 0`.
pub struct ScopeSubscription {
    inner: RawScopeSubscription,
}

impl std::fmt::Debug for ScopeSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeSubscription")
            .field("scope", &self.inner._guard.scope)
            .finish()
    }
}

impl ScopeSubscription {
    /// Returns the scope key this subscription listens on.
    #[must_use]
    pub fn scope(&self) -> &str {
        &self.inner._guard.scope
    }
}

impl Stream for ScopeSubscription {
    type Item = Result<LiveDeltaEvent, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner)
            .poll_next(cx)
            .map(|opt| opt.map(|res| res.map(|env| (*env.event).clone())))
    }
}

/// Multi-scope live event stream for a single authenticated connection.
///
/// Deduplicates events broadcast across overlapping scopes, dynamically drops
/// subscriptions upon receiving [`LiveDeltaEvent::ScopeRevoked`], and applies
/// defense-in-depth `UserTaskPlan` user-isolation filtering.
pub struct UserEventStream {
    user_id: UserId,
    streams: StreamMap<String, RawScopeSubscription>,
    seen_ids: HashSet<u64>,
    seen_order: VecDeque<u64>,
}

impl std::fmt::Debug for UserEventStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserEventStream")
            .field("user_id", &self.user_id)
            .field("scope_count", &self.streams.len())
            .finish()
    }
}

impl UserEventStream {
    /// Returns the number of currently subscribed scopes on this connection.
    #[must_use]
    pub fn subscribed_scope_count(&self) -> usize {
        self.streams.len()
    }

    /// Returns `true` if `scope` is currently subscribed on this connection.
    #[must_use]
    pub fn is_subscribed(&self, scope: &str) -> bool {
        self.streams.contains_key(scope)
    }

    fn record_event_id(&mut self, event_id: u64) -> bool {
        if !self.seen_ids.insert(event_id) {
            return false;
        }
        self.seen_order.push_back(event_id);
        if self.seen_order.len() > DEDUP_WINDOW_SIZE
            && let Some(oldest) = self.seen_order.pop_front()
        {
            self.seen_ids.remove(&oldest);
        }
        true
    }

    /// Receives the next deduplicated, user-isolated [`LiveDeltaEvent`].
    pub async fn next_event(&mut self) -> Option<LiveDeltaEvent> {
        use tokio_stream::StreamExt;

        while let Some((_scope, item)) = self.streams.next().await {
            match item {
                Ok(envelope) => {
                    if !self.record_event_id(envelope.event_id) {
                        continue;
                    }
                    match envelope.event.as_ref() {
                        LiveDeltaEvent::ScopeRevoked {
                            resource_type,
                            resource_id,
                        } => {
                            let revoked_key = share_scope_key(resource_type.to_scope(*resource_id));
                            let _ = self.streams.remove(&revoked_key);
                            return Some(LiveDeltaEvent::ScopeRevoked {
                                resource_type: *resource_type,
                                resource_id: *resource_id,
                            });
                        }
                        LiveDeltaEvent::OpsAvailable { latest_seq, ops } => {
                            let safe_ops: Vec<ServerOpRecord> = ops
                                .iter()
                                .filter(|rec| is_op_visible_to_user(rec, self.user_id))
                                .cloned()
                                .collect();
                            if safe_ops.is_empty() {
                                continue;
                            }
                            return Some(LiveDeltaEvent::OpsAvailable {
                                latest_seq: *latest_seq,
                                ops: safe_ops,
                            });
                        }
                        other => return Some(other.clone()),
                    }
                }
                Err(BroadcastStreamRecvError::Lagged(_)) => {
                    return Some(LiveDeltaEvent::ResyncRequired {
                        reason: "stream_lagged".to_string(),
                    });
                }
            }
        }
        None
    }
}

/// Returns `true` when `action` mutates per-user Personal Today Overlay state
/// (`AssignPersonalPlan` or `ReorderItem` on `OrderContext::PersonalToday`).
#[must_use]
pub const fn is_personal_plan_action(action: &DomainAction) -> bool {
    matches!(
        action,
        DomainAction::AssignPersonalPlan { .. }
            | DomainAction::ReorderItem {
                context: OrderContext::PersonalToday(_),
                ..
            }
    )
}

/// Returns the owning [`UserId`] if `action` targets a personal plan or Personal Today order.
#[must_use]
pub const fn personal_plan_owner(action: &DomainAction) -> Option<UserId> {
    match action {
        DomainAction::AssignPersonalPlan { user_id, .. } => Some(*user_id),
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(user_id),
            ..
        } => Some(*user_id),
        _ => None,
    }
}

/// Defense-in-depth visibility check guaranteeing another user's `UserTaskPlan` or
/// `PersonalToday` order op is never delivered to a different user.
#[must_use]
pub fn is_op_visible_to_user(record: &ServerOpRecord, viewer_user_id: UserId) -> bool {
    match personal_plan_owner(&record.envelope.action) {
        Some(owner_id) => owner_id == viewer_user_id,
        None => true,
    }
}
