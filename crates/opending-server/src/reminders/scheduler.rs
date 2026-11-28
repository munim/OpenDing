//! Authoritative reminder scheduler, multi-channel dispatcher, and snooze/dismiss orchestrator.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActorId, DomainAction, IanaTz, OpId, PlanningBucket, ReminderId, ReminderState, Task, TaskId,
    Timestamp, UserId,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::auth::crypto::now_timestamp;
use crate::config::ServerConfig;
use crate::db::{DbError, Repository};
use crate::realtime::RealtimeHub;
use crate::reminders::channels::apprise::send_apprise;
use crate::reminders::channels::gotify::send_gotify;
use crate::reminders::channels::ntfy::send_ntfy;
use crate::reminders::channels::ssrf::{SsrfError, SsrfPolicy};
use crate::reminders::channels::web_push::{
    WebPushDeliveryResult, WebPushError, send_web_push, validate_subscription_keys,
};
use crate::reminders::channels::ws::{ReminderClearReason, ReminderWsEvent, WsChannel};
use crate::reminders::channels::{
    ExternalChannelResult, HttpDeliveryConfig, NotificationPayload, build_http_client,
};
use crate::reminders::store::{
    NotificationChannelKind, NotificationChannelRecord, PushSubscriptionRecord, ReminderStore,
    ReminderStoreError, VapidKeypair,
};
use crate::reminders::tz::{SnoozePreset, TzError, compute_fire_at_utc, compute_snooze_until};
use crate::sync::{PushRequest, SyncError, SyncService};

/// Default reminder scheduler poll interval (15 seconds).
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Optional environment variable overriding the scheduler poll interval in seconds.
pub const POLL_INTERVAL_SECS_ENV: &str = "OPENDING_REMINDER_POLL_INTERVAL_SECS";

