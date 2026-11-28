//! Axum HTTP routes for authenticated inbound email webhooks and user Email-to-Inbox management.
//!
//! - `POST /api/v1/inbound/email/{user_secret_slug}` — unauthenticated by cookies/PAT; authenticated
//!   strictly by constant-time SHA-256 secret slug, optional HMAC-SHA256 signature header
//!   (`X-OpenDing-Email-Signature`), and optional sender allowlist.
//! - `GET /api/v1/integrations/email` — returns masked config (NEVER plaintext IMAP password or slug).
//! - `POST /api/v1/integrations/email/rotate` — creates or rotates secret slug (returned ONCE).
//! - `PUT /api/v1/integrations/email/settings` — updates allowlist, token parsing, and encrypted IMAP config.
//! - `DELETE /api/v1/integrations/email/{id}` — deletes an email inbox configuration.

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequest, Multipart, Path, Request, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use opending_core::{ProjectId, TaskId, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope};
use crate::db::EmailInbox;
use crate::email_ingest::crypto::{
    EMAIL_WEBHOOK_SIGNATURE_HEADER, generate_webhook_secret, generate_webhook_slug,
    hash_webhook_slug, verify_hmac_sha256_signature, verify_webhook_slug,
};
use crate::email_ingest::dedup::{StoredEmailSettings, StoredImapConfig};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::imap::{DEFAULT_IMAP_TLS_PORT, validate_imap_host_syntax};
use crate::email_ingest::parse::{
    MAX_RAW_PAYLOAD_BYTES, MultipartEmailFields, matches_sender_allowlist, parse_json_webhook,
    parse_multipart_fields, parse_rfc822,
};
use crate::email_ingest::{IngestEmailResult, current_utc_calendar_date};

/// Safe IMAP settings representation returned by management APIs.
///
/// Plaintext and encrypted IMAP passwords are NEVER serialized in any `GET` or `PUT` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImapSettingsView {
    /// Whether IMAP TLS polling / IDLE is enabled.
    pub enabled: bool,
    /// IMAP server hostname.
    pub host: String,
    /// IMAP TLS port (default 993).
    pub port: u16,
    /// IMAP login username.
    pub username: String,
    /// Indicates whether an encrypted IMAP password is stored (NEVER returns the password itself).
    pub has_password: bool,
    /// Source IMAP folder (e.g. `"INBOX"`).
    pub folder: String,
    /// Optional Archive destination folder (e.g. `"Archive"`).
    pub archive_folder: Option<String>,
    /// Optional recipient plus-address filter (e.g. `"+opending"` or `"me+opending@example.com"`).
    pub plus_address_filter: Option<String>,
    /// Polling interval in seconds.
    pub poll_interval_secs: u64,
    /// Whether IMAP IDLE is enabled.
    pub use_idle: bool,
}

impl From<&StoredImapConfig> for ImapSettingsView {
    fn from(cfg: &StoredImapConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            host: cfg.host.clone(),
            port: cfg.port,
            username: cfg.username.clone(),
            has_password: cfg.password_enc.as_ref().is_some_and(|s| !s.is_empty()),
            folder: cfg.folder.clone(),
            archive_folder: cfg.archive_folder.clone(),
            plus_address_filter: cfg.plus_address_filter.clone(),
            poll_interval_secs: cfg.poll_interval_secs,
            use_idle: cfg.use_idle,
        }
    }
}

/// Safe public view of a user's Email-to-Inbox configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailInboxView {
    /// Unique email inbox record identifier.
    pub id: Uuid,
    /// Human-readable label.
    pub label: String,
    /// Optional target project ID (`None` routes to Inbox).
    pub target_project_id: Option<ProjectId>,
    /// Whether inbound email ingestion is enabled.
    pub enabled: bool,
    /// Masked secret slug preview (e.g. `od_eml_abcd••••wxyz`).
    pub masked_slug_preview: String,
    /// Preview webhook URL with masked slug (never contains full secret).
    pub webhook_url_preview: String,
    /// Whether an HMAC-SHA256 webhook signing secret is configured.
    pub has_webhook_secret: bool,
    /// Allowed sender emails / domains (empty = allow all senders).
    pub sender_allowlist: Vec<String>,
    /// Whether `Re:` / `Fwd:` prefixes are stripped from email subjects.
    pub strip_reply_forward_prefixes: bool,
    /// Whether capture tokens (`#tag`, `~effort`, deadline, schedule) are parsed from subjects.
    pub parse_capture_tokens: bool,
    /// Optional IMAP TLS mailbox configuration (NEVER contains password).
    pub imap: Option<ImapSettingsView>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Response returned by `GET /api/v1/integrations/email`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetEmailIntegrationResponse {
    /// Active email inbox config for the user, if configured.
    pub inbox: Option<EmailInboxView>,
    /// Public base URL of the OpenDing server for webhook / Cloudflare Worker snippet display.
    pub public_url: String,
}

