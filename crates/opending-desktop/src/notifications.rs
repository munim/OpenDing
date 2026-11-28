//! Native desktop notifications, reminder deduplication, offline fallback scheduling,
//! and interactive notification action handlers (`OpenTask`, `Complete`, `Snooze`, `Dismiss`).
//!
//! Uses `tauri-plugin-notification` behind a testable [`NotificationBackend`] trait so
//! deduplication, offline SQLite scanning, and synced action mutations are 100% unit-testable
//! without a GUI session.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use opending_core::reducer::ActionContext;
use opending_core::{
    ActionMetadata, ActorId, ActorType, CalendarDate, DomainAction, IanaTz, LocalWallTime, OpId,
    PlanningBucket, Reminder, ReminderId, ReminderState, StoragePort, StorageTransaction, Task,
    TaskId, Timestamp, UserId, UserTaskPlan,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_notification::NotificationExt;
use thiserror::Error;

use crate::DesktopState;
use crate::storage::SqliteStorage;
use crate::storage::sqlite::now_timestamp;
use crate::sync_worker::{StateChangeSource, StateChangedEvent};
use crate::tray;

/// Tauri event emitted to the `main` window when the user activates an `OpenTask` notification action.
pub const EVENT_OPEN_TASK: &str = "opending://open-task";

/// Default maximum number of `(ReminderId, fire_epoch_secs)` keys kept in [`ReminderDeduplicator`].
pub const DEFAULT_DEDUP_CAPACITY: usize = 4_096;

/// Default time-to-live window for deduplicated reminder fire keys (24 hours).
pub const DEFAULT_DEDUP_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Typed errors returned by desktop notification delivery and action handling.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum NotificationError {
    /// Failed to deliver a native OS notification through the active backend.
    #[error("failed to deliver native notification: {0}")]
    DeliveryFailed(String),
    /// Failed to read or mutate local SQLite workspace state.
    #[error("notification storage error: {0}")]
    Storage(String),
    /// Reminder or task could not be found or action transition was rejected.
    #[error("notification action rejected: {0}")]
    InvalidAction(String),
}

/// Event payload emitted on [`EVENT_OPEN_TASK`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTaskEvent {
    /// Target task identifier to reveal in the `main` window.
    pub task_id: TaskId,
}

/// Platform-neutral notification message passed to [`NotificationBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPayload {
    /// Associated reminder identifier.
    pub reminder_id: ReminderId,
    /// Associated task identifier.
    pub task_id: TaskId,
    /// Notification title (typically the task title).
    pub title: String,
    /// Notification body copy.
    pub body: String,
    /// Scheduled UTC fire instant in whole Unix epoch seconds.
    pub fire_epoch_secs: i64,
}

/// Summary of a reminder notification that passed deduplication and was delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiredReminder {
    /// Reminder identifier.
    pub reminder_id: ReminderId,
    /// Associated task identifier.
    pub task_id: TaskId,
    /// Task title shown in the notification.
    pub title: String,
    /// Deduplicated UTC fire instant (whole Unix epoch seconds).
    pub fire_epoch_secs: i64,
}

/// Abstraction over OS notification delivery so unit tests run headlessly.
pub trait NotificationBackend: Send + Sync + fmt::Debug {
    /// Delivers a single desktop notification to the user.
    fn send(&self, payload: &NotificationPayload) -> Result<(), NotificationError>;
}

/// Native Tauri v2 notification backend powered by `tauri-plugin-notification`.
#[derive(Clone)]
pub struct TauriNotificationBackend {
    app: AppHandle,
}

impl fmt::Debug for TauriNotificationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TauriNotificationBackend")
            .finish_non_exhaustive()
    }
}

impl TauriNotificationBackend {
    /// Creates a new [`TauriNotificationBackend`] backed by `app`.
    #[must_use]
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl NotificationBackend for TauriNotificationBackend {
    fn send(&self, payload: &NotificationPayload) -> Result<(), NotificationError> {
        self.app
            .notification()
            .builder()
            .title(&payload.title)
            .body(&payload.body)
            .show()
            .map_err(|err| NotificationError::DeliveryFailed(err.to_string()))
    }
}

/// Composite deduplication key uniquely identifying a reminder firing instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReminderFireKey {
    /// Reminder identifier.
    pub reminder_id: ReminderId,
    /// Scheduled fire timestamp truncated to whole Unix epoch seconds.
    pub fire_epoch_secs: i64,
}

#[derive(Debug, Clone, Copy)]
struct DedupEntry {
    recorded_at_secs: i64,
    seq: u64,
}

#[derive(Debug)]
struct DedupInner {
    max_entries: usize,
    ttl_secs: i64,
    next_seq: u64,
    entries: HashMap<ReminderFireKey, DedupEntry>,
    lru_order: VecDeque<(ReminderFireKey, u64)>,
}

impl DedupInner {
    fn prune_expired(&mut self, now_secs: i64) {
        while let Some(&(key, seq)) = self.lru_order.front() {
            match self.entries.get(&key) {
                Some(entry) if entry.seq == seq => {
                    if now_secs.saturating_sub(entry.recorded_at_secs) >= self.ttl_secs {
                        self.lru_order.pop_front();
                        self.entries.remove(&key);
                    } else {
                        break;
                    }
                }
                _ => {
                    self.lru_order.pop_front();
                }
            }
        }
    }

