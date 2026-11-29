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

/// Default ephemeral editing presence TTL (30 seconds).
pub const DEFAULT_PRESENCE_TTL: Duration = Duration::from_secs(30);

/// Maximum number of recent event IDs retained per connection for cross-scope deduplication.
const DEDUP_WINDOW_SIZE: usize = 1024;

/// Entity kind supporting ephemeral soft editing presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceEntityKind {
    /// A task entity.
    Task,
    /// A project entity.
    Project,
}

/// Active ephemeral soft editing presence record for a single user/client session on an entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditingPresenceRecord {
    /// Entity kind (`task` or `project`).
    pub entity_kind: PresenceEntityKind,
    /// Canonical UUID string of the entity being edited.
    pub entity_id: String,
    /// Authenticated user editing the entity.
    pub user_id: UserId,
    /// Human-readable display name of the editor.
    pub display_name: String,
    /// Per-tab/per-device identifier distinguishing multiple sessions of the same user.
    pub client_id: String,
    /// Optional field currently being edited (e.g. `"title"` or `"notes"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Authoritative server wall-clock expiry timestamp (UTC epoch ms).
    pub expires_at_ms: Timestamp,
}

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
    /// Ephemeral soft editing presence update for a single Task or Project.
    PresenceUpdate {
        /// Entity kind (`task` or `project`).
        entity_kind: PresenceEntityKind,
        /// Canonical UUID string of the entity.
        entity_id: String,
        /// Active non-expired editors for this entity.
        editors: Vec<EditingPresenceRecord>,
        /// Authoritative server wall-clock time (UTC epoch ms).
        server_time_ms: Timestamp,
    },
    /// Initial snapshot of active non-expired editing presence entries across authorized scopes.
    PresenceSnapshot {
        /// Active non-expired editing presence entries visible to the subscriber.
        entries: Vec<EditingPresenceRecord>,
        /// Authoritative server wall-clock time (UTC epoch ms).
        server_time_ms: Timestamp,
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
            Self::PresenceUpdate { .. } => "presence_update",
            Self::PresenceSnapshot { .. } => "presence_snapshot",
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
    /// Time-to-live for ephemeral editing presence entries before automatic expiry.
    pub presence_ttl: Duration,
}