/// Optional body for `POST /api/v1/integrations/email/rotate`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RotateEmailRequest {
    /// Optional custom label when creating or updating the inbox.
    #[serde(default)]
    pub label: Option<String>,
    /// When `true`, also generates/rotates an HMAC-SHA256 webhook signing secret (returned ONCE).
    #[serde(default)]
    pub rotate_webhook_secret: bool,
}

/// Response returned ONCE by `POST /api/v1/integrations/email/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateEmailResponse {
    /// Updated masked inbox view.
    pub inbox: EmailInboxView,
    /// Newly generated secret slug (returned ONCE — never stored in plaintext).
    pub secret_slug: String,
    /// Full inbound webhook URL including `secret_slug` (returned ONCE).
    pub webhook_url: String,
    /// Newly generated HMAC-SHA256 signing secret when `rotate_webhook_secret` was requested (returned ONCE).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
}

/// Partial IMAP configuration update submitted to `PUT /api/v1/integrations/email/settings`.
#[derive(Debug, Clone, Deserialize)]
pub struct ImapSettingsUpdate {
    /// Enable or disable IMAP TLS polling/IDLE.
    pub enabled: bool,
    /// IMAP server hostname.
    pub host: String,
    /// IMAP TLS port (defaults to 993 if omitted).
    #[serde(default = "default_imap_port")]
    pub port: u16,
    /// IMAP login username.
    pub username: String,
    /// Optional plaintext IMAP password; encrypted with AES-256-GCM before storage.
    /// When omitted (`None`), any previously stored encrypted password is preserved.
    #[serde(default)]
    pub password: Option<String>,
    /// Mailbox folder to poll (defaults to `"INBOX"`).
    #[serde(default = "default_imap_folder")]
    pub folder: String,
    /// Optional destination folder for archiving ingested emails.
    #[serde(default)]
    pub archive_folder: Option<String>,
    /// Optional recipient plus-address filter.
    #[serde(default)]
    pub plus_address_filter: Option<String>,
    /// Polling interval in seconds (clamped to `15..=900`).
    #[serde(default = "default_poll_interval")]
    pub poll_interval_secs: u64,
    /// Whether to use IMAP IDLE.
    #[serde(default = "default_true")]
    pub use_idle: bool,
}

const fn default_imap_port() -> u16 {
    DEFAULT_IMAP_TLS_PORT
}

fn default_imap_folder() -> String {
    "INBOX".to_string()
}

const fn default_poll_interval() -> u64 {
    60
}

const fn default_true() -> bool {
    true
}

/// Request body for `PUT /api/v1/integrations/email/settings`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateEmailSettingsRequest {
    /// Optional human-readable label.
    #[serde(default)]
    pub label: Option<String>,
    /// Enable or disable inbound ingestion.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Optional default project ID (`Some(None)` clears, `None` unchanged).
    #[serde(default)]
    pub target_project_id: Option<Option<ProjectId>>,
    /// Replacement sender allowlist (case-insensitive emails or `@domain` / `domain`).
    #[serde(default)]
    pub sender_allowlist: Option<Vec<String>>,
    /// Strip `Re:` / `Fwd:` prefixes from email subjects.
    #[serde(default)]
    pub strip_reply_forward_prefixes: Option<bool>,
    /// Parse capture tokens (`#tag`, `~effort`, deadline, schedule) from subjects.
    #[serde(default)]
    pub parse_capture_tokens: Option<bool>,
    /// Optional HMAC-SHA256 webhook signing secret (`Some("")` clears, `Some(val)` encrypts & stores).
    #[serde(default)]
    pub webhook_secret: Option<String>,
    /// Optional IMAP TLS configuration update.
    #[serde(default)]
    pub imap: Option<ImapSettingsUpdate>,
}

/// JSON response returned by `POST /api/v1/inbound/email/{user_secret_slug}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundEmailResponse {
    /// `"ingested"` for newly created task, `"duplicate"` for idempotent retry.
    pub status: String,
    /// Created (or previously created) Inbox task identifier.
    pub task_id: TaskId,
    /// `true` when deduplicated via `Message-ID` store without creating a second task.
    pub deduplicated: bool,
    /// Latest sync sequence number (`None` when deduplicated).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_seq: Option<u64>,
}

