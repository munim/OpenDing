//! Read-only external calendar sync (RFC 5545 `.ics` + CalDAV `REPORT calendar-query`) and
//! revocable outbound `.ics` feed generation (`/api/v1/calendar/*`).

pub mod crypto;
pub mod ics_parse;
pub mod inbound;
pub mod outbound;
pub mod routes;
pub mod store;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use opending_core::{CalendarDate, Timestamp, UserId};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::calendar_sync::crypto::{CryptoError, decrypt_secret, encrypt_secret, key_from_env};
use crate::calendar_sync::ics_parse::ExpansionWindow;
use crate::calendar_sync::inbound::{
    CALENDAR_POLL_INTERVAL_SECS_ENV, CaldavCredentials, DEFAULT_CALENDAR_POLL_INTERVAL,
    InboundFetchError, InboundFetchOutcome, build_calendar_http_client, fetch_caldav_feed,
    fetch_ics_feed, spawn_poller_loop, today_utc_date, validate_calendar_feed_url,
};
use crate::calendar_sync::outbound::{
    OutboundFeedOptions, RenderedOutboundFeed, authenticate_outbound_token,
    build_outbound_feed_for_user, generate_outbound_token,
};
use crate::calendar_sync::store::{
    CachedCalendarEvent, CalendarFeedMeta, CalendarStore, CalendarStoreError, DEFAULT_FEED_COLOR,
    InboundFeedKind, OutboundFeedScope,
};
use crate::config::ServerConfig;
use crate::db::{CalendarFeed, CalendarFeedDirection, DbError, Repository};
use crate::reminders::channels::ssrf::SsrfPolicy;

pub use routes::calendar_sync_router;