impl Default for RealtimeConfig {
    fn default() -> Self {
        Self {
            channel_capacity: DEFAULT_BROADCAST_CAPACITY,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            presence_ttl: DEFAULT_PRESENCE_TTL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct PresenceEntityKey {
    entity_kind: PresenceEntityKind,
    entity_id: String,
}

#[derive(Debug, Clone)]
struct StoredPresenceEntry {
    record: EditingPresenceRecord,
    scopes: Vec<String>,
    connection_id: Option<u64>,
}

type PresenceMap = HashMap<PresenceEntityKey, HashMap<(UserId, String), StoredPresenceEntry>>;

#[derive(Debug, Clone)]
struct HubEnvelope {
    event_id: u64,
    event: Arc<LiveDeltaEvent>,
}

#[derive(Debug)]
struct HubInner {
    channels: RwLock<HashMap<String, broadcast::Sender<HubEnvelope>>>,
    presence: RwLock<PresenceMap>,
    next_event_id: AtomicU64,
    next_connection_id: AtomicU64,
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
        let presence_ttl = if config.presence_ttl.is_zero() {
            DEFAULT_PRESENCE_TTL
        } else {
            config.presence_ttl
        };
        Self {
            inner: Arc::new(HubInner {
                channels: RwLock::new(HashMap::new()),
                presence: RwLock::new(HashMap::new()),
                next_event_id: AtomicU64::new(1),
                next_connection_id: AtomicU64::new(1),
                config: RealtimeConfig {
                    channel_capacity: capacity,
                    heartbeat_interval,
                    presence_ttl,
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

    /// Creates a [`RealtimeHub`] with a custom editing presence TTL (useful in tests).
    #[must_use]
    pub fn with_presence_ttl(presence_ttl: Duration) -> Self {
        Self::new(RealtimeConfig {
            presence_ttl,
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

    /// Returns the configured editing presence TTL.
    #[must_use]
    pub fn presence_ttl(&self) -> Duration {
        self.inner.config.presence_ttl
    }

    /// Allocates a unique connection identifier for tracking WebSocket-claimed presence entries.
    #[must_use]
    pub fn allocate_connection_id(&self) -> u64 {
        self.inner
            .next_connection_id
            .fetch_add(1, Ordering::Relaxed)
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

    /// Records or renews an ephemeral editing presence lease for `(user_id, client_id)` on
    /// `(entity_kind, entity_id)`, prunes expired entries, and broadcasts [`LiveDeltaEvent::PresenceUpdate`]
    /// to the entity's authorized scopes.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_presence(
        &self,
        entity_kind: PresenceEntityKind,
        entity_id: String,
        user_id: UserId,
        display_name: String,
        client_id: String,
        field: Option<String>,
        scopes: Vec<String>,
        connection_id: Option<u64>,
        now_ms: Timestamp,
    ) -> EditingPresenceRecord {
        let ttl_ms = i64::try_from(self.inner.config.presence_ttl.as_millis())
            .unwrap_or(30_000)
            .max(1);
        let expires_at_ms = Timestamp::from_millis(now_ms.0.saturating_add(ttl_ms));

        let record = EditingPresenceRecord {
            entity_kind,
            entity_id: entity_id.clone(),
            user_id,
            display_name,
            client_id: client_id.clone(),
            field,
            expires_at_ms,
        };

        let key = PresenceEntityKey {
            entity_kind,
            entity_id,
        };

        let notifications = {
            let mut map = self
                .inner
                .presence
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            let (mut notices, _) = prune_expired_locked(&mut map, now_ms, Some(&key));

            let bucket = map.entry(key.clone()).or_default();
            bucket.insert(
                (user_id, client_id),
                StoredPresenceEntry {
                    record: record.clone(),
                    scopes: scopes.clone(),
                    connection_id,
                },
            );

            let broadcast_scopes = collect_entity_scopes(bucket, &scopes);
            let editors = collect_sorted_editors(bucket);
            notices.push((
                broadcast_scopes,
                LiveDeltaEvent::PresenceUpdate {
                    entity_kind: key.entity_kind,
                    entity_id: key.entity_id,
                    editors,
                    server_time_ms: now_ms,
                },
            ));
            notices
        };

        for (target_scopes, event) in notifications {
            self.publish_to_scopes(&target_scopes, event);
        }

        record
    }

    /// Removes a specific `(user_id, client_id)` presence entry for `(entity_kind, entity_id)`
    /// and broadcasts [`LiveDeltaEvent::PresenceUpdate`] if it existed.
    pub fn clear_presence_entry(
        &self,
        entity_kind: PresenceEntityKind,
        entity_id: &str,
        user_id: UserId,
        client_id: &str,
        now_ms: Timestamp,
    ) -> bool {
        let key = PresenceEntityKey {
            entity_kind,
            entity_id: entity_id.to_string(),
        };

        let (removed, notifications) = {
            let mut map = self
                .inner
                .presence
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            let (mut notices, _) = prune_expired_locked(&mut map, now_ms, Some(&key));
            let mut removed_entry = None;

            if let Some(bucket) = map.get_mut(&key) {
                removed_entry = bucket.remove(&(user_id, client_id.to_string()));
                if let Some(entry) = &removed_entry {
                    let broadcast_scopes = collect_entity_scopes(bucket, &entry.scopes);
                    let editors = collect_sorted_editors(bucket);
                    notices.push((
                        broadcast_scopes,
                        LiveDeltaEvent::PresenceUpdate {
                            entity_kind: key.entity_kind,
                            entity_id: key.entity_id.clone(),
                            editors,
                            server_time_ms: now_ms,
                        },
                    ));
                }
                if bucket.is_empty() {
                    map.remove(&key);
                }
            }

            (removed_entry.is_some(), notices)
        };

        for (target_scopes, event) in notifications {
            self.publish_to_scopes(&target_scopes, event);
        }

        removed
    }

    /// Removes all presence entries claimed by `connection_id` on a single entity and
    /// broadcasts [`LiveDeltaEvent::PresenceUpdate`] if any entries were removed.
    pub fn clear_connection_entity_presence(
        &self,
        connection_id: u64,
        entity_kind: PresenceEntityKind,
        entity_id: &str,
        now_ms: Timestamp,
    ) -> usize {
        let key = PresenceEntityKey {
            entity_kind,
            entity_id: entity_id.to_string(),
        };

        let (removed_count, notifications) = {
            let mut map = self
                .inner
                .presence
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            let (mut notices, _) = prune_expired_locked(&mut map, now_ms, Some(&key));
            let mut removed = 0usize;

            if let Some(bucket) = map.get_mut(&key) {
                let mut extra_scopes = Vec::new();
                bucket.retain(|_, entry| {
                    if entry.connection_id == Some(connection_id) {
                        removed += 1;
                        extra_scopes.extend(entry.scopes.iter().cloned());
                        false
                    } else {
                        true
                    }
                });
                if removed > 0 {
                    let broadcast_scopes = collect_entity_scopes(bucket, &extra_scopes);
                    let editors = collect_sorted_editors(bucket);
                    notices.push((
                        broadcast_scopes,
                        LiveDeltaEvent::PresenceUpdate {
                            entity_kind: key.entity_kind,
                            entity_id: key.entity_id.clone(),
                            editors,
                            server_time_ms: now_ms,
                        },
                    ));
                }
                if bucket.is_empty() {
                    map.remove(&key);
                }
            }

            (removed, notices)
        };

        for (target_scopes, event) in notifications {
            self.publish_to_scopes(&target_scopes, event);
        }

        removed_count
    }

    /// Removes all presence entries claimed by `connection_id` (typically on WebSocket close/drop)
    /// and broadcasts [`LiveDeltaEvent::PresenceUpdate`] for every affected entity.
    pub fn clear_connection_presence(&self, connection_id: u64, now_ms: Timestamp) -> usize {
        self.clear_matching_presence(now_ms, |entry| entry.connection_id == Some(connection_id))
    }

    /// Removes all presence entries owned by `connection_id` or matching `(user_id, client_id)`
    /// and broadcasts [`LiveDeltaEvent::PresenceUpdate`] for every affected entity.
    pub fn clear_connection_and_client_presence(
        &self,
        connection_id: u64,
        user_id: UserId,
        client_id: Option<&str>,
        now_ms: Timestamp,
    ) -> usize {
        self.clear_matching_presence(now_ms, |entry| {
            entry.connection_id == Some(connection_id)
                || client_id.is_some_and(|cid| {
                    entry.record.user_id == user_id && entry.record.client_id == cid
                })
        })
    }

    fn clear_matching_presence<F>(&self, now_ms: Timestamp, predicate: F) -> usize
    where
        F: Fn(&StoredPresenceEntry) -> bool,
    {
        let has_candidate = {
            let map = self
                .inner
                .presence
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.values().any(|bucket| bucket.values().any(&predicate))
        };
        if !has_candidate {
            return 0;
        }

        let (removed_count, notifications) = {
            let mut map = self
                .inner
                .presence
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            let mut notices = Vec::new();
            let mut empty_keys = Vec::new();
            let mut total_removed = 0usize;

            for (key, bucket) in map.iter_mut() {
                let mut changed = false;
                let mut extra_scopes = Vec::new();

                bucket.retain(|_, entry| {
                    let expired = entry.record.expires_at_ms <= now_ms;
                    let matched = predicate(entry);
                    if expired || matched {
                        changed = true;
                        if matched {
                            total_removed += 1;
                        }
                        extra_scopes.extend(entry.scopes.iter().cloned());
                        false
                    } else {
                        true
                    }
                });

                if changed {
                    let broadcast_scopes = collect_entity_scopes(bucket, &extra_scopes);
                    let editors = collect_sorted_editors(bucket);
                    notices.push((
                        broadcast_scopes,
                        LiveDeltaEvent::PresenceUpdate {
                            entity_kind: key.entity_kind,
                            entity_id: key.entity_id.clone(),
                            editors,
                            server_time_ms: now_ms,
                        },
                    ));
                }
                if bucket.is_empty() {
                    empty_keys.push(key.clone());
                }
            }

            for key in empty_keys {
                map.remove(&key);
            }

            (total_removed, notices)
        };

        for (target_scopes, event) in notifications {
            self.publish_to_scopes(&target_scopes, event);
        }

        removed_count
    }

    /// Removes all expired editing presence entries (`expires_at_ms <= now_ms`) and broadcasts
    /// [`LiveDeltaEvent::PresenceUpdate`] for each affected entity.
    ///
    /// Returns the number of expired presence entries removed.
    pub fn prune_expired_presence(&self, now_ms: Timestamp) -> usize {
        let has_expired = {
            let map = self
                .inner
                .presence
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.values().any(|bucket| {
                bucket
                    .values()
                    .any(|entry| entry.record.expires_at_ms <= now_ms)
            })
        };
        if !has_expired {
            return 0;
        }

        let (notifications, pruned) = {
            let mut map = self
                .inner
                .presence
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            prune_expired_locked(&mut map, now_ms, None)
        };

        for (target_scopes, event) in notifications {
            self.publish_to_scopes(&target_scopes, event);
        }

        pruned
    }

    /// Returns all active non-expired editing presence records visible within `authorized_scopes`.
    ///
    /// Automatically prunes expired presence entries first.
    #[must_use]
    pub fn snapshot_presence_for_scopes(
        &self,
        authorized_scopes: &[String],
        now_ms: Timestamp,
    ) -> Vec<EditingPresenceRecord> {
        self.prune_expired_presence(now_ms);
        if authorized_scopes.is_empty() {
            return Vec::new();
        }

        let allowed: HashSet<&str> = authorized_scopes.iter().map(String::as_str).collect();
        let map = self
            .inner
            .presence
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut entries = Vec::new();
        for bucket in map.values() {
            for entry in bucket.values() {
                if entry.record.expires_at_ms > now_ms
                    && entry
                        .scopes
                        .iter()
                        .any(|scope| allowed.contains(scope.as_str()))
                {
                    entries.push(entry.record.clone());
                }
            }
        }

        entries.sort_by(|a, b| {
            a.entity_kind
                .cmp(&b.entity_kind)
                .then_with(|| a.entity_id.cmp(&b.entity_id))
                .then_with(|| a.user_id.as_uuid().cmp(&b.user_id.as_uuid()))
                .then_with(|| a.client_id.cmp(&b.client_id))
        });
        entries
    }

    /// Returns all active non-expired editors for `(entity_kind, entity_id)`.
    #[must_use]
    pub fn active_presence_for_entity(
        &self,
        entity_kind: PresenceEntityKind,
        entity_id: &str,
        now_ms: Timestamp,
    ) -> Vec<EditingPresenceRecord> {
        self.prune_expired_presence(now_ms);
        let key = PresenceEntityKey {
            entity_kind,
            entity_id: entity_id.to_string(),
        };
        let map = self
            .inner
            .presence
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.get(&key)
            .map(collect_sorted_editors)
            .unwrap_or_default()
    }
}

fn collect_entity_scopes(
    bucket: &HashMap<(UserId, String), StoredPresenceEntry>,
    extra_scopes: &[String],
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for entry in bucket.values() {
        for scope in &entry.scopes {
            if seen.insert(scope.clone()) {
                result.push(scope.clone());
            }
        }
    }
    for scope in extra_scopes {
        if seen.insert(scope.clone()) {
            result.push(scope.clone());
        }
    }
    result
}

fn collect_sorted_editors(
    bucket: &HashMap<(UserId, String), StoredPresenceEntry>,
) -> Vec<EditingPresenceRecord> {
    let mut editors: Vec<EditingPresenceRecord> =
        bucket.values().map(|entry| entry.record.clone()).collect();
    editors.sort_by(|a, b| {
        a.user_id
            .as_uuid()
            .cmp(&b.user_id.as_uuid())
            .then_with(|| a.client_id.cmp(&b.client_id))
    });
    editors
}

fn prune_expired_locked(
    map: &mut PresenceMap,
    now_ms: Timestamp,
    skip_notify_key: Option<&PresenceEntityKey>,
) -> (Vec<(Vec<String>, LiveDeltaEvent)>, usize) {
    let mut notices = Vec::new();
    let mut empty_keys = Vec::new();
    let mut pruned = 0usize;

    for (key, bucket) in map.iter_mut() {
        let mut removed_for_entity = 0usize;
        let mut extra_scopes = Vec::new();

        bucket.retain(|_, entry| {
            if entry.record.expires_at_ms <= now_ms {
                removed_for_entity += 1;
                extra_scopes.extend(entry.scopes.iter().cloned());
                false
            } else {
                true
            }
        });

        if removed_for_entity > 0 {
            pruned += removed_for_entity;
            if skip_notify_key != Some(key) {
                let broadcast_scopes = collect_entity_scopes(bucket, &extra_scopes);
                let editors = collect_sorted_editors(bucket);
                notices.push((
                    broadcast_scopes,
                    LiveDeltaEvent::PresenceUpdate {
                        entity_kind: key.entity_kind,
                        entity_id: key.entity_id.clone(),
                        editors,
                        server_time_ms: now_ms,
                    },
                ));
            }
        }
        if bucket.is_empty() {
            empty_keys.push(key.clone());
        }
    }

    for key in empty_keys {
        map.remove(&key);
    }

    (notices, pruned)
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