    fn evict_over_capacity(&mut self) {
        while self.entries.len() > self.max_entries {
            let Some((key, seq)) = self.lru_order.pop_front() else {
                break;
            };
            if self.entries.get(&key).is_some_and(|e| e.seq == seq) {
                self.entries.remove(&key);
            }
        }
    }

    fn compact_queue_if_needed(&mut self) {
        let threshold = self.max_entries.saturating_mul(4).max(64);
        if self.lru_order.len() > threshold {
            let entries = &self.entries;
            self.lru_order
                .retain(|(k, seq)| entries.get(k).is_some_and(|e| e.seq == *seq));
        }
    }
}

/// Bounded LRU + time-window deduplication engine keyed strictly by `(ReminderId, fire_epoch_secs)`.
///
/// Guarantees a reminder observed via both server WebSocket push and local SQLite offline polling
/// never double-fires on the desktop.
#[derive(Debug)]
pub struct ReminderDeduplicator {
    inner: Mutex<DedupInner>,
}

impl Default for ReminderDeduplicator {
    fn default() -> Self {
        Self::new()
    }
}

impl ReminderDeduplicator {
    /// Creates a [`ReminderDeduplicator`] with [`DEFAULT_DEDUP_CAPACITY`] and [`DEFAULT_DEDUP_TTL`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_DEDUP_CAPACITY, DEFAULT_DEDUP_TTL)
    }

    /// Creates a [`ReminderDeduplicator`] with explicit bounded capacity and TTL window.
    #[must_use]
    pub fn with_limits(max_entries: usize, ttl: Duration) -> Self {
        let cap = max_entries.max(1);
        let ttl_secs = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX).max(1);
        Self {
            inner: Mutex::new(DedupInner {
                max_entries: cap,
                ttl_secs,
                next_seq: 0,
                entries: HashMap::with_capacity(cap.min(256)),
                lru_order: VecDeque::with_capacity(cap.min(256)),
            }),
        }
    }

    /// Checks whether `(reminder_id, fire_epoch_secs)` has already fired within the active window
    /// and atomically marks it as fired if not.
    ///
    /// Returns `true` if this is the first firing (caller SHOULD deliver the notification) and
    /// `false` if it was already seen (caller MUST suppress duplicate delivery).
    #[must_use]
    pub fn check_and_mark(
        &self,
        reminder_id: ReminderId,
        fire_epoch_secs: i64,
        now_secs: i64,
    ) -> bool {
        let key = ReminderFireKey {
            reminder_id,
            fire_epoch_secs,
        };
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };

        guard.prune_expired(now_secs);

        let ttl_secs = guard.ttl_secs;
        let is_active_dup = guard
            .entries
            .get(&key)
            .is_some_and(|e| now_secs.saturating_sub(e.recorded_at_secs) < ttl_secs);
        if is_active_dup {
            let seq = guard.next_seq.wrapping_add(1);
            guard.next_seq = seq;
            if let Some(existing) = guard.entries.get_mut(&key) {
                existing.seq = seq;
            }
            guard.lru_order.push_back((key, seq));
            guard.compact_queue_if_needed();
            return false;
        }
        guard.entries.remove(&key);

        let seq = guard.next_seq.wrapping_add(1);
        guard.next_seq = seq;
        guard.entries.insert(
            key,
            DedupEntry {
                recorded_at_secs: now_secs,
                seq,
            },
        );
        guard.lru_order.push_back((key, seq));
        guard.evict_over_capacity();
        guard.compact_queue_if_needed();
        true
    }

    /// Convenience wrapper using the current wall-clock UTC time.
    #[must_use]
    pub fn should_fire(&self, reminder_id: ReminderId, fire_epoch_secs: i64) -> bool {
        let now_secs = now_timestamp().as_millis().div_euclid(1_000);
        self.check_and_mark(reminder_id, fire_epoch_secs, now_secs)
    }

    /// Returns `true` if `(reminder_id, fire_epoch_secs)` is currently tracked and unexpired.
    #[must_use]
    pub fn has_fired(&self, reminder_id: ReminderId, fire_epoch_secs: i64, now_secs: i64) -> bool {
        let key = ReminderFireKey {
            reminder_id,
            fire_epoch_secs,
        };
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard
            .entries
            .get(&key)
            .is_some_and(|e| now_secs.saturating_sub(e.recorded_at_secs) < guard.ttl_secs)
    }

    /// Returns the number of tracked deduplication keys currently retained in memory.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.entries.len()).unwrap_or(0)
    }

    /// Returns `true` when no deduplication keys are currently retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Interactive snooze preset offered on desktop reminder notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnoozePreset {
    /// Snooze for 15 minutes from `now`.
    Min15,
    /// Snooze for 1 hour from `now`.
    Hour1,
    /// Snooze for 3 hours from `now`.
    Hour3,
    /// Snooze until 09:00 local time on the next calendar day.
    Tomorrow9am,
}

