//! Axum 0.8 HTTP routes for `/api/v1/calendar/*`:
//! - `GET /api/v1/calendar/events?from=YYYY-MM-DD&to=YYYY-MM-DD`
//! - `GET /api/v1/calendar/feeds`
//! - `POST /api/v1/calendar/feeds`
//! - `PATCH /api/v1/calendar/feeds/{id}`
//! - `DELETE /api/v1/calendar/feeds/{id}`
//! - `POST /api/v1/calendar/feeds/{id}/refresh`
//! - `GET /api/v1/calendar/outbound`
//! - `POST /api/v1/calendar/outbound/rotate`
//! - `PATCH /api/v1/calendar/outbound`
//! - `GET /api/v1/calendar/feed/{token}` (public revocable `.ics` feed, no cookie/PAT required)

use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{FromRef, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use jiff::ToSpan;
use jiff::civil::Date;
use opending_core::CalendarDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::{ApiErrorBody, AuthContext, AuthState, Scope};
use crate::calendar_sync::inbound::today_utc_date;
use crate::calendar_sync::outbound::{OUTBOUND_CACHE_CONTROL, if_none_match_matches};
use crate::calendar_sync::store::{CachedCalendarEvent, InboundFeedKind, OutboundFeedScope};
use crate::calendar_sync::{
    CalendarSyncError, CalendarSyncService, CreateInboundFeedInput, InboundFeedSummary,
    OutboundFeedStatus, RefreshFeedResult, RotateOutboundResult, UpdateInboundFeedInput,
    UpdateOutboundFeedInput,
};

/// Query parameters for `GET /api/v1/calendar/events`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CalendarEventsQuery {
    /// Inclusive start date (`YYYY-MM-DD`, defaults to today UTC).
    #[serde(default)]
    pub from: Option<String>,
    /// Inclusive end date (`YYYY-MM-DD`, defaults to `from + 7d`).
    #[serde(default)]
    pub to: Option<String>,
}

/// Response payload for `GET /api/v1/calendar/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEventsResponse {
    /// Inclusive query start date (`YYYY-MM-DD`).
    pub from: String,
    /// Inclusive query end date (`YYYY-MM-DD`).
    pub to: String,
    /// Cached read-only calendar events overlapping `[from ..= to]`.
    pub events: Vec<CachedCalendarEvent>,
}

/// Response payload for `GET /api/v1/calendar/feeds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFeedsResponse {
    /// Configured inbound external calendar feeds (passwords strictly omitted).
    pub feeds: Vec<InboundFeedSummary>,
}

/// Request payload for `POST /api/v1/calendar/feeds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFeedRequest {
    /// Display name.
    pub name: String,
    /// Protocol kind (`ics` or `caldav`, defaults to `ics`).
    #[serde(default)]
    pub kind: InboundFeedKind,
    /// Remote `.ics` or CalDAV collection URL.
    pub url: String,
    /// Optional hex color dot (defaults to `#3b82f6`).
    #[serde(default)]
    pub color: Option<String>,
    /// Whether enabled (defaults to `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional CalDAV username.
    #[serde(default)]
    pub caldav_username: Option<String>,
    /// Optional CalDAV password (encrypted with AES-256-GCM at rest).
    #[serde(default)]
    pub caldav_password: Option<String>,
}

const fn default_true() -> bool {
    true
}

/// Response payload for `POST /api/v1/calendar/feeds` and `PATCH /api/v1/calendar/feeds/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedResponse {
    /// Inbound feed summary (secrets omitted).
    pub feed: InboundFeedSummary,
}

/// Request payload for `PATCH /api/v1/calendar/feeds/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFeedRequest {
    /// Optional updated display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Optional enabled toggle.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Optional hex color dot.
    #[serde(default)]
    pub color: Option<String>,
    /// Optional updated CalDAV username.
    #[serde(default)]
    pub caldav_username: Option<String>,
    /// Optional updated CalDAV password.
    #[serde(default)]
    pub caldav_password: Option<String>,
}

