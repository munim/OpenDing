//! Email-to-Inbox ingestion subsystem:
//! - RFC 822 / `.eml`, JSON (Cloudflare Email Workers, Postmark, generic), and `multipart/form-data`
//!   (Mailgun, Postal) parser with XSS-safe HTML-to-Markdown sanitizer and 64 KB / 1 MB guards.
//! - AES-256-GCM credential encryption (HKDF-SHA256 from `OPENDING_SECRET_KEY`).
//! - Durable `Message-ID` SHA-256 deduplication (`email_ingested_ids`).
//! - Path 1: Authenticated inbound HTTP webhook (`POST /api/v1/inbound/email/{user_secret_slug}`).
//! - Path 2: Async TLS-required IMAP IDLE / polling worker (`ImapClient` + `TlsImapClient`).
//! - Management API (`/api/v1/integrations/email/**`) routing all ingested tasks strictly through
//!   `SyncService::push` with `DomainAction::CreateTask` (`processing: Inbox`,
//!   `actor_type: ActorType::Integration`).

pub mod crypto;
pub mod dedup;
pub mod error;
pub mod imap;
pub mod parse;
pub mod routes;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opending_core::parser::ProjectRef;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, OpId, ProcessingState, TagId,
    TaskId, TaskParent,
};
use time::OffsetDateTime;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope, ScopeSet};
use crate::config::ServerConfig;
use crate::db::{EmailInbox, Repository};
use crate::email_ingest::crypto::EmailCrypto;
use crate::email_ingest::dedup::{DedupOutcome, EmailIngestStore, StoredEmailSettings};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::parse::{InboundEmail, ParseOptions, email_to_task};
use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::sync::{PushRequest, SyncService};

pub use crypto::{
    EMAIL_SLUG_PREFIX, EMAIL_WEBHOOK_SIGNATURE_HEADER, EmailCrypto as CredentialCipher,
    GeneratedWebhookSlug, OPENDING_SECRET_KEY_ENV, compute_hmac_sha256_hex,
    generate_webhook_secret, generate_webhook_slug, hash_webhook_slug, mask_secret_slug,
    verify_hmac_sha256_signature, verify_webhook_slug,
};
pub use dedup::{
    DEFAULT_EMAIL_INGEST_DB_PATH, DedupOutcome as EmailDedupOutcome, EMAIL_INGEST_DB_PATH_ENV,
    EmailIngestStore as DedupStore, StoredImapConfig, derive_sidecar_sqlite_path,
};
pub use error::{EmailErrorBody, EmailIngestError as Error};
pub use imap::{
    DEFAULT_IDLE_TIMEOUT, DEFAULT_IMAP_TLS_PORT, ImapClient, ImapPollContext, ImapPollReport,
    MAX_IMAP_LINE_BYTES, ReconnectBackoff, TlsImapClient, poll_imap_mailbox_once,
    run_imap_worker_loop, validate_and_resolve_imap_host, validate_imap_host_syntax,
};
pub use parse::{
    InboundEmail as ParsedInboundEmail, MAX_BODY_BYTES, MAX_RAW_PAYLOAD_BYTES,
    MultipartEmailFields, ParseOptions as EmailParseOptions, ParsedEmailTask,
    html_to_clean_markdown, matches_plus_address, matches_sender_allowlist, normalize_message_id,
    parse_json_webhook, parse_multipart_fields, parse_rfc822, strip_quotes_and_signature,
    strip_subject_prefixes,
};
pub use routes::{
    EmailInboxView, GetEmailIntegrationResponse, ImapSettingsUpdate, ImapSettingsView,
    InboundEmailResponse, RotateEmailRequest, RotateEmailResponse, UpdateEmailSettingsRequest,
    email_ingest_router,
};