impl SnoozePreset {
    /// Computes the exact target UTC [`Timestamp`] for this preset given `now` and `utc_offset_secs`.
    #[must_use]
    pub fn compute_target(self, now: Timestamp, utc_offset_secs: i32) -> Timestamp {
        match self {
            Self::Min15 => Timestamp::from_millis(now.as_millis().saturating_add(15 * 60 * 1_000)),
            Self::Hour1 => Timestamp::from_millis(now.as_millis().saturating_add(60 * 60 * 1_000)),
            Self::Hour3 => {
                Timestamp::from_millis(now.as_millis().saturating_add(3 * 60 * 60 * 1_000))
            }
            Self::Tomorrow9am => {
                let offset = i64::from(utc_offset_secs);
                let local_secs = now.as_millis().div_euclid(1_000).saturating_add(offset);
                let local_day = local_secs.div_euclid(86_400);
                let tomorrow_9am_local_secs = (local_day + 1)
                    .saturating_mul(86_400)
                    .saturating_add(9 * 3_600);
                let target_utc_secs = tomorrow_9am_local_secs.saturating_sub(offset);
                Timestamp::from_millis(target_utc_secs.saturating_mul(1_000))
            }
        }
    }
}

/// Interactive action triggered from a desktop notification banner or webview toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum NotificationAction {
    /// Focuses the `main` window and emits [`EVENT_OPEN_TASK`] with `task_id`.
    OpenTask {
        /// Task identifier to focus.
        task_id: TaskId,
    },
    /// Completes the task and dismisses its reminder locally, waking `sync_worker`.
    Complete {
        /// Task identifier to complete.
        task_id: TaskId,
        /// Reminder identifier to dismiss.
        reminder_id: ReminderId,
    },
    /// Snoozes the reminder to the preset target time, persisting synced actions and waking `sync_worker`.
    Snooze {
        /// Associated task identifier.
        task_id: TaskId,
        /// Reminder identifier to reschedule/snooze.
        reminder_id: ReminderId,
        /// Snooze duration / target preset.
        preset: SnoozePreset,
    },
    /// Dismisses the reminder locally and wakes `sync_worker`.
    Dismiss {
        /// Reminder identifier to dismiss.
        reminder_id: ReminderId,
    },
}

/// Structured outcome returned after executing a [`NotificationAction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationActionResult {
    /// Local operation IDs committed to SQLite and queued in `op_outbox` (empty for `OpenTask`).
    pub op_ids: Vec<OpId>,
    /// Target snooze timestamp when `action` was [`NotificationAction::Snooze`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<Timestamp>,
    /// Task opened when `action` was [`NotificationAction::OpenTask`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_task_id: Option<TaskId>,
}

/// Delivers a single reminder notification if `(reminder_id, fire_epoch_secs)` has not yet fired.
///
/// Shared by both server WebSocket reminder pushes and the local offline SQLite scheduler.
pub fn dispatch_reminder_notification(
    deduplicator: &ReminderDeduplicator,
    backend: &dyn NotificationBackend,
    payload: &NotificationPayload,
    now_secs: i64,
) -> Result<bool, NotificationError> {
    if !deduplicator.check_and_mark(payload.reminder_id, payload.fire_epoch_secs, now_secs) {
        return Ok(false);
    }
    backend.send(payload)?;
    Ok(true)
}