/// Builds the complete Axum router for inbound email webhooks and email integration management.
pub fn email_ingest_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/inbound/email/{user_secret_slug}",
            post(inbound_email_webhook_handler),
        )
        .route(
            "/api/v1/integrations/email",
            get(get_email_integration_handler),
        )
        .route(
            "/api/v1/integrations/email/rotate",
            post(rotate_email_integration_handler),
        )
        .route(
            "/api/v1/integrations/email/settings",
            put(update_email_settings_handler),
        )
        .route(
            "/api/v1/integrations/email/{id}",
            delete(delete_email_integration_handler),
        )
}

fn build_webhook_url(public_url: &str, slug: &str) -> String {
    let base = public_url.trim().trim_end_matches('/');
    format!("{base}/api/v1/inbound/email/{slug}")
}

fn build_inbox_view(
    public_url: &str,
    inbox: &EmailInbox,
    settings: Option<&StoredEmailSettings>,
) -> EmailInboxView {
    let masked = settings
        .map(|s| s.masked_slug_preview.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "od_eml_••••".to_string());

    EmailInboxView {
        id: inbox.id,
        label: inbox.label.clone(),
        target_project_id: inbox.target_project_id,
        enabled: inbox.enabled,
        webhook_url_preview: build_webhook_url(public_url, &masked),
        masked_slug_preview: masked,
        has_webhook_secret: settings
            .and_then(|s| s.webhook_secret_enc.as_ref())
            .is_some_and(|v| !v.is_empty()),
        sender_allowlist: settings
            .map(|s| s.sender_allowlist.clone())
            .unwrap_or_default(),
        strip_reply_forward_prefixes: settings.is_none_or(|s| s.strip_reply_forward_prefixes),
        parse_capture_tokens: settings.is_none_or(|s| s.parse_capture_tokens),
        imap: settings
            .and_then(|s| s.imap.as_ref())
            .map(ImapSettingsView::from),
        created_at: inbox.created_at,
        updated_at: inbox.updated_at,
    }
}