/// Result of attempting to ingest a parsed email into a user's Inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestEmailResult {
    /// Email was newly ingested and committed through `SyncService::push`.
    Ingested {
        /// Newly created Inbox task ID.
        task_id: TaskId,
        /// Finalized task title.
        title: String,
        /// Authoritative server sequence number after `SyncService::push`.
        latest_seq: u64,
    },
    /// Email `Message-ID` was already ingested previously — no duplicate task created.
    Duplicate {
        /// Previously created task ID.
        existing_task_id: TaskId,
    },
}

/// Shared runtime state for the Email-to-Inbox ingestion subsystem.
#[derive(Debug, Clone)]
pub struct EmailIngestState {
    /// AES-256-GCM credential cipher derived via HKDF-SHA256 from `OPENDING_SECRET_KEY`.
    pub crypto: Arc<EmailCrypto>,
    /// Durable `Message-ID` deduplication and extended settings store.
    pub store: Arc<EmailIngestStore>,
    /// Outbound SSRF policy applied to IMAP TLS targets.
    pub ssrf_policy: SsrfPolicy,
    /// Wakeup signal notifying the IMAP supervisor immediately when settings change.
    imap_notify: Arc<Notify>,
    client_seq: Arc<AtomicU64>,
}

/// Default reconciliation interval for the background IMAP worker supervisor.
const IMAP_SUPERVISOR_RECONCILE_INTERVAL: Duration = Duration::from_secs(30);

impl EmailIngestState {
    /// Constructs [`EmailIngestState`] from explicit crypto & store handles.
    #[must_use]
    pub fn new(crypto: EmailCrypto, store: EmailIngestStore) -> Self {
        Self {
            crypto: Arc::new(crypto),
            store: Arc::new(store),
            ssrf_policy: SsrfPolicy::default(),
            imap_notify: Arc::new(Notify::new()),
            client_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Overrides the outbound [`SsrfPolicy`] applied to IMAP connections.
    #[must_use]
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }

    /// Constructs [`EmailIngestState`] from [`ServerConfig`], `OPENDING_SECRET_KEY` (with a
    /// persistent `0o600` key file fallback in the data directory when unset), and [`SsrfPolicy::from_env`].
    #[must_use]
    pub fn from_server_config(config: &ServerConfig) -> Self {
        let store = EmailIngestStore::from_server_database_url(&config.database_url);
        let fallback_key_dir = store
            .file_path()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
        let crypto = EmailCrypto::from_env_with_fallback_dir(fallback_key_dir.as_deref());
        Self::new(crypto, store).with_ssrf_policy(SsrfPolicy::from_env())
    }

    /// Constructs an isolated in-memory [`EmailIngestState`] with a deterministic secret key (for tests).
    pub fn in_memory_with_secret(secret_key: &[u8]) -> Result<Self, EmailIngestError> {
        let crypto = EmailCrypto::from_secret_key(secret_key)?;
        Ok(Self::new(crypto, EmailIngestStore::in_memory()))
    }

    /// Wakes the background IMAP supervisor immediately to reconcile newly saved/deleted IMAP configs.
    pub fn notify_imap_config_changed(&self) {
        self.imap_notify.notify_one();
    }

    /// Spawns a background IMAP supervisor task that reconciles `store.list_imap_enabled()`
    /// periodically and on immediate config-change notifications, managing one TLS IDLE/polling
    /// worker per enabled mailbox and shutting down cleanly when `shutdown` becomes `true`.
    #[must_use]
    pub fn spawn_imap_supervisor(
        &self,
        repo: Arc<dyn Repository>,
        sync: Arc<SyncService>,
        shutdown: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move {
            state.run_imap_supervisor(repo, sync, shutdown).await;
        })
    }