/// Errors returned by [`ReminderService`].
#[derive(Debug, Error)]
pub enum ReminderError {
    /// Storage error from core [`Repository`].
    #[error("repository error: {0}")]
    Repo(#[from] DbError),
    /// Durable reminder store error.
    #[error("reminder store error: {0}")]
    Store(#[from] ReminderStoreError),
    /// Sync push failure.
    #[error("sync error: {0}")]
    Sync(#[from] SyncError),
    /// Timezone computation failure.
    #[error("timezone error: {0}")]
    Tz(#[from] TzError),
    /// SSRF URL validation failure.
    #[error("SSRF validation failed: {0}")]
    Ssrf(#[from] SsrfError),
    /// Web Push validation or crypto failure.
    #[error("web push error: {0}")]
    WebPush(#[from] WebPushError),
    /// Target reminder or channel not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Authorization failure.
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// Client validation error.
    #[error("bad request: {0}")]
    BadRequest(String),
}

/// Runtime configuration for [`ReminderService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderConfig {
    /// Background scheduler polling interval (default 15s).
    pub poll_interval: Duration,
    /// Public base URL used to construct task deep links in notifications.
    pub public_url: String,
    /// Outbound SSRF protection policy (`OPENDING_ALLOW_PRIVATE_WEBHOOKS`).
    pub ssrf_policy: SsrfPolicy,
    /// Outbound HTTP timeout and retry policy.
    pub http_delivery: HttpDeliveryConfig,
}

impl ReminderConfig {
    /// Derives [`ReminderConfig`] from [`ServerConfig`] and environment variables.
    #[must_use]
    pub fn from_server_config(server: &ServerConfig) -> Self {
        let poll_interval = std::env::var(POLL_INTERVAL_SECS_ENV)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .map_or(DEFAULT_POLL_INTERVAL, Duration::from_secs);

        Self {
            poll_interval,
            public_url: server.public_url.trim_end_matches('/').to_string(),
            ssrf_policy: SsrfPolicy::from_env(),
            http_delivery: HttpDeliveryConfig::default(),
        }
    }
}

/// Summary of a single [`ReminderService::poll_once`] sweep.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollReport {
    /// Total active reminders inspected.
    pub scanned_reminders: usize,
    /// Reminders whose `fire_at_utc_ms <= now_ms`.
    pub due_count: usize,
    /// Newly claimed and dispatched reminders.
    pub dispatched_count: usize,
    /// Due reminders skipped because `(reminder_id, fire_at_utc_ms)` was already delivered.
    pub skipped_dedup_count: usize,
    /// Expired Web Push subscriptions auto-removed on `410 Gone` / `404`.
    pub dead_subscriptions_removed: usize,
}

/// Multi-channel delivery report returned by test notifications and scheduler dispatches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchReport {
    /// Number of active WebSocket receivers notified across reminder WS + RealtimeHub.
    pub ws_receivers: usize,
    /// Per-subscription Web Push outcomes.
    pub web_push: Vec<WebPushDeliveryResult>,
    /// Per-channel external (`ntfy`, `Gotify`, `Apprise`) outcomes.
    pub channels: Vec<ExternalChannelResult>,
}

/// Result returned when snoozing a reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeResult {
    /// Target reminder ID.
    pub reminder_id: ReminderId,
    /// Associated task ID.
    pub task_id: TaskId,
    /// Resulting status (`"snoozed"`).
    pub status: &'static str,
    /// Next wake timestamp (UTC epoch ms).
    pub until_utc_ms: Timestamp,
    /// Latest sync server sequence number after pushing the synced op.
    pub latest_seq: u64,
    /// Number of WS receivers notified with `ReminderCleared`.
    pub cleared_ws_receivers: usize,
}

/// Result returned when dismissing a reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissResult {
    /// Target reminder ID.
    pub reminder_id: ReminderId,
    /// Associated task ID.
    pub task_id: TaskId,
    /// Resulting status (`"dismissed"`).
    pub status: &'static str,
    /// Dismissal timestamp (UTC epoch ms).
    pub dismissed_at_ms: Timestamp,
    /// Latest sync server sequence number after pushing the synced op.
    pub latest_seq: u64,
    /// Number of WS receivers notified with `ReminderCleared`.
    pub cleared_ws_receivers: usize,
}

/// Authoritative reminder scheduling, delivery, subscription management, and snooze/dismiss service.
#[derive(Debug)]
pub struct ReminderService {
    repo: Arc<dyn Repository>,
    sync: Arc<SyncService>,
    store: ReminderStore,
    ws: WsChannel,
    http_client: Client,
    config: ReminderConfig,
    metrics: Option<Arc<crate::observability::MetricsRegistry>>,
    wake: Arc<Notify>,
    client_seq: AtomicU64,
}

impl ReminderService {
    /// Constructs a new [`ReminderService`].
    #[must_use]
    pub fn new(
        repo: Arc<dyn Repository>,
        sync: Arc<SyncService>,
        realtime: RealtimeHub,
        store: ReminderStore,
        config: ReminderConfig,
    ) -> Self {
        let http_client = build_http_client(config.http_delivery.timeout, config.ssrf_policy);
        Self {
            repo,
            sync,
            store,
            ws: WsChannel::new(realtime),
            http_client,
            config,
            metrics: None,
            wake: Arc::new(Notify::new()),
            client_seq: AtomicU64::new(1),
        }
    }

    /// Attaches an optional Prometheus [`crate::observability::MetricsRegistry`] to track reminder dispatches.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<crate::observability::MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Constructs a [`ReminderService`] derived from [`ServerConfig`].
    #[must_use]
    pub fn from_server_config(
        server_config: &ServerConfig,
        repo: Arc<dyn Repository>,
        sync: Arc<SyncService>,
        realtime: RealtimeHub,
    ) -> Self {
        let store = ReminderStore::from_server_config(server_config);
        let config = ReminderConfig::from_server_config(server_config);
        Self::new(repo, sync, realtime, store, config)
    }

    /// Returns a reference to the durable [`ReminderStore`].
    #[must_use]
    pub fn store(&self) -> &ReminderStore {
        &self.store
    }

    /// Returns a reference to the live [`WsChannel`].
    #[must_use]
    pub fn ws(&self) -> &WsChannel {
        &self.ws
    }

    /// Returns the active [`ReminderConfig`].
    #[must_use]
    pub fn config(&self) -> &ReminderConfig {
        &self.config
    }