/// `POST /api/v1/inbound/email/{user_secret_slug}`
///
/// Accepts raw RFC 822 / `.eml`, structured JSON (Cloudflare Email Workers, Postmark, generic),
/// or `multipart/form-data` (Mailgun, Postal), verifies the secret slug via SHA-256 + constant-time
/// comparison, validates optional HMAC-SHA256 signature & sender allowlist, deduplicates on
/// `(user_id, sha256(message_id))`, and routes through `SyncService::push` as `ActorType::Integration`.
async fn inbound_email_webhook_handler(
    State(state): State<AppState>,
    Path(user_secret_slug): Path<String>,
    request: Request,
) -> Result<(StatusCode, Json<InboundEmailResponse>), EmailIngestError> {
    let trimmed_slug = user_secret_slug.trim();
    if trimmed_slug.is_empty() {
        return Err(EmailIngestError::unauthorized(
            "invalid_email_slug",
            "missing inbound email secret slug",
        ));
    }

    // 1. Lookup EmailInbox via SHA-256 hash + explicit constant-time verification.
    let slug_hash = hash_webhook_slug(trimmed_slug);
    let inbox = state
        .repo
        .get_email_inbox_by_token_hash(&slug_hash)
        .await?
        .ok_or_else(|| {
            EmailIngestError::unauthorized(
                "invalid_email_slug",
                "invalid or unknown inbound email address",
            )
        })?;

    if !verify_webhook_slug(trimmed_slug, &inbox.address_token_hash) || !inbox.enabled {
        return Err(EmailIngestError::unauthorized(
            "invalid_email_slug",
            "invalid or disabled inbound email address",
        ));
    }

    // 2. Load extended settings (allowlist, HMAC secret, parse flags).
    let settings = state
        .email_ingest
        .store
        .get_settings(inbox.id)
        .await?
        .unwrap_or_else(|| StoredEmailSettings::new(inbox.user_id, "od_eml_••••".to_string()));

    // 3. Buffer raw body with strict 1 MiB limit BEFORE parsing or HMAC verification.
    let (parts, body) = request.into_parts();
    let raw_bytes = to_bytes(body, MAX_RAW_PAYLOAD_BYTES).await.map_err(|_| {
        EmailIngestError::payload_too_large(
            "payload_too_large",
            format!("inbound email payload exceeds maximum {MAX_RAW_PAYLOAD_BYTES} bytes"),
        )
    })?;

    // 4. Optional HMAC-SHA256 webhook signature verification (`X-OpenDing-Email-Signature`).
    if let Some(ref enc_secret) = settings.webhook_secret_enc
        && !enc_secret.is_empty()
    {
        let secret = state.email_ingest.crypto.decrypt_secret(enc_secret)?;
        let sig_header = parts
            .headers
            .get(EMAIL_WEBHOOK_SIGNATURE_HEADER)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                EmailIngestError::unauthorized(
                    "missing_webhook_signature",
                    format!("missing required {EMAIL_WEBHOOK_SIGNATURE_HEADER} header"),
                )
            })?;
        if !verify_hmac_sha256_signature(&secret, &raw_bytes, sig_header) {
            return Err(EmailIngestError::unauthorized(
                "invalid_webhook_signature",
                "invalid HMAC-SHA256 webhook signature",
            ));
        }
    }

    // 5. Parse inbound email according to Content-Type (JSON / multipart / RFC 822).
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let inbound_email = if content_type.starts_with("multipart/form-data") {
        let reconstructed = Request::from_parts(parts, Body::from(raw_bytes));
        let mut multipart = Multipart::from_request(reconstructed, &())
            .await
            .map_err(|err| {
                EmailIngestError::bad_request(
                    "invalid_multipart",
                    format!("invalid multipart/form-data email payload: {err}"),
                )
            })?;
        let mut fields = MultipartEmailFields::default();
        let mut total_field_bytes = 0usize;
        while let Some(field) = multipart.next_field().await.map_err(|err| {
            EmailIngestError::bad_request(
                "invalid_multipart",
                format!("failed to read multipart field: {err}"),
            )
        })? {
            let name = field.name().unwrap_or_default().to_ascii_lowercase();
            let data = field.bytes().await.map_err(|err| {
                EmailIngestError::bad_request(
                    "invalid_multipart",
                    format!("failed to read multipart field bytes: {err}"),
                )
            })?;
            total_field_bytes = total_field_bytes.saturating_add(data.len());
            if total_field_bytes > MAX_RAW_PAYLOAD_BYTES {
                return Err(EmailIngestError::payload_too_large(
                    "payload_too_large",
                    format!(
                        "multipart email payload exceeds maximum {MAX_RAW_PAYLOAD_BYTES} bytes"
                    ),
                ));
            }
            if matches!(name.as_str(), "body-mime" | "raw_message" | "raw" | "email") {
                fields.raw_mime = Some(data.to_vec());
            } else {
                fields.insert(name, String::from_utf8_lossy(&data).into_owned());
            }
        }
        parse_multipart_fields(fields)?
    } else if content_type.contains("application/json") || content_type.contains("+json") {
        parse_json_webhook(&raw_bytes)?
    } else if content_type.contains("message/rfc822")
        || content_type.starts_with("text/plain")
        || content_type.contains("application/octet-stream")
    {
        parse_rfc822(&raw_bytes)?
    } else {
        // Fallback sniff: JSON starts with '{', otherwise parse as RFC 822.
        let trimmed_start = raw_bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
        if trimmed_start == Some(b'{') {
            parse_json_webhook(&raw_bytes)?
        } else {
            parse_rfc822(&raw_bytes)?
        }
    };

    // 6. Enforce optional sender allowlist (case-insensitive email/domain match -> 403).
    if !matches_sender_allowlist(&inbound_email.from, &settings.sender_allowlist) {
        return Err(EmailIngestError::forbidden(
            "sender_not_allowed",
            "sender address is not permitted by this inbox's allowlist",
        ));
    }

    // 7. Deduplicate and route through SyncService::push (emitting live WS deltas).
    let today = current_utc_calendar_date();
    match state
        .email_ingest
        .ingest_email_for_inbox(
            &state.repo,
            &state.sync,
            &inbox,
            &settings,
            &inbound_email,
            today,
        )
        .await?
    {
        IngestEmailResult::Ingested {
            task_id,
            latest_seq,
            ..
        } => Ok((
            StatusCode::CREATED,
            Json(InboundEmailResponse {
                status: "ingested".to_string(),
                task_id,
                deduplicated: false,
                latest_seq: Some(latest_seq),
            }),
        )),
        IngestEmailResult::Duplicate { existing_task_id } => Ok((
            StatusCode::OK,
            Json(InboundEmailResponse {
                status: "duplicate".to_string(),
                task_id: existing_task_id,
                deduplicated: true,
                latest_seq: None,
            }),
        )),
    }
}