/// Scans local SQLite `Reminder` records for active open tasks whose resolved `remind_at <= now`
/// (with `state == ReminderState::Pending` or expired `ReminderState::Snoozed`) and delivers
/// deduplicated notifications through `backend`.
pub async fn check_due_offline_reminders(
    storage: &SqliteStorage,
    deduplicator: &ReminderDeduplicator,
    backend: &dyn NotificationBackend,
    now: Timestamp,
    default_utc_offset_secs: i32,
) -> Result<Vec<FiredReminder>, NotificationError> {
    let snapshot = {
        let tx = storage
            .begin()
            .await
            .map_err(|err| NotificationError::Storage(err.to_string()))?;
        tx.load_snapshot()
            .await
            .map_err(|err| NotificationError::Storage(err.to_string()))?
    };

    let local_user_id = storage
        .get_sync_meta()
        .await
        .ok()
        .and_then(|meta| meta.user_id);

    let tasks_by_id: HashMap<TaskId, &Task> =
        snapshot.tasks.iter().map(|task| (task.id, task)).collect();
    let mut plans_by_task: HashMap<TaskId, Vec<&UserTaskPlan>> = HashMap::new();
    for plan in &snapshot.user_task_plans {
        plans_by_task.entry(plan.task_id).or_default().push(plan);
    }

    let now_secs = now.as_millis().div_euclid(1_000);
    let mut fired = Vec::new();

    for reminder in &snapshot.reminders {
        let Some(&task) = tasks_by_id.get(&reminder.task_id) else {
            continue;
        };
        if task.is_trashed() || !task.lifecycle.is_open() {
            continue;
        }

        let task_plans = plans_by_task
            .get(&task.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let Some(remind_at) = resolve_reminder_fire_timestamp(
            reminder,
            task,
            task_plans,
            local_user_id,
            now,
            default_utc_offset_secs,
        ) else {
            continue;
        };

        if remind_at > now {
            continue;
        }

        let fire_epoch_secs = remind_at.as_millis().div_euclid(1_000);
        let payload = NotificationPayload {
            reminder_id: reminder.id,
            task_id: task.id,
            title: task.title.clone(),
            body: format!("Reminder at {}", reminder.time),
            fire_epoch_secs,
        };

        if dispatch_reminder_notification(deduplicator, backend, &payload, now_secs)? {
            fired.push(FiredReminder {
                reminder_id: reminder.id,
                task_id: task.id,
                title: task.title.clone(),
                fire_epoch_secs,
            });
        }
    }

    Ok(fired)
}

/// Resolves the UTC fire [`Timestamp`] for a [`Reminder`], returning `None` if already dismissed
/// or delivered.
#[must_use]
pub fn resolve_reminder_fire_timestamp(
    reminder: &Reminder,
    task: &Task,
    plans: &[&UserTaskPlan],
    local_user_id: Option<UserId>,
    now: Timestamp,
    default_utc_offset_secs: i32,
) -> Option<Timestamp> {
    match reminder.state {
        ReminderState::Dismissed { .. } | ReminderState::Delivered { .. } => None,
        ReminderState::Snoozed { until } => Some(until),
        ReminderState::Pending => {
            let offset_secs = parse_fixed_tz_offset_secs(reminder.timezone.as_str())
                .unwrap_or(default_utc_offset_secs);
            let date = resolve_pending_reminder_date(task, plans, local_user_id, now, offset_secs);
            Some(timestamp_from_local_date_time(
                date,
                reminder.time,
                offset_secs,
            ))
        }
    }
}

fn resolve_pending_reminder_date(
    task: &Task,
    plans: &[&UserTaskPlan],
    local_user_id: Option<UserId>,
    now: Timestamp,
    offset_secs: i32,
) -> CalendarDate {
    if let Some(uid) = local_user_id
        && let Some(PlanningBucket::Scheduled(date)) =
            plans.iter().find(|p| p.user_id == uid).map(|p| p.planning)
    {
        return date;
    }

    if let Some(earliest_scheduled) = plans
        .iter()
        .filter_map(|p| match p.planning {
            PlanningBucket::Scheduled(d) => Some(d),
            _ => None,
        })
        .min()
    {
        return earliest_scheduled;
    }

    if let Some(deadline) = task.deadline {
        return deadline;
    }

    local_date_from_timestamp(now, offset_secs)
}

/// Executes an interactive [`NotificationAction`] against local SQLite storage and notifies
/// listeners/sync worker.
pub async fn handle_notification_action_with_hooks<FOpen, FNotify>(
    storage: &SqliteStorage,
    action: NotificationAction,
    now: Timestamp,
    default_utc_offset_secs: i32,
    on_open_task: FOpen,
    on_local_mutation: FNotify,
) -> Result<NotificationActionResult, NotificationError>
where
    FOpen: FnOnce(TaskId) -> Result<(), NotificationError>,
    FNotify: Fn(&StateChangedEvent),
{
    match action {
        NotificationAction::OpenTask { task_id } => {
            on_open_task(task_id)?;
            Ok(NotificationActionResult {
                op_ids: Vec::new(),
                snoozed_until: None,
                opened_task_id: Some(task_id),
            })
        }
        NotificationAction::Complete {
            task_id,
            reminder_id,
        } => {
            let user_id = storage
                .ensure_user_id(None)
                .await
                .map_err(|err| NotificationError::Storage(err.to_string()))?;
            let actor_id = ActorId::from_uuid(user_id.as_uuid());

            let complete_meta = ActionMetadata {
                op_id: OpId::new(),
                actor_id,
                actor_type: ActorType::Human,
                timestamp_ms: now,
            };
            let complete_res = storage
                .dispatch_local_action(
                    DomainAction::CompleteTask {
                        task_id,
                        completed_by: user_id,
                    },
                    complete_meta,
                    ActionContext::default(),
                )
                .await
                .map_err(|err| NotificationError::InvalidAction(err.to_string()))?;

            let mut op_ids = vec![complete_res.op.meta.op_id];
            let mut affected_ids = complete_res.affected_ids;

            let reminder_exists = {
                let tx = storage
                    .begin()
                    .await
                    .map_err(|err| NotificationError::Storage(err.to_string()))?;
                tx.get_reminder(reminder_id)
                    .await
                    .map_err(|err| NotificationError::Storage(err.to_string()))?
                    .is_some()
            };

            if reminder_exists {
                let dismiss_meta = ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(now.as_millis().saturating_add(1)),
                };
                let dismiss_res = storage
                    .dispatch_local_action(
                        DomainAction::DismissReminder { reminder_id },
                        dismiss_meta,
                        ActionContext::default(),
                    )
                    .await
                    .map_err(|err| NotificationError::InvalidAction(err.to_string()))?;
                op_ids.push(dismiss_res.op.meta.op_id);
                affected_ids.extend(dismiss_res.affected_ids);
            }

            emit_mutation_event(
                storage,
                &on_local_mutation,
                op_ids.last().copied(),
                affected_ids,
                now,
            )
            .await;

            Ok(NotificationActionResult {
                op_ids,
                snoozed_until: None,
                opened_task_id: None,
            })
        }
        NotificationAction::Snooze {
            task_id,
            reminder_id,
            preset,
        } => {
            let user_id = storage
                .ensure_user_id(None)
                .await
                .map_err(|err| NotificationError::Storage(err.to_string()))?;
            let actor_id = ActorId::from_uuid(user_id.as_uuid());

            let existing_tz = {
                let tx = storage
                    .begin()
                    .await
                    .map_err(|err| NotificationError::Storage(err.to_string()))?;
                tx.get_reminder(reminder_id)
                    .await
                    .map_err(|err| NotificationError::Storage(err.to_string()))?
                    .map(|r| r.timezone)
            };
            let timezone = existing_tz
                .unwrap_or_else(|| IanaTz::new("UTC").expect("static UTC timezone is valid"));
            let effective_offset =
                parse_fixed_tz_offset_secs(timezone.as_str()).unwrap_or(default_utc_offset_secs);

            let target_ts = preset.compute_target(now, effective_offset);
            let target_time = local_wall_time_from_timestamp(target_ts, effective_offset);

            let upsert_meta = ActionMetadata {
                op_id: OpId::new(),
                actor_id,
                actor_type: ActorType::Human,
                timestamp_ms: now,
            };
            let upsert_res = storage
                .dispatch_local_action(
                    DomainAction::UpsertReminder {
                        reminder_id,
                        task_id,
                        time: target_time,
                        timezone,
                    },
                    upsert_meta,
                    ActionContext::default(),
                )
                .await
                .map_err(|err| NotificationError::InvalidAction(err.to_string()))?;

            let snooze_meta = ActionMetadata {
                op_id: OpId::new(),
                actor_id,
                actor_type: ActorType::Human,
                timestamp_ms: Timestamp::from_millis(now.as_millis().saturating_add(1)),
            };
            let snooze_res = storage
                .dispatch_local_action(
                    DomainAction::SnoozeReminder {
                        reminder_id,
                        until: target_ts,
                    },
                    snooze_meta,
                    ActionContext::default(),
                )
                .await
                .map_err(|err| NotificationError::InvalidAction(err.to_string()))?;

            let op_ids = vec![upsert_res.op.meta.op_id, snooze_res.op.meta.op_id];
            let mut affected_ids = upsert_res.affected_ids;
            for id in snooze_res.affected_ids {
                if !affected_ids.contains(&id) {
                    affected_ids.push(id);
                }
            }

            emit_mutation_event(
                storage,
                &on_local_mutation,
                Some(snooze_res.op.meta.op_id),
                affected_ids,
                now,
            )
            .await;

            Ok(NotificationActionResult {
                op_ids,
                snoozed_until: Some(target_ts),
                opened_task_id: None,
            })
        }
        NotificationAction::Dismiss { reminder_id } => {
            let user_id = storage
                .ensure_user_id(None)
                .await
                .map_err(|err| NotificationError::Storage(err.to_string()))?;
            let actor_id = ActorId::from_uuid(user_id.as_uuid());

            let meta = ActionMetadata {
                op_id: OpId::new(),
                actor_id,
                actor_type: ActorType::Human,
                timestamp_ms: now,
            };
            let res = storage
                .dispatch_local_action(
                    DomainAction::DismissReminder { reminder_id },
                    meta,
                    ActionContext::default(),
                )
                .await
                .map_err(|err| NotificationError::InvalidAction(err.to_string()))?;

            let op_id = res.op.meta.op_id;
            emit_mutation_event(
                storage,
                &on_local_mutation,
                Some(op_id),
                res.affected_ids,
                now,
            )
            .await;

            Ok(NotificationActionResult {
                op_ids: vec![op_id],
                snoozed_until: None,
                opened_task_id: None,
            })
        }
    }
}