/// Response payload for `DELETE /api/v1/calendar/feeds/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteFeedResponse {
    /// `true` when deleted.
    pub deleted: bool,
}

/// Request payload for `PATCH /api/v1/calendar/outbound`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOutboundRequest {
    /// Optional enabled toggle.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Optional scope toggle (`scheduled_and_deadlines` | `deadlines_only`).
    #[serde(default)]
    pub scope: Option<OutboundFeedScope>,
    /// Optional `include_notes` toggle (default `false`).
    #[serde(default)]
    pub include_notes: Option<bool>,
}

impl IntoResponse for CalendarSyncError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, "bad_request", msg),
            Self::Forbidden(msg) => (StatusCode::FORBIDDEN, "forbidden", msg),
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, "not_found", msg),
            Self::Inbound(err) => {
                use crate::calendar_sync::inbound::InboundFetchError;
                let status = match &err {
                    InboundFetchError::Ssrf(_) | InboundFetchError::HttpsRequired => {
                        StatusCode::BAD_REQUEST
                    }
                    InboundFetchError::BodyTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
                    _ => StatusCode::BAD_GATEWAY,
                };
                (status, "calendar_fetch_failed", err.to_string())
            }
            Self::Repo(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                err.to_string(),
            ),
            Self::Store(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "calendar_store_error",
                err.to_string(),
            ),
            Self::Crypto(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "credential_crypto_error",
                err.to_string(),
            ),
        };

        (
            status,
            Json(ApiErrorBody {
                code: code.to_string(),
                message,
                details: None,
            }),
        )
            .into_response()
    }
}

/// Builds the Axum 0.8 router for `/api/v1/calendar/*`.
pub fn calendar_sync_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    Arc<CalendarSyncService>: FromRef<S>,
{
    Router::new()
        .route("/api/v1/calendar/events", get(list_events_handler::<S>))
        .route(
            "/api/v1/calendar/feeds",
            get(list_feeds_handler::<S>).post(create_feed_handler::<S>),
        )
        .route(
            "/api/v1/calendar/feeds/{id}",
            patch(update_feed_handler::<S>).delete(delete_feed_handler::<S>),
        )
        .route(
            "/api/v1/calendar/feeds/{id}/refresh",
            post(refresh_feed_handler::<S>),
        )
        .route(
            "/api/v1/calendar/outbound",
            get(get_outbound_handler::<S>).patch(update_outbound_handler::<S>),
        )
        .route(
            "/api/v1/calendar/outbound/rotate",
            post(rotate_outbound_handler::<S>),
        )
        .route(
            "/api/v1/calendar/feed/{token}",
            get(public_outbound_feed_handler::<S>),
        )
}

fn require_read_scope(auth: &AuthContext) -> Result<(), CalendarSyncError> {
    auth.require_any_scope(&[Scope::Read, Scope::Sync, Scope::Admin])
        .map_err(|err| CalendarSyncError::Forbidden(err.to_string()))
}

fn require_write_scope(auth: &AuthContext) -> Result<(), CalendarSyncError> {
    auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])
        .map_err(|err| CalendarSyncError::Forbidden(err.to_string()))
}

async fn list_events_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Query(query): Query<CalendarEventsQuery>,
) -> Result<Json<CalendarEventsResponse>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_read_scope(&auth)?;

    let from = match query
        .from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => CalendarDate::from_str(raw).map_err(|_| {
            CalendarSyncError::BadRequest(format!(
                "invalid 'from' date '{raw}'; expected YYYY-MM-DD"
            ))
        })?,
        None => today_utc_date(),
    };

    let to = match query.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => CalendarDate::from_str(raw).map_err(|_| {
            CalendarSyncError::BadRequest(format!("invalid 'to' date '{raw}'; expected YYYY-MM-DD"))
        })?,
        None => add_days(from, 7),
    };

    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let events = svc.list_events(auth.user_id, from, to).await?;
    Ok(Json(CalendarEventsResponse {
        from: from.to_string(),
        to: to.to_string(),
        events,
    }))
}