/// `GET /api/v1/integrations/email`
async fn get_email_integration_handler(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<GetEmailIntegrationResponse>, EmailIngestError> {
    auth.require_any_scope(&[Scope::Read, Scope::Sync, Scope::Admin])?;

    let inboxes = state.repo.list_email_inboxes(auth.user_id).await?;
    let view = if let Some(inbox) = inboxes.first() {
        let settings = state.email_ingest.store.get_settings(inbox.id).await?;
        Some(build_inbox_view(
            &state.config.public_url,
            inbox,
            settings.as_ref(),
        ))
    } else {
        None
    };

    Ok(Json(GetEmailIntegrationResponse {
        inbox: view,
        public_url: state.config.public_url.clone(),
    }))
}

/// `POST /api/v1/integrations/email/rotate`
async fn rotate_email_integration_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    body: Option<Json<RotateEmailRequest>>,
) -> Result<(StatusCode, Json<RotateEmailResponse>), EmailIngestError> {
    auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])?;

    let req = body.map(|Json(v)| v).unwrap_or_default();
    let now = now_timestamp();
    let generated = generate_webhook_slug();

    let existing_list = state.repo.list_email_inboxes(auth.user_id).await?;
    let is_new = existing_list.is_empty();

    let inbox = if let Some(mut existing) = existing_list.into_iter().next() {
        existing.address_token_hash = generated.hash.clone();
        if let Some(label) = req
            .label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            existing.label = label;
        }
        existing.enabled = true;
        existing.updated_at = now;
        existing
    } else {
        EmailInbox {
            id: Uuid::now_v7(),
            user_id: auth.user_id,
            address_token_hash: generated.hash.clone(),
            label: req
                .label
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Default Email-to-Inbox".to_string()),
            target_project_id: None,
            enabled: true,
            created_at: now,
            updated_at: now,
        }
    };

    state.repo.upsert_email_inbox(&inbox).await?;

    let mut settings = state
        .email_ingest
        .store
        .get_settings(inbox.id)
        .await?
        .unwrap_or_else(|| {
            StoredEmailSettings::new(auth.user_id, generated.masked_preview.clone())
        });
    settings.user_id = auth.user_id;
    settings.masked_slug_preview = generated.masked_preview.clone();

    let rotated_webhook_secret = if req.rotate_webhook_secret {
        let plain = generate_webhook_secret();
        settings.webhook_secret_enc = Some(state.email_ingest.crypto.encrypt_secret(&plain)?);
        Some(plain)
    } else {
        None
    };

    state
        .email_ingest
        .store
        .upsert_settings(inbox.id, &settings)
        .await?;

    let view = build_inbox_view(&state.config.public_url, &inbox, Some(&settings));
    let webhook_url = build_webhook_url(&state.config.public_url, &generated.plaintext);

    Ok((
        if is_new {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(RotateEmailResponse {
            inbox: view,
            secret_slug: generated.plaintext,
            webhook_url,
            webhook_secret: rotated_webhook_secret,
        }),
    ))
}