async fn emit_mutation_event<FNotify>(
    storage: &SqliteStorage,
    on_local_mutation: &FNotify,
    op_id: Option<OpId>,
    affected_ids: Vec<String>,
    timestamp_ms: Timestamp,
) where
    FNotify: Fn(&StateChangedEvent),
{
    let cursor = storage
        .get_sync_meta()
        .await
        .map(|meta| meta.cursor)
        .unwrap_or(0);
    on_local_mutation(&StateChangedEvent {
        source: StateChangeSource::Local,
        op_id,
        affected_ids,
        cursor,
        timestamp_ms,
    });
}

/// Parses fixed UTC offset specifications (`UTC`, `GMT`, `+HH:MM`, `-HH:MM`, `UTC+HH:MM`).
#[must_use]
pub fn parse_fixed_tz_offset_secs(tz: &str) -> Option<i32> {
    let trimmed = tz.trim();
    if trimmed.eq_ignore_ascii_case("UTC")
        || trimmed.eq_ignore_ascii_case("Etc/UTC")
        || trimmed.eq_ignore_ascii_case("GMT")
        || trimmed.eq_ignore_ascii_case("Etc/GMT")
    {
        return Some(0);
    }

    let rest = trimmed
        .strip_prefix("UTC")
        .or_else(|| trimmed.strip_prefix("GMT"))
        .unwrap_or(trimmed);

    let (sign, digits) = if let Some(r) = rest.strip_prefix('+') {
        (1i32, r)
    } else {
        (-1i32, rest.strip_prefix('-')?)
    };

    let (hours_str, mins_str) = match digits.split_once(':') {
        Some((h, m)) => (h, m),
        None if digits.len() <= 2 => (digits, "0"),
        None => return None,
    };

    let hours: i32 = hours_str.parse().ok()?;
    let mins: i32 = mins_str.parse().ok()?;
    if !(0..=14).contains(&hours) || !(0..=59).contains(&mins) {
        return None;
    }
    Some(sign * (hours * 3_600 + mins * 60))
}

/// Converts a UTC [`Timestamp`] + fixed offset into a local [`CalendarDate`].
#[must_use]
pub fn local_date_from_timestamp(ts: Timestamp, utc_offset_secs: i32) -> CalendarDate {
    let local_secs = ts
        .as_millis()
        .div_euclid(1_000)
        .saturating_add(i64::from(utc_offset_secs));
    let days = local_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    CalendarDate::new(year, month, day)
        .unwrap_or_else(|_| CalendarDate::new(1970, 1, 1).expect("epoch date is valid"))
}