    async fn run_imap_supervisor(
        self,
        repo: Arc<dyn Repository>,
        sync: Arc<SyncService>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        struct ActiveWorker {
            config: StoredImapConfig,
            stop_tx: watch::Sender<bool>,
            handle: JoinHandle<()>,
        }

        let mut active: HashMap<Uuid, ActiveWorker> = HashMap::new();

        loop {
            if *shutdown.borrow() {
                break;
            }

            match self.store.list_imap_enabled().await {
                Ok(enabled_entries) => {
                    let mut desired: HashMap<Uuid, (opending_core::UserId, StoredImapConfig)> =
                        HashMap::new();
                    for (inbox_id, settings) in enabled_entries {
                        if let Some(imap_cfg) = settings.imap.filter(|c| c.enabled) {
                            desired.insert(inbox_id, (settings.user_id, imap_cfg));
                        }
                    }

                    // Stop workers that were removed, disabled, or whose IMAP config changed.
                    let to_stop: Vec<Uuid> = active
                        .iter()
                        .filter_map(|(id, worker)| match desired.get(id) {
                            None => Some(*id),
                            Some((_, cfg)) if cfg != &worker.config => Some(*id),
                            Some(_) => None,
                        })
                        .collect();

                    for id in to_stop {
                        if let Some(worker) = active.remove(&id) {
                            let _ = worker.stop_tx.send(true);
                            let _ = worker.handle.await;
                        }
                    }

                    // Spawn workers for newly enabled or reconfigured inboxes.
                    for (inbox_id, (user_id, imap_cfg)) in desired {
                        if active.contains_key(&inbox_id) {
                            continue;
                        }
                        let (stop_tx, stop_rx) = watch::channel(false);
                        let poll_ctx = ImapPollContext {
                            ingest: self.clone(),
                            repo: Arc::clone(&repo),
                            sync: Arc::clone(&sync),
                        };
                        let policy = self.ssrf_policy;
                        let handle = tokio::spawn(run_imap_worker_loop(
                            poll_ctx,
                            user_id,
                            inbox_id,
                            stop_rx,
                            ReconnectBackoff::default(),
                            move |host, port| async move {
                                let client =
                                    TlsImapClient::connect_with_policy(&host, port, &policy)
                                        .await?;
                                Ok(Box::new(client) as Box<dyn ImapClient>)
                            },
                        ));
                        active.insert(
                            inbox_id,
                            ActiveWorker {
                                config: imap_cfg,
                                stop_tx,
                                handle,
                            },
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "IMAP supervisor failed to list enabled mailboxes");
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(IMAP_SUPERVISOR_RECONCILE_INTERVAL) => {}
                _ = self.imap_notify.notified() => {}
                _ = shutdown.changed() => break,
            }
        }

        // Graceful shutdown: stop and join all active IMAP worker tasks.
        for (_, worker) in active {
            let _ = worker.stop_tx.send(true);
            let _ = worker.handle.await;
        }
    }

    /// Sanitizes, deduplicates, and ingests `email` for `inbox` strictly through `SyncService::push`
    /// with `DomainAction::CreateTask` (`processing: ProcessingState::Inbox`,
    /// `actor_type: ActorType::Integration`), emitting live WebSocket deltas to connected clients.
    pub async fn ingest_email_for_inbox(
        &self,
        repo: &Arc<dyn Repository>,
        sync: &Arc<SyncService>,
        inbox: &EmailInbox,
        settings: &StoredEmailSettings,
        email: &InboundEmail,
        local_today: CalendarDate,
    ) -> Result<IngestEmailResult, EmailIngestError> {
        // Resolve user's existing projects & tags so capture tokens (`#tag`, `@project`) bind cleanly.
        let projects = repo.list_projects_by_owner(inbox.user_id, false).await?;
        let known_projects: Vec<ProjectRef> = projects
            .into_iter()
            .map(|p| ProjectRef {
                id: p.id,
                title: p.title,
            })
            .collect();

        let known_tags: HashMap<String, TagId> = repo
            .list_tags_by_owner(inbox.user_id)
            .await?
            .into_iter()
            .map(|t| (t.name.to_ascii_lowercase(), t.id))
            .collect();

        let parse_opts = ParseOptions {
            strip_reply_forward_prefixes: settings.strip_reply_forward_prefixes,
            parse_capture_tokens: settings.parse_capture_tokens,
            local_today,
            known_projects,
        };

        let parsed = email_to_task(email, &parse_opts)?;

        // Atomically claim (user_id, sha256(message_id)) BEFORE pushing to SyncService.
        let task_id = TaskId::new();
        match self
            .store
            .try_claim_message_id(inbox.user_id, &parsed.message_id, task_id)
            .await?
        {
            DedupOutcome::Duplicate { existing_task_id } => {
                return Ok(IngestEmailResult::Duplicate { existing_task_id });
            }
            DedupOutcome::Accepted => {}
        }

        let mut tag_ids = Vec::new();
        for tag_name in &parsed.tags {
            if let Some(&tid) = known_tags.get(&tag_name.to_ascii_lowercase())
                && !tag_ids.contains(&tid)
            {
                tag_ids.push(tid);
            }
        }

        let mut actions = vec![DomainAction::CreateTask {
            task_id,
            title: parsed.title.clone(),
            notes: parsed.notes,
            processing: ProcessingState::Inbox,
            parent: inbox
                .target_project_id
                .map(|project_id| TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
            deadline: parsed.deadline,
            effort_minutes: parsed.effort_minutes,
            assignee_id: None,
            source_url: None,
            tag_ids,
        }];

        if let Some(when) = parsed.when {
            actions.push(DomainAction::AssignPersonalPlan {
                user_id: inbox.user_id,
                task_id,
                planning: when.planning,
                evening_intent: when.evening_intent,
                today_order: FieldPatch::Unchanged,
            });
        }

        let now = now_timestamp();
        let actor_id = ActorId::from_uuid(inbox.user_id.as_uuid());
        let ops: Vec<OpEnvelope> = actions
            .into_iter()
            .map(|action| OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: OpId::new(),
                actor_id,
                actor_type: ActorType::Integration,
                timestamp_ms: now,
                client_seq: self.client_seq.fetch_add(1, Ordering::Relaxed),
                action,
            })
            .collect();

        let mut scopes = ScopeSet::new();
        scopes.insert(Scope::CaptureInbox);
        scopes.insert(Scope::WriteTasks);
        scopes.insert(Scope::Read);

        let push_auth = AuthContext {
            user_id: inbox.user_id,
            session_id: None,
            token_id: None,
            actor_type: ActorType::Integration,
            scopes,
            forbid_hard_delete: true,
            via_cookie: false,
        };

        let push_result = sync
            .push(
                &push_auth,
                PushRequest {
                    protocol_version: PROTOCOL_VERSION,
                    device_id: format!("email_ingest:{}", inbox.id),
                    ops,
                },
            )
            .await;

        match push_result {
            Ok(resp) => {
                if let Some(rejection) = resp.rejected.first() {
                    // Roll back dedup claim so transient rejections do not silently swallow emails.
                    let _ = self
                        .store
                        .release_message_id(inbox.user_id, &parsed.message_id)
                        .await;
                    return Err(EmailIngestError::Sync(format!(
                        "sync rejected email task ({}): {}",
                        rejection.code, rejection.reason
                    )));
                }
                Ok(IngestEmailResult::Ingested {
                    task_id,
                    title: parsed.title,
                    latest_seq: resp.latest_seq,
                })
            }
            Err(err) => {
                let _ = self
                    .store
                    .release_message_id(inbox.user_id, &parsed.message_id)
                    .await;
                Err(EmailIngestError::from(err))
            }
        }
    }
}

/// Returns today's UTC [`CalendarDate`].
#[must_use]
pub fn current_utc_calendar_date() -> CalendarDate {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let dt = OffsetDateTime::from_unix_timestamp(secs).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    CalendarDate::new(dt.year(), u8::from(dt.month()), dt.day())
        .expect("OffsetDateTime always yields a valid calendar date")
}