    /// Signals the background scheduler loop to run a due-reminder sweep immediately.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Spawns the background reminder scheduler loop that wakes on [`Self::wake`] or
    /// every `config.poll_interval` until `shutdown` signals `true`.
    #[must_use]
    pub fn spawn_scheduler(
        self: &Arc<Self>,
        mut shutdown: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let service = Arc::clone(self);
        let interval = service.config.poll_interval;
        let wake = Arc::clone(&service.wake);

        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }
                if let Err(err) = service.poll_once(now_timestamp()).await {
                    tracing::warn!(error = %err, "reminder scheduler poll tick failed");
                }
                tokio::select! {
                    () = tokio::time::sleep(interval) => {}
                    () = wake.notified() => {}
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        })
    }

    // ========================================================================
    // VAPID / Web Push Subscriptions / External Channels
    // ========================================================================

    /// Returns the server's VAPID keypair (creating and persisting one if not yet initialized).
    pub async fn vapid_keypair(&self) -> Result<VapidKeypair, ReminderError> {
        Ok(self.store.get_or_create_vapid_keypair().await?)
    }

    /// Validates and persists a browser Web Push subscription for `user_id`.
    pub async fn subscribe_web_push(
        &self,
        user_id: UserId,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        user_agent: Option<&str>,
    ) -> Result<PushSubscriptionRecord, ReminderError> {
        let trimmed_endpoint = endpoint.trim();
        let _ = self
            .config
            .ssrf_policy
            .validate_url_syntax(trimmed_endpoint)?;
        let _ = validate_subscription_keys(p256dh, auth)?;
        let record = self
            .store
            .upsert_push_subscription(
                user_id,
                trimmed_endpoint,
                p256dh.trim(),
                auth.trim(),
                user_agent,
            )
            .await?;
        Ok(record)
    }

    /// Unsubscribes a browser Web Push endpoint belonging to `user_id`.
    pub async fn unsubscribe_web_push(
        &self,
        user_id: UserId,
        endpoint: &str,
    ) -> Result<bool, ReminderError> {
        let trimmed = endpoint.trim();
        if trimmed.is_empty() {
            return Err(ReminderError::BadRequest(
                "endpoint must not be empty".to_string(),
            ));
        }
        Ok(self
            .store
            .delete_push_subscription_by_endpoint(user_id, trimmed)
            .await?)
    }

    /// Validates and creates an external notification channel (`ntfy`, `Gotify`, `Apprise`).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_channel(
        &self,
        user_id: UserId,
        kind: NotificationChannelKind,
        name: &str,
        url: &str,
        auth_token: Option<&str>,
        priority: Option<i32>,
        enabled: bool,
    ) -> Result<NotificationChannelRecord, ReminderError> {
        let clean_name = name.trim();
        if clean_name.is_empty() {
            return Err(ReminderError::BadRequest(
                "channel name must not be empty".to_string(),
            ));
        }
        let clean_url = url.trim();
        let _ = self.config.ssrf_policy.validate_url_syntax(clean_url)?;
        let clean_token = auth_token.map(str::trim).filter(|s| !s.is_empty());

        Ok(self
            .store
            .create_channel(
                user_id,
                kind,
                clean_name,
                clean_url,
                clean_token,
                priority,
                enabled,
            )
            .await?)
    }

    /// Lists all configured external channels for `user_id`.
    pub async fn list_channels(
        &self,
        user_id: UserId,
    ) -> Result<Vec<NotificationChannelRecord>, ReminderError> {
        Ok(self.store.list_channels(user_id).await?)
    }

    /// Deletes a configured external channel owned by `user_id`.
    pub async fn delete_channel(
        &self,
        user_id: UserId,
        channel_id: Uuid,
    ) -> Result<bool, ReminderError> {
        Ok(self.store.delete_channel(user_id, channel_id).await?)
    }

    /// Sends a test notification across the user's configured channels (or a single `channel_id`).
    pub async fn send_test_notification(
        &self,
        user_id: UserId,
        channel_id: Option<Uuid>,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<DispatchReport, ReminderError> {
        let now_ms = now_timestamp();
        let payload = NotificationPayload {
            reminder_id: ReminderId::from_uuid(Uuid::nil()),
            task_id: TaskId::from_uuid(Uuid::nil()),
            title: title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("OpenDing Test Notification")
                .to_string(),
            body: body
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Your reminder delivery pipeline is connected and working.")
                .to_string(),
            url: format!("{}/", self.config.public_url),
            fire_at_utc_ms: now_ms,
            timezone: "UTC".to_string(),
        };

        if let Some(cid) = channel_id {
            let Some(channel) = self.store.get_channel(user_id, cid).await? else {
                return Err(ReminderError::NotFound(format!(
                    "notification channel {cid} not found"
                )));
            };
            let result = self.dispatch_external_channel(&channel, &payload).await;
            return Ok(DispatchReport {
                ws_receivers: 0,
                web_push: Vec::new(),
                channels: vec![result],
            });
        }

        self.dispatch_to_user(user_id, &payload, false).await
    }

    // ========================================================================
    // Snooze & Dismiss (Synced via SyncService::push + ReminderCleared WS)
    // ========================================================================

    /// Snoozes `reminder_id` using a [`SnoozePreset`] or explicit `until_utc_ms`, persists the
    /// synced [`DomainAction::SnoozeReminder`] op through [`SyncService::push`], and broadcasts
    /// [`ReminderWsEvent::ReminderCleared`] to `user:{uid}` so other devices dismiss stale alerts.
    pub async fn snooze_reminder(
        &self,
        auth: &AuthContext,
        reminder_id: ReminderId,
        preset: Option<SnoozePreset>,
        until_utc_ms: Option<Timestamp>,
        timezone_override: Option<&str>,
        now_ms: Timestamp,
    ) -> Result<SnoozeResult, ReminderError> {
        let Some(reminder) = self.repo.get_reminder(reminder_id).await? else {
            return Err(ReminderError::NotFound(format!(
                "reminder {reminder_id} not found"
            )));
        };

        let target_tz = match timezone_override.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tz_str) => {
                IanaTz::new(tz_str).map_err(|err| ReminderError::BadRequest(err.to_string()))?
            }
            None => reminder.timezone.clone(),
        };

        let until = match until_utc_ms {
            Some(explicit) => {
                if explicit.0 <= 0 {
                    return Err(ReminderError::BadRequest(
                        "until_utc_ms must be a positive UTC epoch millisecond timestamp"
                            .to_string(),
                    ));
                }
                explicit
            }
            None => compute_snooze_until(
                now_ms,
                preset.unwrap_or(SnoozePreset::Minutes15),
                &target_tz,
            )?,
        };

        let push_resp = self
            .push_reminder_action(
                auth,
                DomainAction::SnoozeReminder { reminder_id, until },
                now_ms,
            )
            .await?;

        let cleared_ws_receivers = self.ws.publish_cleared(
            auth.user_id,
            reminder_id,
            reminder.task_id,
            ReminderClearReason::Snoozed {
                until_utc_ms: until,
            },
            now_ms,
        );

        self.wake();

        Ok(SnoozeResult {
            reminder_id,
            task_id: reminder.task_id,
            status: "snoozed",
            until_utc_ms: until,
            latest_seq: push_resp.latest_seq,
            cleared_ws_receivers,
        })
    }

    /// Dismisses `reminder_id`, persists the synced [`DomainAction::DismissReminder`] op through
    /// [`SyncService::push`], and broadcasts [`ReminderWsEvent::ReminderCleared`] to `user:{uid}`
    /// so other devices clear stale alerts immediately.
    pub async fn dismiss_reminder(
        &self,
        auth: &AuthContext,
        reminder_id: ReminderId,
        now_ms: Timestamp,
    ) -> Result<DismissResult, ReminderError> {
        let Some(reminder) = self.repo.get_reminder(reminder_id).await? else {
            return Err(ReminderError::NotFound(format!(
                "reminder {reminder_id} not found"
            )));
        };

        let push_resp = self
            .push_reminder_action(auth, DomainAction::DismissReminder { reminder_id }, now_ms)
            .await?;

        let cleared_ws_receivers = self.ws.publish_cleared(
            auth.user_id,
            reminder_id,
            reminder.task_id,
            ReminderClearReason::Dismissed,
            now_ms,
        );

        Ok(DismissResult {
            reminder_id,
            task_id: reminder.task_id,
            status: "dismissed",
            dismissed_at_ms: now_ms,
            latest_seq: push_resp.latest_seq,
            cleared_ws_receivers,
        })
    }

    async fn push_reminder_action(
        &self,
        auth: &AuthContext,
        action: DomainAction,
        now_ms: Timestamp,
    ) -> Result<crate::sync::PushResponse, ReminderError> {
        let envelope = OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id: ActorId::from_uuid(auth.user_id.as_uuid()),
            actor_type: auth.actor_type,
            timestamp_ms: now_ms,
            client_seq: self.client_seq.fetch_add(1, Ordering::Relaxed),
            action,
        };

        let resp = self
            .sync
            .push(
                auth,
                PushRequest {
                    protocol_version: PROTOCOL_VERSION,
                    device_id: "server-reminders".to_string(),
                    ops: vec![envelope],
                },
            )
            .await?;

        if let Some(rej) = resp.rejected.first() {
            return match rej.code.as_str() {
                "permission_denied" | "forbidden" => {
                    Err(ReminderError::Forbidden(rej.reason.clone()))
                }
                "not_found" => Err(ReminderError::NotFound(rej.reason.clone())),
                _ => Err(ReminderError::BadRequest(format!(
                    "{}: {}",
                    rej.code, rej.reason
                ))),
            };
        }

        Ok(resp)
    }

    // ========================================================================
    // Authoritative Due-Reminder Polling & At-Most-Once Dispatch
    // ========================================================================

    /// Scans all active users' tasks with explicit [`opending_core::Reminder`] records, computes
    /// DST-safe `fire_at_utc_ms`, atomically claims `(reminder_id, fire_at_utc_ms)` in the durable
    /// store for at-most-once delivery, and dispatches across WS, Web Push, and external channels.
    ///
    /// Invariant: tasks with only a `deadline` and no explicit `Reminder` NEVER fire notifications.
    pub async fn poll_once(&self, now_ms: Timestamp) -> Result<PollReport, ReminderError> {
        let mut report = PollReport::default();
        let users = self.repo.list_users().await?;

        let mut task_cache: HashMap<TaskId, Option<Task>> = HashMap::new();
        let mut due_candidates: Vec<(UserId, Task, opending_core::Reminder, Timestamp)> =
            Vec::new();

        for user in users {
            if user.disabled_at.is_some() {
                continue;
            }

            let plans = self.repo.list_user_task_plans(user.id, None).await?;
            let mut plan_dates: HashMap<TaskId, opending_core::CalendarDate> = HashMap::new();
            let mut candidate_task_ids: HashSet<TaskId> = HashSet::new();

            for plan in plans {
                candidate_task_ids.insert(plan.task_id);
                if let PlanningBucket::Scheduled(date) = plan.planning {
                    plan_dates.insert(plan.task_id, date);
                }
            }

            let owned_tasks = self.repo.list_tasks_by_owner(user.id, false).await?;
            for task in owned_tasks {
                candidate_task_ids.insert(task.id);
                task_cache.insert(task.id, Some(task));
            }

            for task_id in candidate_task_ids {
                let task = if let Some(cached) = task_cache.get(&task_id) {
                    cached.clone()
                } else {
                    let fetched = self.repo.get_task(task_id).await?;
                    task_cache.insert(task_id, fetched.clone());
                    fetched
                };

                let Some(task) = task else {
                    continue;
                };
                if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
                    continue;
                }

                // Deadlines NEVER automatically generate reminders: only explicit Reminders fire.
                let reminders = self.repo.list_reminders_by_task(task.id).await?;
                if reminders.is_empty() {
                    continue;
                }

                let start_date = plan_dates
                    .get(&task.id)
                    .copied()
                    .or_else(|| task.repeat_occurrence.map(|occ| occ.occurrence_date));

                for reminder in reminders {
                    report.scanned_reminders += 1;

                    let fire_at_utc_ms = match reminder.state {
                        ReminderState::Pending => {
                            let Some(date) = start_date else {
                                continue;
                            };
                            match compute_fire_at_utc(date, reminder.time, &reminder.timezone) {
                                Ok(ts) => ts,
                                Err(err) => {
                                    tracing::warn!(
                                        reminder_id = %reminder.id,
                                        tz = %reminder.timezone,
                                        error = %err,
                                        "skipping reminder with invalid timezone/date"
                                    );
                                    continue;
                                }
                            }
                        }
                        ReminderState::Snoozed { until } => until,
                        ReminderState::Delivered { .. } | ReminderState::Dismissed { .. } => {
                            continue;
                        }
                    };

                    if fire_at_utc_ms <= now_ms {
                        due_candidates.push((user.id, task.clone(), reminder, fire_at_utc_ms));
                    }
                }
            }
        }

        // Group recipients per `(reminder_id, fire_at_utc_ms)` so shared tasks still claim once.
        let mut grouped: HashMap<
            (ReminderId, Timestamp),
            (Task, opending_core::Reminder, Vec<UserId>),
        > = HashMap::new();
        for (user_id, task, reminder, fire_at_utc_ms) in due_candidates {
            let entry = grouped
                .entry((reminder.id, fire_at_utc_ms))
                .or_insert_with(|| (task, reminder, Vec::new()));
            if !entry.2.contains(&user_id) {
                entry.2.push(user_id);
            }
        }

        for ((reminder_id, fire_at_utc_ms), (task, reminder, recipients)) in grouped {
            report.due_count += 1;
            let primary_user = recipients[0];

            let claimed = self
                .store
                .claim_delivery(reminder_id, fire_at_utc_ms, primary_user, task.id, now_ms)
                .await?;
            if !claimed {
                report.skipped_dedup_count += 1;
                continue;
            }

            let payload = NotificationPayload {
                reminder_id,
                task_id: task.id,
                title: task.title.clone(),
                body: if task.notes.trim().is_empty() {
                    format!("Reminder at {} ({})", reminder.time, reminder.timezone)
                } else {
                    task.notes.chars().take(180).collect()
                },
                url: format!("{}/?task={}", self.config.public_url, task.id),
                fire_at_utc_ms,
                timezone: reminder.timezone.to_string(),
            };

            let mut total_ws = 0usize;
            let mut total_wp_ok = 0usize;
            let mut total_ext_ok = 0usize;

            for recipient in recipients {
                let dispatch = self.dispatch_to_user(recipient, &payload, true).await?;
                total_ws += dispatch.ws_receivers;
                total_wp_ok += dispatch.web_push.iter().filter(|r| r.ok).count();
                total_ext_ok += dispatch.channels.iter().filter(|r| r.ok).count();
                report.dead_subscriptions_removed += dispatch
                    .web_push
                    .iter()
                    .filter(|r| r.removed_expired)
                    .count();
            }

            let summary = format!("ws={total_ws},web_push={total_wp_ok},external={total_ext_ok}");
            self.store
                .record_delivery_result(reminder_id, fire_at_utc_ms, now_ms, &summary)
                .await?;

            report.dispatched_count += 1;
        }

        Ok(report)
    }

    async fn dispatch_to_user(
        &self,
        user_id: UserId,
        payload: &NotificationPayload,
        only_enabled_channels: bool,
    ) -> Result<DispatchReport, ReminderError> {
        let ws_receivers = self.ws.publish(
            user_id,
            ReminderWsEvent::ReminderFired {
                reminder_id: payload.reminder_id,
                task_id: payload.task_id,
                title: payload.title.clone(),
                body: payload.body.clone(),
                fire_at_utc_ms: payload.fire_at_utc_ms,
                timezone: payload.timezone.clone(),
                url: payload.url.clone(),
            },
        );

        let subscriptions = self.store.list_push_subscriptions(user_id).await?;
        let mut web_push_results = Vec::with_capacity(subscriptions.len());
        if !subscriptions.is_empty() {
            let vapid = self.store.get_or_create_vapid_keypair().await?;
            for sub in &subscriptions {
                let res = send_web_push(
                    &self.http_client,
                    &self.store,
                    &self.config.ssrf_policy,
                    self.config.http_delivery,
                    &vapid,
                    sub,
                    payload,
                )
                .await;
                web_push_results.push(res);
            }
        }

        let channels = self.store.list_channels(user_id).await?;
        let mut channel_results = Vec::new();
        for ch in channels {
            if only_enabled_channels && !ch.enabled {
                continue;
            }
            let res = self.dispatch_external_channel(&ch, payload).await;
            channel_results.push(res);
        }

        if let Some(metrics) = &self.metrics {
            if ws_receivers > 0 {
                metrics.inc_reminders_dispatched("ws", "delivered");
            }
            for res in &web_push_results {
                let outcome = if res.ok { "delivered" } else { "failed" };
                metrics.inc_reminders_dispatched("web_push", outcome);
            }
            for res in &channel_results {
                let outcome = if res.ok { "delivered" } else { "failed" };
                metrics.inc_reminders_dispatched(res.kind.as_str(), outcome);
            }
        }

        Ok(DispatchReport {
            ws_receivers,
            web_push: web_push_results,
            channels: channel_results,
        })
    }

    async fn dispatch_external_channel(
        &self,
        channel: &NotificationChannelRecord,
        payload: &NotificationPayload,
    ) -> ExternalChannelResult {
        match channel.kind {
            NotificationChannelKind::Ntfy => {
                send_ntfy(
                    &self.http_client,
                    &self.config.ssrf_policy,
                    self.config.http_delivery,
                    channel,
                    payload,
                )
                .await
            }
            NotificationChannelKind::Gotify => {
                send_gotify(
                    &self.http_client,
                    &self.config.ssrf_policy,
                    self.config.http_delivery,
                    channel,
                    payload,
                )
                .await
            }
            NotificationChannelKind::Apprise => {
                send_apprise(
                    &self.http_client,
                    &self.config.ssrf_policy,
                    self.config.http_delivery,
                    channel,
                    payload,
                )
                .await
            }
        }
    }
}
