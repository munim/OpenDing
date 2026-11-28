//! Strictly read-only inbound `.ics` & CalDAV `REPORT calendar-query` fetcher with DNS-pinned
//! SSRF protection (`SsrfSafeResolver` + `Policy::none()` redirects), `ETag`/`If-Modified-Since`
//! conditional `304 Not Modified` short-circuiting, 5 MiB streaming body cap, and 15-minute
//! background poller.

use std::sync::Arc;
use std::time::Duration;

use jiff::tz::TimeZone;
use opending_core::CalendarDate;
use reqwest::header::{
    ACCEPT, CONTENT_TYPE, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, USER_AGENT,
};
use reqwest::{Client, Method, StatusCode};
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

use crate::calendar_sync::ics_parse::{
    ExpansionWindow, IcsParseError, MAX_TOTAL_EVENTS_PER_FEED, ParsedCalendarEvent, parse_ics,
};
use crate::reminders::channels::ssrf::{SsrfError, SsrfPolicy, SsrfSafeResolver};

/// Maximum response body accepted from an inbound `.ics` or CalDAV feed (`5 MiB`).
pub const MAX_ICS_BODY_BYTES: usize = 5 * 1024 * 1024;

/// Default background poller interval (15 minutes).
pub const DEFAULT_CALENDAR_POLL_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// Optional environment variable overriding the background calendar poll interval in seconds.
pub const CALENDAR_POLL_INTERVAL_SECS_ENV: &str = "OPENDING_CALENDAR_POLL_INTERVAL_SECS";

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT_VALUE: &str = "OpenDing-CalendarSync/1.0 (read-only)";

/// Errors produced when fetching or parsing inbound `.ics` / CalDAV feeds.
#[derive(Debug, Error)]
pub enum InboundFetchError {
    /// Target URL failed SSRF validation.
    #[error("SSRF policy blocked URL: {0}")]
    Ssrf(#[from] SsrfError),
    /// Remote host used plain HTTP while private LAN mode is disabled.
    #[error(
        "external calendar feeds must use https:// (set OPENDING_ALLOW_PRIVATE_WEBHOOKS=true for LAN http)"
    )]
    HttpsRequired,
    /// HTTP redirect was rejected (SSRF protection disables redirects).
    #[error("HTTP redirects are not allowed for calendar feeds (status {0})")]
    RedirectBlocked(u16),
    /// Response body exceeded `MAX_ICS_BODY_BYTES` (5 MiB).
    #[error("calendar feed response exceeded maximum size of {MAX_ICS_BODY_BYTES} bytes")]
    BodyTooLarge,
    /// Upstream returned a non-success HTTP status.
    #[error("upstream calendar server returned HTTP {status}: {detail}")]
    UpstreamStatus {
        /// HTTP status code.
        status: u16,
        /// Brief sanitized error detail.
        detail: String,
    },
    /// Network or reqwest transport failure.
    #[error("HTTP request failed: {0}")]
    Http(String),
    /// Response bytes were not valid UTF-8.
    #[error("calendar feed body is not valid UTF-8")]
    InvalidUtf8,
    /// RFC 5545 parsing error.
    #[error("failed to parse ICS payload: {0}")]
    Parse(#[from] IcsParseError),
}

/// Optional HTTP Basic credentials for read-only CalDAV `REPORT` requests.
#[derive(Clone, PartialEq, Eq)]
pub struct CaldavCredentials {
    /// CalDAV username.
    pub username: String,
    /// CalDAV plaintext password (decrypted transiently in memory, redacted in `Debug`).
    pub password: String,
}

impl std::fmt::Debug for CaldavCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaldavCredentials")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Outcome of fetching an inbound `.ics` or CalDAV feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundFetchOutcome {
    /// Server responded `304 Not Modified`; cached events remain valid.
    NotModified,
    /// Fresh events fetched and expanded within the rolling window.
    Updated {
        /// Expanded events in the window.
        events: Vec<ParsedCalendarEvent>,
        /// New HTTP `ETag` header (if present).
        etag: Option<String>,
        /// New HTTP `Last-Modified` header (if present).
        last_modified: Option<String>,
        /// `true` if parser hit a DoS expansion cap.
        truncated: bool,
    },
}