/// Converts a UTC [`Timestamp`] + fixed offset into a local [`LocalWallTime`].
#[must_use]
pub fn local_wall_time_from_timestamp(ts: Timestamp, utc_offset_secs: i32) -> LocalWallTime {
    let local_secs = ts
        .as_millis()
        .div_euclid(1_000)
        .saturating_add(i64::from(utc_offset_secs));
    let sec_of_day = local_secs.rem_euclid(86_400);
    let hour = u8::try_from(sec_of_day / 3_600).unwrap_or(0);
    let minute = u8::try_from((sec_of_day % 3_600) / 60).unwrap_or(0);
    LocalWallTime::new(hour, minute)
        .unwrap_or_else(|_| LocalWallTime::new(0, 0).expect("midnight is valid"))
}

/// Combines a local [`CalendarDate`], [`LocalWallTime`], and fixed UTC offset into a UTC [`Timestamp`].
#[must_use]
pub fn timestamp_from_local_date_time(
    date: CalendarDate,
    time: LocalWallTime,
    utc_offset_secs: i32,
) -> Timestamp {
    let days = days_from_civil(date.year(), date.month(), date.day());
    let local_secs = days
        .saturating_mul(86_400)
        .saturating_add(i64::from(time.hour()) * 3_600)
        .saturating_add(i64::from(time.minute()) * 60);
    let utc_secs = local_secs.saturating_sub(i64::from(utc_offset_secs));
    Timestamp::from_millis(utc_secs.saturating_mul(1_000))
}

/// Howard Hinnant's civil-to-days conversion (Unix epoch 1970-01-01 = 0).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil conversion (Unix epoch 1970-01-01 = 0).
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u8, d as u8)
}

// ============================================================================
// Tauri v2 IPC Commands
// ============================================================================

