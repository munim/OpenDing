//! Live WebSocket reminder notification channel (`ReminderFired` & `ReminderCleared`).
//!
//! Broadcasts typed [`ReminderWsEvent`] frames to `user:{uid}` subscribers AND emits
//! live notification signals through [`RealtimeHub`] on `user:{uid}` without requiring
//! mutations to `crate::realtime::hub`.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use opending_core::{ReminderId, TaskId, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::realtime::{LiveDeltaEvent, RealtimeHub};
use crate::sharing::user_scope_key;

/// Default capacity of each per-user reminder WS notification channel.
const DEFAULT_WS_CHANNEL_CAPACITY: usize = 128;

/// Reason a reminder alert was cleared across devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReminderClearReason {
    /// Explicitly dismissed by the user.
    Dismissed,
    /// Snoozed until a future UTC timestamp.
    Snoozed {
        /// Next scheduled wake instant (UTC epoch ms).
        until_utc_ms: Timestamp,
    },
}

/// Live WebSocket notification event pushed to `user:{uid}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReminderWsEvent {
    /// A reminder reached its scheduled fire time (or test notification was triggered).
    ReminderFired {
        /// Reminder identifier (zero UUID for synthetic test notifications).
        reminder_id: ReminderId,
        /// Associated task identifier (zero UUID for synthetic test notifications).
        task_id: TaskId,
        /// Notification title (typically task title).
        title: String,
        /// Notification body text.
        body: String,
        /// Exact UTC fire timestamp (epoch ms).
        fire_at_utc_ms: Timestamp,
        /// IANA timezone used for display/formatting.
        timezone: String,
        /// Deep-link URL to open the task.
        url: String,
    },
    /// A reminder was snoozed or dismissed on one device so other devices should clear stale alerts.
    ReminderCleared {
        /// Cleared reminder identifier.
        reminder_id: ReminderId,
        /// Associated task identifier.
        task_id: TaskId,
        /// Clear action (`dismissed` or `snoozed`).
        reason: ReminderClearReason,
        /// Server timestamp when cleared (UTC epoch ms).
        cleared_at_utc_ms: Timestamp,
    },
}

impl ReminderWsEvent {
    /// Encodes a compact signal reason string for [`LiveDeltaEvent::ResyncRequired`] over [`RealtimeHub`].
    #[must_use]
    pub fn realtime_signal_reason(&self) -> String {
        match self {
            Self::ReminderFired {
                reminder_id,
                task_id,
                fire_at_utc_ms,
                ..
            } => format!(
                "reminder_fired:{reminder_id}:{task_id}:{}",
                fire_at_utc_ms.0
            ),
            Self::ReminderCleared {
                reminder_id,
                task_id,
                ..
            } => format!("reminder_cleared:{reminder_id}:{task_id}"),
        }
    }
}

/// Subscription receiver for typed [`ReminderWsEvent`] frames on a single `user:{uid}` scope.
#[derive(Debug)]
pub struct ReminderWsSubscription {
    rx: broadcast::Receiver<ReminderWsEvent>,
    scope: String,
    channel: WsChannel,
}

impl ReminderWsSubscription {
    /// Returns the subscribed scope key (`user:{uid}`).
    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Awaits the next [`ReminderWsEvent`] for this user.
    pub async fn recv(&mut self) -> Result<ReminderWsEvent, broadcast::error::RecvError> {
        self.rx.recv().await
    }
}

impl Drop for ReminderWsSubscription {
    fn drop(&mut self) {
        // Receiver is dropped after this method returns, so prune when count <= 1.
        self.channel.prune_scope_if_last(&self.scope);
    }
}

/// Per-user WebSocket notification broadcaster backed by [`RealtimeHub`] and typed
/// `user:{uid}` broadcast channels.
#[derive(Debug, Clone)]
pub struct WsChannel {
    realtime: RealtimeHub,
    channels: Arc<RwLock<HashMap<String, broadcast::Sender<ReminderWsEvent>>>>,
}

impl WsChannel {
    /// Creates a new [`WsChannel`] bridged to `realtime`.
    #[must_use]
    pub fn new(realtime: RealtimeHub) -> Self {
        Self {
            realtime,
            channels: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Returns a reference to the underlying [`RealtimeHub`].
    #[must_use]
    pub fn realtime(&self) -> &RealtimeHub {
        &self.realtime
    }

    /// Subscribes to live [`ReminderWsEvent`] frames for `user_id` (`user:{uid}`).
    #[must_use]
    pub fn subscribe(&self, user_id: UserId) -> ReminderWsSubscription {
        let scope = user_scope_key(user_id);
        let rx = {
            let mut map = self
                .channels
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let sender = map
                .entry(scope.clone())
                .or_insert_with(|| broadcast::channel(DEFAULT_WS_CHANNEL_CAPACITY).0);
            sender.subscribe()
        };
        ReminderWsSubscription {
            rx,
            scope,
            channel: self.clone(),
        }
    }

    /// Publishes a [`ReminderWsEvent`] to `user:{uid}` on both the typed reminder WS channel
    /// and [`RealtimeHub`].
    ///
    /// Returns the total number of notified receivers across both buses.
    pub fn publish(&self, user_id: UserId, event: ReminderWsEvent) -> usize {
        let scope = user_scope_key(user_id);
        let realtime_reason = event.realtime_signal_reason();

        let typed_receivers = {
            let map = self
                .channels
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.get(&scope)
                .and_then(|sender| sender.send(event).ok())
                .unwrap_or(0)
        };

        let realtime_receivers = self.realtime.publish(
            &scope,
            LiveDeltaEvent::ResyncRequired {
                reason: realtime_reason,
            },
        );

        typed_receivers + realtime_receivers
    }

    /// Convenience helper to publish [`ReminderWsEvent::ReminderCleared`] to `user:{uid}`.
    pub fn publish_cleared(
        &self,
        user_id: UserId,
        reminder_id: ReminderId,
        task_id: TaskId,
        reason: ReminderClearReason,
        cleared_at_utc_ms: Timestamp,
    ) -> usize {
        self.publish(
            user_id,
            ReminderWsEvent::ReminderCleared {
                reminder_id,
                task_id,
                reason,
                cleared_at_utc_ms,
            },
        )
    }

    fn prune_scope_if_last(&self, scope: &str) {
        let mut map = self
            .channels
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map
            .get(scope)
            .is_some_and(|sender| sender.receiver_count() <= 1)
        {
            map.remove(scope);
        }
    }
}