/// Builds an SSRF-protected [`reqwest::Client`] pinned with [`SsrfSafeResolver`] and zero redirects.
pub fn build_calendar_http_client(policy: SsrfPolicy) -> Result<Client, InboundFetchError> {
    Client::builder()
        .dns_resolver(Arc::new(SsrfSafeResolver::new(policy)))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .timeout(DEFAULT_REQUEST_TIMEOUT)
        .build()
        .map_err(|err| InboundFetchError::Http(err.to_string()))
}

/// Validates a calendar feed URL against [`SsrfPolicy`] and HTTPS enforcement.
pub fn validate_calendar_feed_url(
    policy: SsrfPolicy,
    raw_url: &str,
) -> Result<Url, InboundFetchError> {
    let parsed = policy.validate_url_syntax(raw_url)?;
    if !policy.allow_private_lan && parsed.scheme() != "https" {
        return Err(InboundFetchError::HttpsRequired);
    }
    Ok(parsed)
}

/// Fetches and parses a plain HTTPS `.ics` subscription feed with `ETag` & `If-Modified-Since`
/// conditional caching and a strict `5 MiB` response body cap.
pub async fn fetch_ics_feed(
    client: &Client,
    policy: SsrfPolicy,
    url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
    window: ExpansionWindow,
) -> Result<InboundFetchOutcome, InboundFetchError> {
    let parsed_url = validate_calendar_feed_url(policy, url)?;

    let mut req = client
        .get(parsed_url)
        .header(USER_AGENT, USER_AGENT_VALUE)
        .header(ACCEPT, "text/calendar, text/plain;q=0.9");

    if let Some(tag) = etag.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(IF_NONE_MATCH, tag);
    }
    if let Some(lm) = last_modified.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(IF_MODIFIED_SINCE, lm);
    }

    let resp = req
        .send()
        .await
        .map_err(|err| InboundFetchError::Http(err.to_string()))?;

    let status = resp.status();
    if status == StatusCode::NOT_MODIFIED {
        return Ok(InboundFetchOutcome::NotModified);
    }
    if status.is_redirection() {
        return Err(InboundFetchError::RedirectBlocked(status.as_u16()));
    }
    if !status.is_success() {
        return Err(InboundFetchError::UpstreamStatus {
            status: status.as_u16(),
            detail: status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_string(),
        });
    }

    let new_etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let new_last_modified = resp
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let bytes = read_bounded_body(resp, MAX_ICS_BODY_BYTES).await?;
    let text = String::from_utf8(bytes).map_err(|_| InboundFetchError::InvalidUtf8)?;
    let parsed = parse_ics(&text, window)?;

    Ok(InboundFetchOutcome::Updated {
        events: parsed.events,
        etag: new_etag,
        last_modified: new_last_modified,
        truncated: parsed.truncated,
    })
}

/// Builds a strictly read-only RFC 4791 CalDAV `calendar-query` XML request body scoped to `window`.
#[must_use]
pub fn build_caldav_report_xml(window: ExpansionWindow) -> String {
    let start_str = format!(
        "{:04}{:02}{:02}T000000Z",
        window.start.year(),
        window.start.month(),
        window.start.day()
    );
    let end_str = format!(
        "{:04}{:02}{:02}T235959Z",
        window.end.year(),
        window.end.month(),
        window.end.day()
    );
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:getetag/>
    <c:calendar-data/>
  </d:prop>
  <c:filter>
    <c:comp-filter name="VCALENDAR">
      <c:comp-filter name="VEVENT">
        <c:time-range start="{start_str}" end="{end_str}"/>
      </c:comp-filter>
    </c:comp-filter>
  </c:filter>
</c:calendar-query>"#
    )
}