async fn list_feeds_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<ListFeedsResponse>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_read_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let feeds = svc.list_inbound_feeds(auth.user_id).await?;
    Ok(Json(ListFeedsResponse { feeds }))
}

async fn create_feed_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<CreateFeedRequest>,
) -> Result<(StatusCode, Json<FeedResponse>), CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let feed = svc
        .create_inbound_feed(
            auth.user_id,
            CreateInboundFeedInput {
                name: req.name,
                kind: req.kind,
                url: req.url,
                color: req.color,
                enabled: req.enabled,
                caldav_username: req.caldav_username,
                caldav_password: req.caldav_password,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(FeedResponse { feed })))
}

async fn update_feed_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateFeedRequest>,
) -> Result<Json<FeedResponse>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let feed = svc
        .update_inbound_feed(
            auth.user_id,
            id,
            UpdateInboundFeedInput {
                name: req.name,
                enabled: req.enabled,
                color: req.color,
                caldav_username: req.caldav_username,
                caldav_password: req.caldav_password,
            },
        )
        .await?;
    Ok(Json(FeedResponse { feed }))
}

async fn delete_feed_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<DeleteFeedResponse>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let deleted = svc.delete_inbound_feed(auth.user_id, id).await?;
    Ok(Json(DeleteFeedResponse { deleted }))
}

async fn refresh_feed_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<RefreshFeedResult>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let result = svc.refresh_feed(auth.user_id, id).await?;
    Ok(Json(result))
}

async fn get_outbound_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<OutboundFeedStatus>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_read_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let status = svc.get_outbound_status(auth.user_id).await?;
    Ok(Json(status))
}

async fn rotate_outbound_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<RotateOutboundResult>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let rotated = svc.rotate_outbound_token(auth.user_id).await?;
    Ok(Json(rotated))
}

async fn update_outbound_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<UpdateOutboundRequest>,
) -> Result<Json<OutboundFeedStatus>, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let updated = svc
        .update_outbound_settings(
            auth.user_id,
            UpdateOutboundFeedInput {
                enabled: req.enabled,
                scope: req.scope,
                include_notes: req.include_notes,
            },
        )
        .await?;
    Ok(Json(updated))
}

async fn public_outbound_feed_handler<S>(
    State(state): State<S>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response, CalendarSyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<CalendarSyncService>: FromRef<S>,
{
    let svc = Arc::<CalendarSyncService>::from_ref(&state);
    let Some(rendered) = svc.render_public_outbound_feed(&token).await? else {
        return Err(CalendarSyncError::NotFound(
            "calendar feed not found".to_string(),
        ));
    };

    let if_none_match = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    let etag_val = HeaderValue::from_str(&rendered.etag)
        .unwrap_or_else(|_| HeaderValue::from_static("\"opending\""));
    let cache_val = HeaderValue::from_static(OUTBOUND_CACHE_CONTROL);

    if if_none_match_matches(if_none_match, &rendered.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        resp.headers_mut().insert(ETAG, etag_val);
        resp.headers_mut().insert(CACHE_CONTROL, cache_val);
        return Ok(resp);
    }

    let mut resp = (StatusCode::OK, rendered.body).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/calendar; charset=utf-8"),
    );
    resp.headers_mut().insert(ETAG, etag_val);
    resp.headers_mut().insert(CACHE_CONTROL, cache_val);
    Ok(resp)
}

fn add_days(base: CalendarDate, days: i64) -> CalendarDate {
    let y = i16::try_from(base.year()).unwrap_or(2026);
    let m = i8::try_from(base.month()).unwrap_or(1);
    let d = i8::try_from(base.day()).unwrap_or(1);
    let next = Date::new(y, m, d)
        .ok()
        .and_then(|dt| dt.checked_add(days.days()).ok());
    match next {
        Some(dt) => CalendarDate::new(
            i32::from(dt.year()),
            u8::try_from(dt.month()).unwrap_or(1),
            u8::try_from(dt.day()).unwrap_or(1),
        )
        .unwrap_or(base),
        None => base,
    }
}
