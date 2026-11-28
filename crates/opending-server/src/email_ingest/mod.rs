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
use std::time::{SystemTime, UNIX_EPOCH};

use opending_core::parser::ProjectRef;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, OpId, ProcessingState, TagId,
    TaskId, TaskParent,
};
use time::OffsetDateTime;

use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope, ScopeSet};
use crate::config::ServerConfig;
use crate::db::{EmailInbox, Repository};
use crate::email_ingest::crypto::EmailCrypto;
use crate::email_ingest::dedup::{DedupOutcome, EmailIngestStore, StoredEmailSettings};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::parse::{InboundEmail, ParseOptions, email_to_task};
use crate::sync::{PushRequest, SyncService};

pub use crypto::{
    EMAIL_SLUG_PREFIX, EMAIL_WEBHOOK_SIGNATURE_HEADER, EmailCrypto as CredentialCipher,
    GeneratedWebhookSlug, OPENDING_SECRET_KEY_ENV, compute_hmac_sha256_hex,
    generate_webhook_secret, generate_webhook_slug, hash_webhook_slug, mask_secret_slug,
    verify_hmac_sha256_signature, verify_webhook_slug,
};
pub use dedup::{
    DedupOutcome as EmailDedupOutcome, EmailIngestStore as DedupStore, StoredImapConfig,
};
pub use error::{EmailErrorBody, EmailIngestError as Error};
pub use imap::{
    DEFAULT_IDLE_TIMEOUT, DEFAULT_IMAP_TLS_PORT, ImapClient, ImapPollContext, ImapPollReport,
    ReconnectBackoff, TlsImapClient, poll_imap_mailbox_once, run_imap_worker_loop,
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
    client_seq: Arc<AtomicU64>,
}

impl EmailIngestState {
    /// Constructs [`EmailIngestState`] from explicit crypto & store handles.
    #[must_use]
    pub fn new(crypto: EmailCrypto, store: EmailIngestStore) -> Self {
        Self {
            crypto: Arc::new(crypto),
            store: Arc::new(store),
            client_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Constructs [`EmailIngestState`] from [`ServerConfig`] and `OPENDING_SECRET_KEY`.
    #[must_use]
    pub fn from_server_config(config: &ServerConfig) -> Self {
        let crypto = EmailCrypto::from_env();
        let store = EmailIngestStore::from_server_database_url(&config.database_url);
        Self::new(crypto, store)
    }

    /// Constructs an isolated in-memory [`EmailIngestState`] with a deterministic secret key (for tests).
    pub fn in_memory_with_secret(secret_key: &[u8]) -> Result<Self, EmailIngestError> {
        let crypto = EmailCrypto::from_secret_key(secret_key)?;
        Ok(Self::new(crypto, EmailIngestStore::in_memory()))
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