/// Fetches a read-only CalDAV calendar collection via HTTP `REPORT` (`calendar-query` XML).
///
/// Supports Nextcloud, Fastmail, Radicale, Baïkal, and other RFC 4791 CalDAV servers.
/// Strictly read-only: never sends `PUT`, `DELETE`, `POST`, or `PROPPATCH`.
pub async fn fetch_caldav_feed(
    client: &Client,
    policy: SsrfPolicy,
    url: &str,
    credentials: Option<&CaldavCredentials>,
    window: ExpansionWindow,
) -> Result<InboundFetchOutcome, InboundFetchError> {
    let parsed_url = validate_calendar_feed_url(policy, url)?;
    let report_method =
        Method::from_bytes(b"REPORT").expect("REPORT is a valid HTTP extension method");
    let xml_body = build_caldav_report_xml(window);

    let mut req = client
        .request(report_method, parsed_url)
        .header(USER_AGENT, USER_AGENT_VALUE)
        .header("Depth", "1")
        .header(CONTENT_TYPE, "application/xml; charset=utf-8")
        .header(ACCEPT, "application/xml, text/xml")
        .body(xml_body);

    if let Some(creds) = credentials {
        req = req.basic_auth(&creds.username, Some(&creds.password));
    }

    let resp = req
        .send()
        .await
        .map_err(|err| InboundFetchError::Http(err.to_string()))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(InboundFetchError::RedirectBlocked(status.as_u16()));
    }
    if status != StatusCode::MULTI_STATUS && !status.is_success() {
        return Err(InboundFetchError::UpstreamStatus {
            status: status.as_u16(),
            detail: status
                .canonical_reason()
                .unwrap_or("CalDAV REPORT failed")
                .to_string(),
        });
    }

    let new_etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let bytes = read_bounded_body(resp, MAX_ICS_BODY_BYTES).await?;
    let xml_text = String::from_utf8(bytes).map_err(|_| InboundFetchError::InvalidUtf8)?;

    let calendar_blocks = extract_caldav_calendar_data(&xml_text);
    let mut all_events: Vec<ParsedCalendarEvent> = Vec::new();
    let mut truncated = false;

    for block in calendar_blocks {
        if all_events.len() >= MAX_TOTAL_EVENTS_PER_FEED {
            truncated = true;
            break;
        }
        match parse_ics(&block, window) {
            Ok(mut parsed) => {
                if parsed.truncated {
                    truncated = true;
                }
                let remaining = MAX_TOTAL_EVENTS_PER_FEED.saturating_sub(all_events.len());
                if parsed.events.len() > remaining {
                    parsed.events.truncate(remaining);
                    truncated = true;
                }
                all_events.extend(parsed.events);
            }
            Err(err) => {
                tracing::debug!(error = %err, "skipping malformed calendar-data item in CalDAV response");
            }
        }
    }

    all_events.sort_by(|a, b| {
        a.start_date
            .cmp(&b.start_date)
            .then_with(|| b.all_day.cmp(&a.all_day))
            .then_with(|| a.start_at_ms.cmp(&b.start_at_ms))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.uid.cmp(&b.uid))
    });

    Ok(InboundFetchOutcome::Updated {
        events: all_events,
        etag: new_etag,
        last_modified: None,
        truncated,
    })
}