/// `PUT /api/v1/integrations/email/settings`
async fn update_email_settings_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpdateEmailSettingsRequest>,
) -> Result<Json<EmailInboxView>, EmailIngestError> {
    auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])?;

    let now = now_timestamp();
    let existing_list = state.repo.list_email_inboxes(auth.user_id).await?;
    let existing_inbox = existing_list.into_iter().next();

    let existing_settings = match existing_inbox.as_ref() {
        Some(existing) => state.email_ingest.store.get_settings(existing.id).await?,
        None => None,
    };

    // 1. Validate ALL inputs (including IMAP host SSRF rules & required credentials) BEFORE
    //    performing any database write so invalid requests never leave partial writes.
    let validated_webhook_secret_enc = match req.webhook_secret {
        Some(secret) => {
            let trimmed = secret.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(state.email_ingest.crypto.encrypt_secret(trimmed)?))
            }
        }
        None => None,
    };

    let validated_imap = if let Some(imap_update) = req.imap {
        let trimmed_host = imap_update.host.trim();
        if !trimmed_host.is_empty() || imap_update.enabled {
            validate_imap_host_syntax(trimmed_host, &state.email_ingest.ssrf_policy)?;
        }
        if imap_update.enabled {
            if imap_update.username.trim().is_empty() {
                return Err(EmailIngestError::bad_request(
                    "invalid_imap_username",
                    "IMAP username is required when IMAP polling is enabled",
                ));
            }
            if imap_update.port == 0 {
                return Err(EmailIngestError::bad_request(
                    "invalid_imap_port",
                    "IMAP TLS port must be between 1 and 65535",
                ));
            }
        }

        let existing_password_enc = existing_settings
            .as_ref()
            .and_then(|s| s.imap.as_ref())
            .and_then(|existing| existing.password_enc.clone());

        let password_enc = match imap_update.password {
            Some(pw) if !pw.is_empty() => Some(state.email_ingest.crypto.encrypt_secret(&pw)?),
            _ => existing_password_enc,
        };

        if imap_update.enabled && password_enc.is_none() {
            return Err(EmailIngestError::bad_request(
                "missing_imap_password",
                "IMAP password is required when enabling IMAP polling",
            ));
        }

        let folder = {
            let trimmed = imap_update.folder.trim();
            if trimmed.is_empty() {
                "INBOX".to_string()
            } else {
                trimmed.to_string()
            }
        };

        let archive_folder = imap_update
            .archive_folder
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let plus_address_filter = imap_update
            .plus_address_filter
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Some(StoredImapConfig {
            enabled: imap_update.enabled,
            host: trimmed_host.to_string(),
            port: imap_update.port,
            username: imap_update.username.trim().to_string(),
            password_enc,
            folder,
            archive_folder,
            plus_address_filter,
            poll_interval_secs: imap_update.poll_interval_secs.clamp(15, 900),
            use_idle: imap_update.use_idle,
        })
    } else {
        None
    };

    // 2. All validation passed — apply updates to EmailInbox and StoredEmailSettings.
    let (mut inbox, mut settings) = if let Some(existing) = existing_inbox {
        let s = existing_settings
            .unwrap_or_else(|| StoredEmailSettings::new(auth.user_id, "od_eml_••••".to_string()));
        (existing, s)
    } else {
        let generated = generate_webhook_slug();
        let created = EmailInbox {
            id: Uuid::now_v7(),
            user_id: auth.user_id,
            address_token_hash: generated.hash,
            label: "Default Email-to-Inbox".to_string(),
            target_project_id: None,
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        let init_settings = StoredEmailSettings::new(auth.user_id, generated.masked_preview);
        (created, init_settings)
    };

    if let Some(label) = req.label {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            inbox.label = trimmed.to_string();
        }
    }
    if let Some(enabled) = req.enabled {
        inbox.enabled = enabled;
    }
    if let Some(target_project) = req.target_project_id {
        inbox.target_project_id = target_project;
    }
    inbox.updated_at = now;

    settings.user_id = auth.user_id;
    if let Some(allowlist) = req.sender_allowlist {
        settings.sender_allowlist = normalize_allowlist(allowlist);
    }
    if let Some(strip) = req.strip_reply_forward_prefixes {
        settings.strip_reply_forward_prefixes = strip;
    }
    if let Some(parse_tokens) = req.parse_capture_tokens {
        settings.parse_capture_tokens = parse_tokens;
    }
    if let Some(next_wh) = validated_webhook_secret_enc {
        settings.webhook_secret_enc = next_wh;
    }
    if let Some(imap_cfg) = validated_imap {
        settings.imap = Some(imap_cfg);
    }

    state.repo.upsert_email_inbox(&inbox).await?;
    state
        .email_ingest
        .store
        .upsert_settings(inbox.id, &settings)
        .await?;

    state.email_ingest.notify_imap_config_changed();

    Ok(Json(build_inbox_view(
        &state.config.public_url,
        &inbox,
        Some(&settings),
    )))
}

/// `DELETE /api/v1/integrations/email/{id}`
async fn delete_email_integration_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, EmailIngestError> {
    auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])?;

    let owned = state
        .repo
        .list_email_inboxes(auth.user_id)
        .await?
        .into_iter()
        .any(|inbox| inbox.id == id);

    if !owned {
        return Err(EmailIngestError::not_found(
            "email_inbox_not_found",
            "email inbox configuration not found",
        ));
    }

    let _ = state.repo.delete_email_inbox(id).await?;
    state.email_ingest.store.delete_settings(id).await?;
    state.email_ingest.notify_imap_config_changed();
    Ok(StatusCode::NO_CONTENT)
}

fn normalize_allowlist(entries: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for entry in entries {
        let clean = entry.trim().to_ascii_lowercase();
        if clean.is_empty() {
            continue;
        }
        if !normalized.contains(&clean) {
            normalized.push(clean);
        }
    }
    normalized
}