/// Errors returned by [`CalendarSyncService`].
#[derive(Debug, Error)]
pub enum CalendarSyncError {
    /// Core database repository error.
    #[error("repository error: {0}")]
    Repo(#[from] DbError),
    /// Calendar metadata/cache store error.
    #[error("calendar store error: {0}")]
    Store(#[from] CalendarStoreError),
    /// Credential encryption/decryption error.
    #[error("credential crypto error: {0}")]
    Crypto(#[from] CryptoError),
    /// Upstream inbound fetch or SSRF error.
    #[error("inbound calendar fetch failed: {0}")]
    Inbound(#[from] InboundFetchError),
    /// Target feed not found (or not owned by caller).
    #[error("not found: {0}")]
    NotFound(String),
    /// Insufficient scope or permissions.
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// Invalid client input.
    #[error("bad request: {0}")]
    BadRequest(String),
}

/// Runtime configuration for [`CalendarSyncService`].
#[derive(Debug, Clone)]
pub struct CalendarSyncConfig {
    /// Background polling interval for enabled inbound feeds (default 15 minutes).
    pub poll_interval: Duration,
    /// Externally reachable base URL used to construct outbound `.ics` subscription links.
    pub public_url: String,
    /// Outbound SSRF policy (`OPENDING_ALLOW_PRIVATE_WEBHOOKS`).
    pub ssrf_policy: SsrfPolicy,
    /// Optional explicit 32-byte AES-256-GCM key derived from `OPENDING_SECRET_KEY`.
    pub encryption_key: Option<[u8; 32]>,
}

impl CalendarSyncConfig {
    /// Derives [`CalendarSyncConfig`] from [`ServerConfig`] and environment variables.
    #[must_use]
    pub fn from_server_config(server: &ServerConfig) -> Self {
        let poll_interval = std::env::var(CALENDAR_POLL_INTERVAL_SECS_ENV)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&secs| secs >= 1)
            .map_or(DEFAULT_CALENDAR_POLL_INTERVAL, Duration::from_secs);

        Self {
            poll_interval,
            public_url: server.public_url.trim_end_matches('/').to_string(),
            ssrf_policy: SsrfPolicy::from_env(),
            encryption_key: key_from_env(),
        }
    }
}

/// Public API view of an inbound external calendar feed (plaintext CalDAV password is NEVER returned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundFeedSummary {
    /// Unique feed identifier.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Protocol kind (`ics` or `caldav`).
    pub kind: InboundFeedKind,
    /// Remote subscription URL.
    pub url: String,
    /// Display dot color (`#rrggbb`).
    pub color: String,
    /// Whether this feed is enabled for polling and agenda display.
    pub enabled: bool,
    /// Optional CalDAV username (never password).
    pub caldav_username: Option<String>,
    /// `true` when encrypted CalDAV credentials are stored.
    pub has_credentials: bool,
    /// Last received HTTP ETag.
    pub etag: Option<String>,
    /// Last successful sync timestamp (UTC epoch ms).
    pub last_synced_at: Option<Timestamp>,
    /// Last sync error message (if any).
    pub last_error: Option<String>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Outcome returned by `POST /api/v1/calendar/feeds/{id}/refresh`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshFeedResult {
    /// Updated feed summary.
    pub feed: InboundFeedSummary,
    /// `"updated"` when new events were fetched, `"not_modified"` on HTTP 304 short-circuit.
    pub status: String,
    /// Number of events cached for this feed (0 when unchanged or empty; on `not_modified`, previous cache kept).
    pub event_count: usize,
    /// `true` if parser hit a DoS expansion cap.
    pub truncated: bool,
}

/// Outbound `.ics` feed configuration returned by `GET` and `PATCH /api/v1/calendar/outbound`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundFeedStatus {
    /// `true` when a revocable secret token has been provisioned.
    pub configured: bool,
    /// Whether the outbound feed is currently active.
    pub enabled: bool,
    /// Export scope (`scheduled_and_deadlines` or `deadlines_only`).
    pub scope: OutboundFeedScope,
    /// Whether task `DESCRIPTION` notes are included (defaults to `false`).
    pub include_notes: bool,
    /// Full copyable `.ics` subscription URL when configured.
    pub feed_url: Option<String>,
    /// Last update timestamp (UTC epoch ms).
    pub updated_at: Option<Timestamp>,
}

/// Response returned by `POST /api/v1/calendar/outbound/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateOutboundResult {
    /// Always `true`.
    pub configured: bool,
    /// Whether the outbound feed is enabled.
    pub enabled: bool,
    /// Export scope.
    pub scope: OutboundFeedScope,
    /// Whether task notes are included (default `false`).
    pub include_notes: bool,
    /// Newly generated revocable secret token.
    pub token: String,
    /// Full copyable `.ics` subscription URL.
    pub feed_url: String,
    /// Update timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Input for creating an inbound `.ics` or CalDAV calendar feed.
#[derive(Debug, Clone)]
pub struct CreateInboundFeedInput {
    /// Display name.
    pub name: String,
    /// Feed protocol kind (`ics` or `caldav`).
    pub kind: InboundFeedKind,
    /// Remote subscription URL.
    pub url: String,
    /// Optional hex color (`#rrggbb`).
    pub color: Option<String>,
    /// Whether enabled (default `true`).
    pub enabled: bool,
    /// Optional CalDAV username.
    pub caldav_username: Option<String>,
    /// Optional CalDAV password (encrypted immediately with AES-256-GCM).
    pub caldav_password: Option<String>,
}

/// Input for updating an inbound calendar feed.
#[derive(Debug, Clone, Default)]
pub struct UpdateInboundFeedInput {
    /// Optional new display name.
    pub name: Option<String>,
    /// Optional new enabled toggle.
    pub enabled: Option<bool>,
    /// Optional new hex color.
    pub color: Option<String>,
    /// Optional new CalDAV username.
    pub caldav_username: Option<String>,
    /// Optional new CalDAV password (encrypted with AES-256-GCM; empty clears credentials).
    pub caldav_password: Option<String>,
}

/// Input for updating outbound `.ics` feed settings.
#[derive(Debug, Clone, Default)]
pub struct UpdateOutboundFeedInput {
    /// Optional enabled toggle.
    pub enabled: Option<bool>,
    /// Optional export scope.
    pub scope: Option<OutboundFeedScope>,
    /// Optional `include_notes` toggle.
    pub include_notes: Option<bool>,
}

/// Unified service coordinating inbound ICS/CalDAV sync, cached agenda queries, and
/// outbound revocable `.ics` feed generation.
#[derive(Debug)]
pub struct CalendarSyncService {
    repo: Arc<dyn Repository>,
    store: CalendarStore,
    config: CalendarSyncConfig,
    http_client: Client,
}

impl CalendarSyncService {
    /// Constructs a [`CalendarSyncService`] with explicit dependencies (ideal for tests).
    pub fn new(
        repo: Arc<dyn Repository>,
        store: CalendarStore,
        config: CalendarSyncConfig,
    ) -> Result<Self, CalendarSyncError> {
        let http_client = build_calendar_http_client(config.ssrf_policy)?;
        Ok(Self {
            repo,
            store,
            config,
            http_client,
        })
    }

    /// Constructs a [`CalendarSyncService`] derived from [`ServerConfig`].
    #[must_use]
    pub fn from_server_config(server: &ServerConfig, repo: Arc<dyn Repository>) -> Self {
        let config = CalendarSyncConfig::from_server_config(server);
        let store = CalendarStore::from_server_config(server);
        let http_client = build_calendar_http_client(config.ssrf_policy)
            .expect("building SSRF-safe reqwest client with rustls must succeed");
        Self {
            repo,
            store,
            config,
            http_client,
        }
    }

    /// Returns a reference to the underlying [`CalendarStore`].
    #[must_use]
    pub const fn store(&self) -> &CalendarStore {
        &self.store
    }

    /// Spawns the 15-minute background poller refreshing all enabled inbound feeds until shutdown.
    pub fn spawn_poller(self: &Arc<Self>, shutdown_rx: watch::Receiver<bool>) -> JoinHandle<()> {
        let svc = Arc::clone(self);
        spawn_poller_loop(self.config.poll_interval, shutdown_rx, move || {
            let svc = Arc::clone(&svc);
            async move {
                svc.poll_all_enabled_feeds().await;
            }
        })
    }

    /// Refreshes every enabled inbound feed across all users (called by the background poller).
    pub async fn poll_all_enabled_feeds(&self) {
        let users = match self.repo.list_users().await {
            Ok(u) => u,
            Err(err) => {
                tracing::warn!(error = %err, "calendar poller failed to list users");
                return;
            }
        };

        let window = ExpansionWindow::rolling_from(today_utc_date());
        for user in users {
            let feeds = match self.repo.list_calendar_feeds(user.id).await {
                Ok(f) => f,
                Err(err) => {
                    tracing::warn!(error = %err, user_id = %user.id, "calendar poller failed to list feeds");
                    continue;
                }
            };
            for feed in feeds {
                if feed.direction != CalendarFeedDirection::Inbound || !feed.enabled {
                    continue;
                }
                if let Err(err) = self.refresh_feed_in_window(user.id, feed.id, window).await {
                    tracing::warn!(
                        error = %err,
                        user_id = %user.id,
                        feed_id = %feed.id,
                        "background calendar feed refresh failed"
                    );
                }
            }
        }
    }

    // ========================================================================
    // Inbound Feed Management
    // ========================================================================

    /// Lists all inbound feeds owned by `user_id` with credentials strictly redacted.
    pub async fn list_inbound_feeds(
        &self,
        user_id: UserId,
    ) -> Result<Vec<InboundFeedSummary>, CalendarSyncError> {
        let feeds = self.repo.list_calendar_feeds(user_id).await?;
        let metas = self.store.list_feed_meta_by_user(user_id).await?;
        let meta_map: HashMap<Uuid, CalendarFeedMeta> =
            metas.into_iter().map(|m| (m.feed_id, m)).collect();

        let mut out = Vec::new();
        for feed in feeds {
            if feed.direction != CalendarFeedDirection::Inbound {
                continue;
            }
            out.push(build_inbound_summary(&feed, meta_map.get(&feed.id)));
        }
        Ok(out)
    }

    /// Creates a new read-only inbound `.ics` or CalDAV feed after SSRF validation.
    pub async fn create_inbound_feed(
        &self,
        user_id: UserId,
        input: CreateInboundFeedInput,
    ) -> Result<InboundFeedSummary, CalendarSyncError> {
        let name = input.name.trim();
        if name.is_empty() || name.len() > 120 {
            return Err(CalendarSyncError::BadRequest(
                "feed name must be between 1 and 120 characters".to_string(),
            ));
        }

        let parsed_url = validate_calendar_feed_url(self.config.ssrf_policy, &input.url)?;
        let normalized_url = parsed_url.to_string();

        let color = normalize_color(input.color.as_deref())?;
        let now = now_timestamp();
        let feed_id = Uuid::now_v7();

        let username = input
            .caldav_username
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());

        let password_enc = if let Some(pw) = input.caldav_password.filter(|p| !p.is_empty()) {
            let key = self
                .store
                .get_or_init_encryption_key(self.config.encryption_key)
                .await?;
            let aad = caldav_aad(feed_id, user_id);
            Some(encrypt_secret(&key, &aad, &pw))
        } else {
            None
        };

        let feed = CalendarFeed {
            id: feed_id,
            user_id,
            direction: CalendarFeedDirection::Inbound,
            name: name.to_string(),
            source_url: Some(normalized_url),
            token_hash: None,
            enabled: input.enabled,
            etag: None,
            last_synced_at: None,
            created_at: now,
            updated_at: now,
        };
        self.repo.upsert_calendar_feed(&feed).await?;

        let meta = CalendarFeedMeta {
            feed_id,
            user_id,
            kind: input.kind,
            color,
            last_modified: None,
            caldav_username: username,
            caldav_password_enc: password_enc,
            last_error: None,
            outbound_scope: OutboundFeedScope::ScheduledAndDeadlines,
            outbound_include_notes: false,
            outbound_token_enc: None,
            updated_at_ms: now,
        };
        self.store.upsert_feed_meta(&meta).await?;

        Ok(build_inbound_summary(&feed, Some(&meta)))
    }

    /// Updates an inbound feed's `enabled` toggle, `color`, `name`, or encrypted CalDAV credentials.
    pub async fn update_inbound_feed(
        &self,
        user_id: UserId,
        feed_id: Uuid,
        input: UpdateInboundFeedInput,
    ) -> Result<InboundFeedSummary, CalendarSyncError> {
        let mut feed = self.find_owned_inbound_feed(user_id, feed_id).await?;
        let now = now_timestamp();

        let mut meta = self
            .store
            .get_feed_meta(feed_id)
            .await?
            .unwrap_or_else(|| default_inbound_meta(feed_id, user_id, now));

        let mut display_changed = false;
        if let Some(name_raw) = input.name {
            let trimmed = name_raw.trim();
            if trimmed.is_empty() || trimmed.len() > 120 {
                return Err(CalendarSyncError::BadRequest(
                    "feed name must be between 1 and 120 characters".to_string(),
                ));
            }
            feed.name = trimmed.to_string();
            display_changed = true;
        }
        if let Some(enabled) = input.enabled {
            feed.enabled = enabled;
        }
        if let Some(color_raw) = input.color {
            meta.color = normalize_color(Some(&color_raw))?;
            display_changed = true;
        }
        if let Some(username_raw) = input.caldav_username {
            let trimmed = username_raw.trim();
            meta.caldav_username = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(password_raw) = input.caldav_password {
            if password_raw.is_empty() {
                meta.caldav_password_enc = None;
            } else {
                let key = self
                    .store
                    .get_or_init_encryption_key(self.config.encryption_key)
                    .await?;
                let aad = caldav_aad(feed_id, user_id);
                meta.caldav_password_enc = Some(encrypt_secret(&key, &aad, &password_raw));
            }
        }

        feed.updated_at = now;
        meta.updated_at_ms = now;

        self.repo.upsert_calendar_feed(&feed).await?;
        self.store.upsert_feed_meta(&meta).await?;

        if display_changed {
            self.store
                .update_feed_events_display(feed_id, &feed.name, &meta.color)
                .await?;
        }

        Ok(build_inbound_summary(&feed, Some(&meta)))
    }

    /// Deletes an inbound calendar feed and all of its cached events.
    pub async fn delete_inbound_feed(
        &self,
        user_id: UserId,
        feed_id: Uuid,
    ) -> Result<bool, CalendarSyncError> {
        let _feed = self.find_owned_inbound_feed(user_id, feed_id).await?;
        self.store.delete_feed_data(feed_id).await?;
        let deleted = self.repo.delete_calendar_feed(feed_id).await?;
        Ok(deleted)
    }

    /// Refreshes a single inbound feed immediately across `[today - 1d .. today + 60d]`.
    pub async fn refresh_feed(
        &self,
        user_id: UserId,
        feed_id: Uuid,
    ) -> Result<RefreshFeedResult, CalendarSyncError> {
        let window = ExpansionWindow::rolling_from(today_utc_date());
        self.refresh_feed_in_window(user_id, feed_id, window).await
    }

    /// Refreshes a single inbound feed using an explicit [`ExpansionWindow`] (useful in deterministic tests).
    pub async fn refresh_feed_in_window(
        &self,
        user_id: UserId,
        feed_id: Uuid,
        window: ExpansionWindow,
    ) -> Result<RefreshFeedResult, CalendarSyncError> {
        let mut feed = self.find_owned_inbound_feed(user_id, feed_id).await?;
        let now = now_timestamp();
        let mut meta = self
            .store
            .get_feed_meta(feed_id)
            .await?
            .unwrap_or_else(|| default_inbound_meta(feed_id, user_id, now));

        let url = feed
            .source_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| CalendarSyncError::BadRequest("feed has no source URL".to_string()))?;

        let fetch_result = match meta.kind {
            InboundFeedKind::Ics => {
                fetch_ics_feed(
                    &self.http_client,
                    self.config.ssrf_policy,
                    &url,
                    feed.etag.as_deref(),
                    meta.last_modified.as_deref(),
                    window,
                )
                .await
            }
            InboundFeedKind::Caldav => {
                let creds = self.decrypt_caldav_credentials(&meta).await?;
                fetch_caldav_feed(
                    &self.http_client,
                    self.config.ssrf_policy,
                    &url,
                    creds.as_ref(),
                    window,
                )
                .await
            }
        };

        match fetch_result {
            Ok(InboundFetchOutcome::NotModified) => {
                feed.last_synced_at = Some(now);
                feed.updated_at = now;
                meta.last_error = None;
                meta.updated_at_ms = now;
                self.repo.upsert_calendar_feed(&feed).await?;
                self.store.upsert_feed_meta(&meta).await?;

                Ok(RefreshFeedResult {
                    feed: build_inbound_summary(&feed, Some(&meta)),
                    status: "not_modified".to_string(),
                    event_count: 0,
                    truncated: false,
                })
            }
            Ok(InboundFetchOutcome::Updated {
                events,
                etag,
                last_modified,
                truncated,
            }) => {
                let count = self
                    .store
                    .replace_feed_events(feed_id, user_id, &feed.name, &meta.color, &events)
                    .await?;
                feed.etag = etag.or(feed.etag);
                feed.last_synced_at = Some(now);
                feed.updated_at = now;
                if let Some(lm) = last_modified {
                    meta.last_modified = Some(lm);
                }
                meta.last_error = None;
                meta.updated_at_ms = now;
                self.repo.upsert_calendar_feed(&feed).await?;
                self.store.upsert_feed_meta(&meta).await?;

                Ok(RefreshFeedResult {
                    feed: build_inbound_summary(&feed, Some(&meta)),
                    status: "updated".to_string(),
                    event_count: count,
                    truncated,
                })
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = self.store.set_feed_error(feed_id, Some(&msg)).await;
                Err(CalendarSyncError::Inbound(err))
            }
        }
    }

    // ========================================================================
    // Cached Agenda Events Query
    // ========================================================================

    /// Queries cached read-only calendar events overlapping `[from ..= to]` for enabled feeds.
    pub async fn list_events(
        &self,
        user_id: UserId,
        from: CalendarDate,
        to: CalendarDate,
    ) -> Result<Vec<CachedCalendarEvent>, CalendarSyncError> {
        if from > to {
            return Err(CalendarSyncError::BadRequest(
                "'from' date must be on or before 'to' date".to_string(),
            ));
        }

        let feeds = self.repo.list_calendar_feeds(user_id).await?;
        let enabled_ids: Vec<Uuid> = feeds
            .into_iter()
            .filter(|f| f.direction == CalendarFeedDirection::Inbound && f.enabled)
            .map(|f| f.id)
            .collect();

        let events = self
            .store
            .query_events(user_id, from, to, &enabled_ids)
            .await?;
        Ok(events)
    }

    // ========================================================================
    // Outbound Secret .ics Feed Management & Rendering
    // ========================================================================

    /// Returns the authenticated user's outbound `.ics` feed configuration.
    pub async fn get_outbound_status(
        &self,
        user_id: UserId,
    ) -> Result<OutboundFeedStatus, CalendarSyncError> {
        let Some(feed) = self.find_outbound_feed(user_id).await? else {
            return Ok(OutboundFeedStatus {
                configured: false,
                enabled: false,
                scope: OutboundFeedScope::ScheduledAndDeadlines,
                include_notes: false,
                feed_url: None,
                updated_at: None,
            });
        };

        let meta = self.store.get_feed_meta(feed.id).await?;
        let configured = feed.token_hash.is_some();
        let feed_url = if configured {
            self.decrypt_outbound_url(feed.id, user_id, meta.as_ref())
                .await
        } else {
            None
        };

        Ok(OutboundFeedStatus {
            configured,
            enabled: feed.enabled,
            scope: meta
                .as_ref()
                .map_or(OutboundFeedScope::ScheduledAndDeadlines, |m| {
                    m.outbound_scope
                }),
            include_notes: meta.as_ref().is_some_and(|m| m.outbound_include_notes),
            feed_url,
            updated_at: Some(feed.updated_at),
        })
    }

    /// Creates or rotates the user's revocable outbound `.ics` token, immediately invalidating any
    /// previous token.
    pub async fn rotate_outbound_token(
        &self,
        user_id: UserId,
    ) -> Result<RotateOutboundResult, CalendarSyncError> {
        let now = now_timestamp();
        let generated = generate_outbound_token();

        let existing = self.find_outbound_feed(user_id).await?;
        let (feed_id, created_at, existing_meta) = match existing {
            Some(f) => {
                let m = self.store.get_feed_meta(f.id).await?;
                (f.id, f.created_at, m)
            }
            None => (Uuid::now_v7(), now, None),
        };

        let key = self
            .store
            .get_or_init_encryption_key(self.config.encryption_key)
            .await?;
        let aad = outbound_token_aad(feed_id, user_id);
        let token_enc = encrypt_secret(&key, &aad, &generated.plaintext);

        let scope = existing_meta
            .as_ref()
            .map_or(OutboundFeedScope::ScheduledAndDeadlines, |m| {
                m.outbound_scope
            });
        let include_notes = existing_meta
            .as_ref()
            .is_some_and(|m| m.outbound_include_notes);

        let feed = CalendarFeed {
            id: feed_id,
            user_id,
            direction: CalendarFeedDirection::Outbound,
            name: "OpenDing Tasks".to_string(),
            source_url: None,
            token_hash: Some(generated.hash),
            enabled: true,
            etag: None,
            last_synced_at: None,
            created_at,
            updated_at: now,
        };
        self.repo.upsert_calendar_feed(&feed).await?;

        let meta = CalendarFeedMeta {
            feed_id,
            user_id,
            kind: InboundFeedKind::Ics,
            color: DEFAULT_FEED_COLOR.to_string(),
            last_modified: None,
            caldav_username: None,
            caldav_password_enc: None,
            last_error: None,
            outbound_scope: scope,
            outbound_include_notes: include_notes,
            outbound_token_enc: Some(token_enc),
            updated_at_ms: now,
        };
        self.store.upsert_feed_meta(&meta).await?;

        let feed_url = self.build_outbound_url(&generated.plaintext);
        Ok(RotateOutboundResult {
            configured: true,
            enabled: feed.enabled,
            scope,
            include_notes,
            token: generated.plaintext,
            feed_url,
            updated_at: now,
        })
    }

    /// Updates outbound `.ics` feed settings (`enabled`, `scope`, `include_notes`).
    pub async fn update_outbound_settings(
        &self,
        user_id: UserId,
        input: UpdateOutboundFeedInput,
    ) -> Result<OutboundFeedStatus, CalendarSyncError> {
        let now = now_timestamp();
        let mut feed = match self.find_outbound_feed(user_id).await? {
            Some(f) => f,
            None => CalendarFeed {
                id: Uuid::now_v7(),
                user_id,
                direction: CalendarFeedDirection::Outbound,
                name: "OpenDing Tasks".to_string(),
                source_url: None,
                token_hash: None,
                enabled: false,
                etag: None,
                last_synced_at: None,
                created_at: now,
                updated_at: now,
            },
        };

        let mut meta =
            self.store
                .get_feed_meta(feed.id)
                .await?
                .unwrap_or_else(|| CalendarFeedMeta {
                    feed_id: feed.id,
                    user_id,
                    kind: InboundFeedKind::Ics,
                    color: DEFAULT_FEED_COLOR.to_string(),
                    last_modified: None,
                    caldav_username: None,
                    caldav_password_enc: None,
                    last_error: None,
                    outbound_scope: OutboundFeedScope::ScheduledAndDeadlines,
                    outbound_include_notes: false,
                    outbound_token_enc: None,
                    updated_at_ms: now,
                });

        if let Some(enabled) = input.enabled {
            feed.enabled = enabled;
        }
        if let Some(scope) = input.scope {
            meta.outbound_scope = scope;
        }
        if let Some(include_notes) = input.include_notes {
            meta.outbound_include_notes = include_notes;
        }
        feed.updated_at = now;
        meta.updated_at_ms = now;

        self.repo.upsert_calendar_feed(&feed).await?;
        self.store.upsert_feed_meta(&meta).await?;

        self.get_outbound_status(user_id).await
    }

    /// Authenticates a public revocable `.ics` feed token (with or without `.ics` suffix) and
    /// renders the user's RFC 5545 `VCALENDAR` feed with strong `ETag`.
    ///
    /// Returns `Ok(None)` if the token is invalid, revoked, or disabled (mapped to `404 Not Found`).
    pub async fn render_public_outbound_feed(
        &self,
        raw_token_param: &str,
    ) -> Result<Option<RenderedOutboundFeed>, CalendarSyncError> {
        let Some(feed) = authenticate_outbound_token(self.repo.as_ref(), raw_token_param).await?
        else {
            return Ok(None);
        };

        let meta = self.store.get_feed_meta(feed.id).await?;
        let options = OutboundFeedOptions {
            scope: meta
                .as_ref()
                .map_or(OutboundFeedScope::ScheduledAndDeadlines, |m| {
                    m.outbound_scope
                }),
            include_notes: meta.as_ref().is_some_and(|m| m.outbound_include_notes),
            calendar_name: feed.name,
        };

        let rendered =
            build_outbound_feed_for_user(self.repo.as_ref(), feed.user_id, &options).await?;
        Ok(Some(rendered))
    }

    // ========================================================================
    // Internal Helpers
    // ========================================================================

    async fn find_owned_inbound_feed(
        &self,
        user_id: UserId,
        feed_id: Uuid,
    ) -> Result<CalendarFeed, CalendarSyncError> {
        let feeds = self.repo.list_calendar_feeds(user_id).await?;
        feeds
            .into_iter()
            .find(|f| f.id == feed_id && f.direction == CalendarFeedDirection::Inbound)
            .ok_or_else(|| {
                CalendarSyncError::NotFound(format!("calendar feed {feed_id} not found"))
            })
    }

    async fn find_outbound_feed(
        &self,
        user_id: UserId,
    ) -> Result<Option<CalendarFeed>, CalendarSyncError> {
        let feeds = self.repo.list_calendar_feeds(user_id).await?;
        Ok(feeds
            .into_iter()
            .find(|f| f.direction == CalendarFeedDirection::Outbound))
    }

    async fn decrypt_caldav_credentials(
        &self,
        meta: &CalendarFeedMeta,
    ) -> Result<Option<CaldavCredentials>, CalendarSyncError> {
        let Some(username) = meta.caldav_username.as_deref() else {
            return Ok(None);
        };
        let password = if let Some(enc) = meta.caldav_password_enc.as_deref() {
            let key = self
                .store
                .get_or_init_encryption_key(self.config.encryption_key)
                .await?;
            let aad = caldav_aad(meta.feed_id, meta.user_id);
            decrypt_secret(&key, &aad, enc)?
        } else {
            String::new()
        };
        Ok(Some(CaldavCredentials {
            username: username.to_string(),
            password,
        }))
    }

    async fn decrypt_outbound_url(
        &self,
        feed_id: Uuid,
        user_id: UserId,
        meta: Option<&CalendarFeedMeta>,
    ) -> Option<String> {
        let enc = meta?.outbound_token_enc.as_deref()?;
        let key = self
            .store
            .get_or_init_encryption_key(self.config.encryption_key)
            .await
            .ok()?;
        let aad = outbound_token_aad(feed_id, user_id);
        let token = decrypt_secret(&key, &aad, enc).ok()?;
        Some(self.build_outbound_url(&token))
    }

    fn build_outbound_url(&self, token: &str) -> String {
        let base = self.config.public_url.trim_end_matches('/');
        format!("{base}/api/v1/calendar/feed/{token}.ics")
    }
}

fn build_inbound_summary(
    feed: &CalendarFeed,
    meta: Option<&CalendarFeedMeta>,
) -> InboundFeedSummary {
    InboundFeedSummary {
        id: feed.id,
        name: feed.name.clone(),
        kind: meta.map_or(InboundFeedKind::Ics, |m| m.kind),
        url: feed.source_url.clone().unwrap_or_default(),
        color: meta.map_or_else(|| DEFAULT_FEED_COLOR.to_string(), |m| m.color.clone()),
        enabled: feed.enabled,
        caldav_username: meta.and_then(|m| m.caldav_username.clone()),
        has_credentials: meta.is_some_and(|m| m.caldav_password_enc.is_some()),
        etag: feed.etag.clone(),
        last_synced_at: feed.last_synced_at,
        last_error: meta.and_then(|m| m.last_error.clone()),
        created_at: feed.created_at,
        updated_at: feed.updated_at,
    }
}

fn default_inbound_meta(feed_id: Uuid, user_id: UserId, now: Timestamp) -> CalendarFeedMeta {
    CalendarFeedMeta {
        feed_id,
        user_id,
        kind: InboundFeedKind::Ics,
        color: DEFAULT_FEED_COLOR.to_string(),
        last_modified: None,
        caldav_username: None,
        caldav_password_enc: None,
        last_error: None,
        outbound_scope: OutboundFeedScope::ScheduledAndDeadlines,
        outbound_include_notes: false,
        outbound_token_enc: None,
        updated_at_ms: now,
    }
}

fn caldav_aad(feed_id: Uuid, user_id: UserId) -> Vec<u8> {
    format!("caldav:{feed_id}:{user_id}").into_bytes()
}

fn outbound_token_aad(feed_id: Uuid, user_id: UserId) -> Vec<u8> {
    format!("outbound_token:{feed_id}:{user_id}").into_bytes()
}

fn normalize_color(raw: Option<&str>) -> Result<String, CalendarSyncError> {
    let Some(c) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DEFAULT_FEED_COLOR.to_string());
    };
    let hex = c.strip_prefix('#').unwrap_or("");
    let valid_len = hex.len() == 3 || hex.len() == 6;
    if !valid_len || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CalendarSyncError::BadRequest(format!(
            "invalid hex color '{c}'; expected #RGB or #RRGGBB"
        )));
    }
    Ok(format!("#{}", hex.to_ascii_lowercase()))
}