/// Extracts all `<*:calendar-data>...</*:calendar-data>` payloads from a CalDAV `207 Multi-Status`
/// XML response (handling namespace prefixes, XML attributes, CDATA sections, and XML entities).
#[must_use]
pub fn extract_caldav_calendar_data(xml: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let bytes = xml.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(rel_lt) = lower[pos..].find('<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let tag_inner = lower[tag_start + 1..tag_end].trim();

        // Skip closing tags, comments, processing instructions, CDATA, or self-closing tags
        if tag_inner.starts_with('/')
            || tag_inner.starts_with('!')
            || tag_inner.starts_with('?')
            || tag_inner.ends_with('/')
        {
            pos = tag_end + 1;
            continue;
        }

        // Extract tag name (before any whitespace)
        let tag_name = tag_inner
            .split(|c: char| c.is_ascii_whitespace())
            .next()
            .unwrap_or("");
        let local_name = tag_name
            .rsplit_once(':')
            .map_or(tag_name, |(_, local)| local);

        if local_name != "calendar-data" {
            pos = tag_end + 1;
            continue;
        }

        let content_start = tag_end + 1;
        // Find matching closing tag `</...calendar-data>`
        let mut search_pos = content_start;
        let mut found_end = None;
        while search_pos < bytes.len() {
            // Skip over CDATA sections so `</calendar-data>` inside CDATA doesn't terminate early
            if lower[search_pos..].starts_with("<![cdata[") {
                if let Some(cd_end) = lower[search_pos + 9..].find("]]>") {
                    search_pos = search_pos + 9 + cd_end + 3;
                    continue;
                }
                break;
            }
            let Some(rel_close) = lower[search_pos..].find("</") else {
                break;
            };
            let close_start = search_pos + rel_close;
            let Some(rel_close_gt) = lower[close_start..].find('>') else {
                break;
            };
            let close_end = close_start + rel_close_gt;
            let close_name = lower[close_start + 2..close_end].trim();
            let close_local = close_name
                .rsplit_once(':')
                .map_or(close_name, |(_, local)| local);
            if close_local == "calendar-data" {
                found_end = Some((close_start, close_end + 1));
                break;
            }
            search_pos = close_end + 1;
        }

        if let Some((content_end, next_pos)) = found_end {
            let raw_content = &xml[content_start..content_end];
            let decoded = decode_xml_text(raw_content);
            if !decoded.trim().is_empty() {
                blocks.push(decoded);
            }
            pos = next_pos;
        } else {
            break;
        }
    }

    blocks
}

fn decode_xml_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        return inner.to_string();
    }

    let mut out = String::with_capacity(trimmed.len());
    let mut rest = trimmed;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            match entity {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                num if num.starts_with("#x") || num.starts_with("#X") => {
                    if let Ok(cp) = u32::from_str_radix(&num[2..], 16)
                        && let Some(ch) = char::from_u32(cp)
                    {
                        out.push(ch);
                    }
                }
                num if num.starts_with('#') => {
                    if let Ok(cp) = num[1..].parse::<u32>()
                        && let Some(ch) = char::from_u32(cp)
                    {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = &after_amp[semi_idx + 1..];
        } else {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    out
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, InboundFetchError> {
    if let Some(content_len) = resp.content_length()
        && content_len > max_bytes as u64
    {
        return Err(InboundFetchError::BodyTooLarge);
    }

    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| InboundFetchError::Http(err.to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(InboundFetchError::BodyTooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Returns today's UTC [`CalendarDate`].
#[must_use]
pub fn today_utc_date() -> CalendarDate {
    let now = TimeZone::UTC.to_datetime(jiff::Timestamp::now());
    CalendarDate::new(
        i32::from(now.year()),
        u8::try_from(now.month()).unwrap_or(1),
        u8::try_from(now.day()).unwrap_or(1),
    )
    .expect("current UTC date is always valid")
}

/// Spawns a periodic background task polling all enabled inbound calendar feeds every
/// `poll_interval` (default 15 minutes) until `shutdown_rx` receives `true`.
pub fn spawn_poller_loop<F, Fut>(
    poll_interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
    poll_fn: F,
) -> JoinHandle<()>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let effective_interval = poll_interval.max(Duration::from_secs(1));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(effective_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume immediate first tick so startup does not block or storm external hosts immediately.
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    poll_fn().await;
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        tracing::info!("calendar sync poller shutting down cleanly");
                        break;
                    }
                }
            }
        }
    })
}