/// Handles an interactive desktop notification action (`OpenTask`, `Complete`, `Snooze`, `Dismiss`).
#[tauri::command]
pub async fn notification_handle_action(
    action: NotificationAction,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<NotificationActionResult, NotificationError> {
    let now = now_timestamp();
    handle_notification_action_with_hooks(
        state.storage(),
        action,
        now,
        0,
        |task_id| {
            tray::show_main_window(&app);
            app.emit(EVENT_OPEN_TASK, OpenTaskEvent { task_id })
                .map_err(|err| NotificationError::DeliveryFailed(err.to_string()))
        },
        |event| {
            state.notify_local_mutation(event);
        },
    )
    .await
}

/// Scans local SQLite reminders for due items and delivers deduplicated native notifications.
#[tauri::command]
pub async fn notification_check_due_reminders(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<Vec<FiredReminder>, NotificationError> {
    let backend = TauriNotificationBackend::new(app);
    check_due_offline_reminders(
        state.storage(),
        state.reminder_deduplicator(),
        &backend,
        now_timestamp(),
        0,
    )
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use opending_core::{FieldPatch, LifecycleState, ProcessingState};

    use super::*;

    #[derive(Debug, Default)]
    struct MockNotificationBackend {
        sent: Mutex<Vec<NotificationPayload>>,
    }

    impl MockNotificationBackend {
        fn sent_payloads(&self) -> Vec<NotificationPayload> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl NotificationBackend for MockNotificationBackend {
        fn send(&self, payload: &NotificationPayload) -> Result<(), NotificationError> {
            self.sent.lock().unwrap().push(payload.clone());
            Ok(())
        }
    }

    async fn seed_task_with_reminder(
        storage: &SqliteStorage,
        scheduled_date: CalendarDate,
        time: LocalWallTime,
        tz: &str,
        created_at: Timestamp,
    ) -> (TaskId, ReminderId, UserId) {
        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());
        let task_id = TaskId::new();
        let reminder_id = ReminderId::new();

        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Submit quarterly report".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: created_at,
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        storage
            .dispatch_local_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(scheduled_date),
                    evening_intent: false,
                    today_order: FieldPatch::Unchanged,
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(created_at.as_millis() + 1),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        storage
            .dispatch_local_action(
                DomainAction::UpsertReminder {
                    reminder_id,
                    task_id,
                    time,
                    timezone: IanaTz::new(tz).unwrap(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(created_at.as_millis() + 2),
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        (task_id, reminder_id, user_id)
    }

    #[tokio::test]
    async fn deduplicates_ws_push_and_offline_sqlite_polling_strictly_once() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        let date = CalendarDate::new(2026, 11, 28).unwrap();
        let time = LocalWallTime::new(14, 0).unwrap();
        let created_at = timestamp_from_local_date_time(date, LocalWallTime::new(9, 0).unwrap(), 0);
        let fire_ts = timestamp_from_local_date_time(date, time, 0);
        let fire_epoch_secs = fire_ts.as_millis().div_euclid(1_000);

        let (task_id, reminder_id, _user_id) =
            seed_task_with_reminder(&storage, date, time, "UTC", created_at).await;

        let dedup = ReminderDeduplicator::new();
        let backend = MockNotificationBackend::default();

        // 1. Simulated server WebSocket push fires first at 14:00:00Z.
        let ws_payload = NotificationPayload {
            reminder_id,
            task_id,
            title: "Submit quarterly report".to_string(),
            body: "Reminder at 14:00".to_string(),
            fire_epoch_secs,
        };
        assert!(
            dispatch_reminder_notification(&dedup, &backend, &ws_payload, fire_epoch_secs).unwrap()
        );
        assert_eq!(backend.sent_payloads().len(), 1);

        // 2. Local SQLite offline fallback poll runs 5 seconds later for the same due reminder.
        let poll_now = Timestamp::from_millis(fire_ts.as_millis() + 5_000);
        let fired = check_due_offline_reminders(&storage, &dedup, &backend, poll_now, 0)
            .await
            .unwrap();
        assert!(
            fired.is_empty(),
            "offline poll must suppress reminder already delivered via WS push"
        );
        assert_eq!(backend.sent_payloads().len(), 1);

        // 3. Reverse order on a second reminder: offline poll fires first, then WS push duplicates.
        let (task_id_2, reminder_id_2, _) =
            seed_task_with_reminder(&storage, date, time, "UTC", created_at).await;
        let fired_2 = check_due_offline_reminders(&storage, &dedup, &backend, poll_now, 0)
            .await
            .unwrap();
        assert_eq!(fired_2.len(), 1);
        assert_eq!(fired_2[0].reminder_id, reminder_id_2);
        assert_eq!(backend.sent_payloads().len(), 2);

        let ws_dup_2 = NotificationPayload {
            reminder_id: reminder_id_2,
            task_id: task_id_2,
            title: "Submit quarterly report".to_string(),
            body: "Reminder at 14:00".to_string(),
            fire_epoch_secs,
        };
        assert!(
            !dispatch_reminder_notification(&dedup, &backend, &ws_dup_2, fire_epoch_secs + 10)
                .unwrap()
        );
        assert_eq!(backend.sent_payloads().len(), 2);
    }

    #[test]
    fn bounded_lru_dedup_eviction_and_ttl_expiry() {
        let dedup = ReminderDeduplicator::with_limits(2, Duration::from_secs(60));
        let r1 = ReminderId::new();
        let r2 = ReminderId::new();
        let r3 = ReminderId::new();

        assert!(dedup.check_and_mark(r1, 1_000, 1_000));
        assert!(dedup.check_and_mark(r2, 1_000, 1_005));
        assert_eq!(dedup.len(), 2);

        // Touch r1 so r2 becomes least-recently used.
        assert!(!dedup.check_and_mark(r1, 1_000, 1_010));

        // Inserting r3 evicts LRU entry r2 while retaining r1 and r3.
        assert!(dedup.check_and_mark(r3, 1_000, 1_015));
        assert_eq!(dedup.len(), 2);
        assert!(dedup.has_fired(r1, 1_000, 1_015));
        assert!(!dedup.has_fired(r2, 1_000, 1_015));
        assert!(dedup.has_fired(r3, 1_000, 1_015));

        // After TTL (60s), r1 expires and can fire again.
        assert!(dedup.check_and_mark(r1, 1_000, 1_100));
    }

    #[test]
    fn snooze_preset_timestamp_calculations() {
        let date = CalendarDate::new(2026, 11, 28).unwrap();
        let now_utc = timestamp_from_local_date_time(date, LocalWallTime::new(14, 30).unwrap(), 0);

        assert_eq!(
            SnoozePreset::Min15.compute_target(now_utc, 0),
            Timestamp::from_millis(now_utc.as_millis() + 15 * 60 * 1_000)
        );
        assert_eq!(
            SnoozePreset::Hour1.compute_target(now_utc, 0),
            Timestamp::from_millis(now_utc.as_millis() + 60 * 60 * 1_000)
        );
        assert_eq!(
            SnoozePreset::Hour3.compute_target(now_utc, 0),
            Timestamp::from_millis(now_utc.as_millis() + 3 * 60 * 60 * 1_000)
        );

        let expected_tomorrow_utc = timestamp_from_local_date_time(
            CalendarDate::new(2026, 11, 29).unwrap(),
            LocalWallTime::new(9, 0).unwrap(),
            0,
        );
        assert_eq!(
            SnoozePreset::Tomorrow9am.compute_target(now_utc, 0),
            expected_tomorrow_utc
        );

        // Timezone rollover check: 2026-11-29T02:00:00Z is 2026-11-28 21:00:00 in UTC-05:00,
        // so Tomorrow 9am local is 2026-11-29 09:00:00-05:00 == 2026-11-29T14:00:00Z.
        let late_utc = timestamp_from_local_date_time(
            CalendarDate::new(2026, 11, 29).unwrap(),
            LocalWallTime::new(2, 0).unwrap(),
            0,
        );
        let offset_est = -5 * 3_600;
        let expected_est_tomorrow = timestamp_from_local_date_time(
            CalendarDate::new(2026, 11, 29).unwrap(),
            LocalWallTime::new(14, 0).unwrap(),
            0,
        );
        assert_eq!(
            SnoozePreset::Tomorrow9am.compute_target(late_utc, offset_est),
            expected_est_tomorrow
        );
    }

    #[tokio::test]
    async fn complete_snooze_dismiss_and_open_actions_persist_and_enqueue_outbox() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        let date = CalendarDate::new(2026, 11, 28).unwrap();
        let time = LocalWallTime::new(10, 0).unwrap();
        let created_at = timestamp_from_local_date_time(date, LocalWallTime::new(8, 0).unwrap(), 0);
        let now = timestamp_from_local_date_time(date, LocalWallTime::new(10, 5).unwrap(), 0);

        let (task_id_1, rem_id_1, _) =
            seed_task_with_reminder(&storage, date, time, "UTC", created_at).await;
        let (task_id_2, rem_id_2, _) =
            seed_task_with_reminder(&storage, date, time, "UTC", created_at).await;
        let (_task_id_3, rem_id_3, _) =
            seed_task_with_reminder(&storage, date, time, "UTC", created_at).await;

        let baseline_outbox = storage.count_pending_outbox().await.unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));

        // 1. OpenTask focuses main window without mutating SQLite or outbox.
        let opened = Arc::new(Mutex::new(None));
        let opened_clone = opened.clone();
        let wakes_clone = wakes.clone();
        let open_res = handle_notification_action_with_hooks(
            &storage,
            NotificationAction::OpenTask { task_id: task_id_1 },
            now,
            0,
            move |tid| {
                *opened_clone.lock().unwrap() = Some(tid);
                Ok(())
            },
            move |_| {
                wakes_clone.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(open_res.opened_task_id, Some(task_id_1));
        assert!(open_res.op_ids.is_empty());
        assert_eq!(*opened.lock().unwrap(), Some(task_id_1));
        assert_eq!(
            storage.count_pending_outbox().await.unwrap(),
            baseline_outbox
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 0);

        // 2. Complete completes the task + dismisses its reminder and enqueues 2 ops in op_outbox.
        let wakes_clone = wakes.clone();
        let complete_res = handle_notification_action_with_hooks(
            &storage,
            NotificationAction::Complete {
                task_id: task_id_1,
                reminder_id: rem_id_1,
            },
            now,
            0,
            |_| Ok(()),
            move |_| {
                wakes_clone.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(complete_res.op_ids.len(), 2);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        {
            let tx = storage.begin().await.unwrap();
            let task = tx.get_task(task_id_1).await.unwrap().unwrap();
            assert!(matches!(task.lifecycle, LifecycleState::Completed { .. }));
            let rem = tx.get_reminder(rem_id_1).await.unwrap().unwrap();
            assert!(matches!(rem.state, ReminderState::Dismissed { .. }));
        }
        assert_eq!(
            storage.count_pending_outbox().await.unwrap(),
            baseline_outbox + 2
        );

        // 3. Snooze (Hour1) persists UpsertReminder + SnoozeReminder in SQLite & op_outbox,
        //    suppresses offline firing until target time, and fires cleanly at target time.
        let wakes_clone = wakes.clone();
        let snooze_res = handle_notification_action_with_hooks(
            &storage,
            NotificationAction::Snooze {
                task_id: task_id_2,
                reminder_id: rem_id_2,
                preset: SnoozePreset::Hour1,
            },
            now,
            0,
            |_| Ok(()),
            move |_| {
                wakes_clone.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        let expected_snooze = SnoozePreset::Hour1.compute_target(now, 0);
        assert_eq!(snooze_res.snoozed_until, Some(expected_snooze));
        assert_eq!(snooze_res.op_ids.len(), 2);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);

        {
            let tx = storage.begin().await.unwrap();
            let rem = tx.get_reminder(rem_id_2).await.unwrap().unwrap();
            assert_eq!(rem.time, LocalWallTime::new(11, 5).unwrap());
            assert_eq!(
                rem.state,
                ReminderState::Snoozed {
                    until: expected_snooze
                }
            );
        }

        // Verify outbox contains UpsertReminder and SnoozeReminder actions.
        let outbox = storage.list_pending_outbox(50).await.unwrap();
        assert!(outbox.iter().any(|entry| {
            entry.op_id == snooze_res.op_ids[0]
                && matches!(entry.envelope.action, DomainAction::UpsertReminder { .. })
        }));
        assert!(outbox.iter().any(|entry| {
            entry.op_id == snooze_res.op_ids[1]
                && matches!(
                    entry.envelope.action,
                    DomainAction::SnoozeReminder { until, .. } if until == expected_snooze
                )
        }));

        // 4. Dismiss persists DismissReminder into SQLite & op_outbox.
        let wakes_clone = wakes.clone();
        let dismiss_res = handle_notification_action_with_hooks(
            &storage,
            NotificationAction::Dismiss {
                reminder_id: rem_id_3,
            },
            now,
            0,
            |_| Ok(()),
            move |_| {
                wakes_clone.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(dismiss_res.op_ids.len(), 1);
        assert_eq!(wakes.load(Ordering::SeqCst), 3);

        // Verify offline scheduler: before snooze target (now + 30m), nothing fires;
        // at snooze target (now + 1h), only rem_id_2 fires (rem_id_1 & rem_id_3 are dismissed!).
        let dedup = ReminderDeduplicator::new();
        let backend = MockNotificationBackend::default();
        let before_snooze = Timestamp::from_millis(now.as_millis() + 30 * 60 * 1_000);
        let early = check_due_offline_reminders(&storage, &dedup, &backend, before_snooze, 0)
            .await
            .unwrap();
        assert!(early.is_empty());

        let at_snooze = check_due_offline_reminders(&storage, &dedup, &backend, expected_snooze, 0)
            .await
            .unwrap();
        assert_eq!(at_snooze.len(), 1);
        assert_eq!(at_snooze[0].reminder_id, rem_id_2);
        assert_eq!(
            at_snooze[0].fire_epoch_secs,
            expected_snooze.as_millis().div_euclid(1_000)
        );
    }
}
