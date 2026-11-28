use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use axum::{Router, body::to_bytes};
use opending_core::{
    CalendarDate, IanaTz, LifecycleState, LocalWallTime, PlanningBucket, ProcessingState, Reminder,
    ReminderId, ReminderState, Task, TaskId, Timestamp, UserId, UserTaskPlan,
};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, build_app};
use crate::auth::crypto::{now_timestamp, sha256_hex};
use crate::auth::{AuthConfig, Scope, ScopeSet};
use crate::calendar_sync::crypto::{
    aes256_gcm_decrypt, aes256_gcm_encrypt, decrypt_secret, derive_key_from_secret, encrypt_secret,
};
use crate::calendar_sync::ics_parse::{
    ExpansionWindow, MAX_OCCURRENCES_PER_EVENT, parse_ics, unescape_ics_text, unfold_ics_lines,
};
use crate::calendar_sync::inbound::{
    MAX_ICS_BODY_BYTES, build_caldav_report_xml, extract_caldav_calendar_data,
    validate_calendar_feed_url,
};
use crate::calendar_sync::outbound::{
    OPENDING_ICS_PRODID, OUTBOUND_CACHE_CONTROL, OutboundFeedOptions, OutboundTaskEntry,
    RFC5545_MAX_OCTETS, escape_ics_text, fold_ics_line, render_outbound_ics,
};
use crate::calendar_sync::routes::{
    CalendarEventsResponse, CreateFeedRequest, FeedResponse, ListFeedsResponse, UpdateFeedRequest,
    UpdateOutboundRequest,
};
use crate::calendar_sync::store::{CalendarStore, InboundFeedKind, OutboundFeedScope};
use crate::calendar_sync::{
    CalendarSyncConfig, CalendarSyncService, OutboundFeedStatus, RefreshFeedResult,
    RotateOutboundResult,
};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::realtime::RealtimeHub;
use crate::reminders::channels::ssrf::SsrfPolicy;

fn date(y: i32, m: u8, d: u8) -> CalendarDate {
    CalendarDate::new(y, m, d).expect("valid test date")
}

async fn setup_test_env(allow_private_lan: bool) -> (AppState, UserId, String) {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite"),
    );

    let user_id = UserId::new();
    let now = now_timestamp();
    let user = User {
        id: user_id,
        email: format!("cal-{user_id}@example.com"),
        username: format!("cal_{}", user_id.as_uuid().simple()),
        display_name: "Calendar Tester".to_string(),
        password_hash: None,
        role: UserRole::Member,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.create_user(&user).await.expect("create user");

    let pat_plaintext = format!("od_pat_{}", Uuid::now_v7().simple());
    let pat = PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id,
        name: "Calendar Test PAT".to_string(),
        token_prefix: pat_plaintext[..12].to_string(),
        token_hash: sha256_hex(pat_plaintext.as_bytes()),
        scopes: vec![
            Scope::Read.as_str().to_string(),
            Scope::WriteTasks.as_str().to_string(),
            Scope::Sync.as_str().to_string(),
        ],
        expires_at: None,
        last_used_at: None,
        revoked_at: None,
        created_at: now,
    };
    repo.create_pat(&pat).await.expect("create pat");

    let server_config = ServerConfig {
        database_url: "sqlite::memory:".to_string(),
        public_url: "https://tasks.example.com".to_string(),
        ..ServerConfig::default()
    };
    let auth_config = AuthConfig::from_server_config(&server_config);
    let mut state = AppState::new(
        server_config,
        Arc::clone(&repo),
        auth_config,
        RealtimeHub::default(),
    )
    .expect("app state");

    let cal_config = CalendarSyncConfig {
        poll_interval: Duration::from_secs(900),
        public_url: "https://tasks.example.com".to_string(),
        ssrf_policy: SsrfPolicy { allow_private_lan },
        encryption_key: Some(derive_key_from_secret("test-secret-key-m4-4")),
    };
    state.calendar_sync = Arc::new(
        CalendarSyncService::new(Arc::clone(&repo), CalendarStore::in_memory(), cal_config)
            .expect("calendar sync service"),
    );

    (state, user_id, pat_plaintext)
}

async fn create_scoped_pat(repo: &dyn Repository, user_id: UserId, scopes: &[Scope]) -> String {
    let plaintext = format!("od_pat_{}", Uuid::now_v7().simple());
    let now = now_timestamp();
    let set = ScopeSet::from_scopes(scopes.iter().copied());
    let pat = PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id,
        name: "Scoped PAT".to_string(),
        token_prefix: plaintext[..12].to_string(),
        token_hash: sha256_hex(plaintext.as_bytes()),
        scopes: set.to_strings(),
        expires_at: None,
        last_used_at: None,
        revoked_at: None,
        created_at: now,
    };
    repo.create_pat(&pat).await.expect("create scoped pat");
    plaintext
}

fn make_task(user_id: UserId, title: &str, notes: &str, deadline: Option<CalendarDate>) -> Task {
    let now = Timestamp(1_743_465_600_000); // 2025-04-01T00:00:00Z
    Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: notes.to_string(),
        processing: ProcessingState::Processed,
        parent: None,
        deadline,
        effort_minutes: Some(45),
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: user_id,
        updated_by: user_id,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: now,
        updated_at: now,
    }
}

// ============================================================================
// 1. AES-256-GCM Credential Crypto Tests
// ============================================================================

#[test]
fn aes256_gcm_roundtrip_and_tamper_detection() {
    // NIST SP 800-38D Test Case 14 (256-bit key, 96-bit IV, empty plaintext/AAD)
    let zero_key = [0u8; 32];
    let zero_nonce = [0u8; 12];
    let empty_ct = aes256_gcm_encrypt(&zero_key, &zero_nonce, &[], &[]);
    assert_eq!(hex::encode(&empty_ct), "530f8afbc74536b9a963b4f1c4cb738b");
    let decrypted_empty =
        aes256_gcm_decrypt(&zero_key, &zero_nonce, &[], &empty_ct).expect("decrypt empty");
    assert!(decrypted_empty.is_empty());

    // High-level envelope roundtrip + tamper checks
    let key = derive_key_from_secret("my-super-secret-opending-key");
    let aad = b"caldav:feed-1:user-1";
    let ct = encrypt_secret(&key, aad, "app-specific-caldav-password!");
    assert_ne!(ct, b"app-specific-caldav-password!");

    let plain = decrypt_secret(&key, aad, &ct).expect("decrypt valid");
    assert_eq!(plain, "app-specific-caldav-password!");

    // Wrong AAD must fail
    assert!(decrypt_secret(&key, b"wrong-aad", &ct).is_err());

    // Wrong key must fail
    let other_key = derive_key_from_secret("different-key");
    assert!(decrypt_secret(&other_key, aad, &ct).is_err());

    // Single bit flip in ciphertext must fail authentication
    let mut tampered = ct.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert!(decrypt_secret(&key, aad, &tampered).is_err());
}

// ============================================================================
// 2. RFC 5545 Parsing & Bounded RRULE / EXDATE / TZID Expansion Tests
// ============================================================================

#[test]
fn unfold_and_unescape_rfc5545() {
    let raw = "BEGIN:VCALENDAR\r\nSUMMARY:Quarterly\\, Planning\\; Review\r\n  with Team\\nLine 2\\\\End\r\n\t Continued\r\nEND:VCALENDAR\r\n";
    let lines = unfold_ics_lines(raw);
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[1],
        "SUMMARY:Quarterly\\, Planning\\; Review with Team\\nLine 2\\\\End Continued"
    );
    assert_eq!(
        unescape_ics_text("Quarterly\\, Planning\\; Review\\nLine 2\\\\End"),
        "Quarterly, Planning; Review\nLine 2\\End"
    );
}

#[test]
fn parse_recurring_weekly_with_exdate_recurrence_override_and_valarm_ignored() {
    let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Test//EN\r\n\
BEGIN:VEVENT\r\n\
UID:standup-1@example.com\r\n\
DTSTART:20260406T090000Z\r\n\
DTEND:20260406T093000Z\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=6\r\n\
EXDATE:20260408T090000Z\r\n\
SUMMARY:Engineering\\, Standup\r\n\
LOCATION:Room 4B\r\n\
BEGIN:VALARM\r\n\
ACTION:DISPLAY\r\n\
SUMMARY:Alarm Summary Should Be Ignored\r\n\
DURATION:PT15M\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:standup-1@example.com\r\n\
RECURRENCE-ID:20260410T090000Z\r\n\
DTSTART:20260410T100000Z\r\n\
DTEND:20260410T104500Z\r\n\
SUMMARY:Standup Moved to 10:00\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:cancelled-ev@example.com\r\n\
DTSTART:20260407T140000Z\r\n\
DTEND:20260407T150000Z\r\n\
SUMMARY:Cancelled Meeting\r\n\
STATUS:CANCELLED\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    let window = ExpansionWindow::new(date(2026, 4, 1), date(2026, 4, 30));
    let parsed = parse_ics(ics, window).expect("parse weekly");
    assert!(!parsed.truncated);

    // Original series (COUNT=6): Apr 6 (Mon), Apr 8 (Wed - EXDATE), Apr 10 (Fri - overridden),
    // Apr 13 (Mon), Apr 15 (Wed), Apr 17 (Fri) => 4 master + 1 override = 5 events.
    assert_eq!(parsed.events.len(), 5);
    let dates: Vec<CalendarDate> = parsed.events.iter().map(|e| e.start_date).collect();
    assert_eq!(
        dates,
        vec![
            date(2026, 4, 6),
            date(2026, 4, 10),
            date(2026, 4, 13),
            date(2026, 4, 15),
            date(2026, 4, 17),
        ]
    );
    assert_eq!(parsed.events[0].title, "Engineering, Standup");
    assert_eq!(parsed.events[0].location.as_deref(), Some("Room 4B"));
    assert_eq!(parsed.events[0].start_time_local.as_deref(), Some("09:00"));
    assert_eq!(parsed.events[0].end_time_local.as_deref(), Some("09:30"));

    // Overridden Friday occurrence
    assert_eq!(parsed.events[1].title, "Standup Moved to 10:00");
    assert_eq!(parsed.events[1].start_time_local.as_deref(), Some("10:00"));
    assert_eq!(parsed.events[1].end_time_local.as_deref(), Some("10:45"));
}

#[test]
fn parse_daily_monthly_and_all_day_events() {
    let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:daily-1\r\n\
DTSTART;VALUE=DATE:20260401\r\n\
DTEND;VALUE=DATE:20260402\r\n\
RRULE:FREQ=DAILY;INTERVAL=2;UNTIL=20260407\r\n\
SUMMARY:Alternating All-Day\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:monthly-nth\r\n\
DTSTART;VALUE=DATE:20260414\r\n\
RRULE:FREQ=MONTHLY;BYDAY=2TU;COUNT=3\r\n\
SUMMARY:Second Tuesday Review\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:monthly-last-fri\r\n\
DTSTART;VALUE=DATE:20260424\r\n\
RRULE:FREQ=MONTHLY;BYDAY=-1FR;COUNT=2\r\n\
SUMMARY:Last Friday Demo\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:multiday-conf\r\n\
DTSTART;VALUE=DATE:20260420\r\n\
DTEND;VALUE=DATE:20260423\r\n\
SUMMARY:Summit\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    let window = ExpansionWindow::new(date(2026, 4, 1), date(2026, 6, 30));
    let parsed = parse_ics(ics, window).expect("parse daily & monthly");

    let daily: Vec<CalendarDate> = parsed
        .events
        .iter()
        .filter(|e| e.uid == "daily-1")
        .map(|e| e.start_date)
        .collect();
    assert_eq!(
        daily,
        vec![
            date(2026, 4, 1),
            date(2026, 4, 3),
            date(2026, 4, 5),
            date(2026, 4, 7)
        ]
    );
    assert!(
        parsed
            .events
            .iter()
            .filter(|e| e.uid == "daily-1")
            .all(|e| e.all_day)
    );

    let nth: Vec<CalendarDate> = parsed
        .events
        .iter()
        .filter(|e| e.uid == "monthly-nth")
        .map(|e| e.start_date)
        .collect();
    assert_eq!(
        nth,
        vec![date(2026, 4, 14), date(2026, 5, 12), date(2026, 6, 9)]
    );

    let last_fri: Vec<CalendarDate> = parsed
        .events
        .iter()
        .filter(|e| e.uid == "monthly-last-fri")
        .map(|e| e.start_date)
        .collect();
    assert_eq!(last_fri, vec![date(2026, 4, 24), date(2026, 5, 29)]);

    let summit = parsed
        .events
        .iter()
        .find(|e| e.uid == "multiday-conf")
        .expect("summit");
    assert_eq!(summit.start_date, date(2026, 4, 20));
    assert_eq!(summit.end_date, date(2026, 4, 22)); // exclusive DTEND 20260423 -> inclusive Apr 22
}

#[test]
fn parse_tzid_america_new_york_preserves_wall_time_across_dst_transition() {
    // 2026 US Spring Forward is Sunday, March 8, 2026.
    // March 6 is EST (-05:00 -> 09:00 local = 14:00Z).
    // March 13 is EDT (-04:00 -> 09:00 local = 13:00Z).
    let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:ny-dst-check\r\n\
DTSTART;TZID=America/New_York:20260306T090000\r\n\
DURATION:PT1H\r\n\
RRULE:FREQ=WEEKLY;COUNT=2\r\n\
SUMMARY:NY Morning Sync\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    let window = ExpansionWindow::new(date(2026, 3, 1), date(2026, 3, 31));
    let parsed = parse_ics(ics, window).expect("parse tzid");
    assert_eq!(parsed.events.len(), 2);

    // Both occurrences stay 09:00-10:00 America/New_York local wall time
    assert_eq!(parsed.events[0].start_date, date(2026, 3, 6));
    assert_eq!(parsed.events[0].start_time_local.as_deref(), Some("09:00"));
    assert_eq!(parsed.events[0].end_time_local.as_deref(), Some("10:00"));
    assert_eq!(
        parsed.events[0].timezone.as_deref(),
        Some("America/New_York")
    );

    assert_eq!(parsed.events[1].start_date, date(2026, 3, 13));
    assert_eq!(parsed.events[1].start_time_local.as_deref(), Some("09:00"));
    assert_eq!(parsed.events[1].end_time_local.as_deref(), Some("10:00"));

    // UTC offset shifted from -05:00 to -04:00, so delta between the two starts is 7 days - 1 hour!
    let delta_ms = parsed.events[1].start_at_ms.0 - parsed.events[0].start_at_ms.0;
    let seven_days_minus_one_hour_ms = (7 * 24 - 1) * 3_600_000;
    assert_eq!(delta_ms, seven_days_minus_one_hour_ms);
}

#[test]
fn rrule_dos_cap_bounds_unbounded_expansion() {
    let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:dos-daily\r\n\
DTSTART:20200101T080000Z\r\n\
DTEND:20200101T090000Z\r\n\
RRULE:FREQ=DAILY;COUNT=999999999\r\n\
SUMMARY:Unbounded Daily\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    // Even with a 10-year window, expansion is strictly bounded by MAX_OCCURRENCES_PER_EVENT!
    let window = ExpansionWindow::new(date(2020, 1, 1), date(2030, 12, 31));
    let parsed = parse_ics(ics, window).expect("bounded parse");
    assert!(parsed.truncated);
    assert_eq!(parsed.events.len(), MAX_OCCURRENCES_PER_EVENT);
}

// ============================================================================
// 3. SSRF Blocking Tests
// ============================================================================

#[test]
fn ssrf_blocks_private_loopback_metadata_and_plain_http_by_default() {
    let strict = SsrfPolicy {
        allow_private_lan: false,
    };

    assert!(validate_calendar_feed_url(strict, "https://calendar.fastmail.com/feed.ics").is_ok());
    assert!(validate_calendar_feed_url(strict, "http://calendar.fastmail.com/feed.ics").is_err());
    assert!(validate_calendar_feed_url(strict, "https://127.0.0.1/feed.ics").is_err());
    assert!(validate_calendar_feed_url(strict, "https://localhost/feed.ics").is_err());
    assert!(validate_calendar_feed_url(strict, "https://10.0.0.5/feed.ics").is_err());
    assert!(validate_calendar_feed_url(strict, "https://192.168.1.10/feed.ics").is_err());
    assert!(
        validate_calendar_feed_url(strict, "https://169.254.169.254/latest/meta-data/").is_err()
    );
    assert!(validate_calendar_feed_url(strict, "https://metadata.google.internal/").is_err());
    assert!(validate_calendar_feed_url(strict, "file:///etc/passwd").is_err());

    // Even with allow_private_lan=true, cloud metadata and non-HTTP schemes stay blocked!
    let lan_opt_in = SsrfPolicy {
        allow_private_lan: true,
    };
    assert!(validate_calendar_feed_url(lan_opt_in, "http://127.0.0.1:8080/feed.ics").is_ok());
    assert!(validate_calendar_feed_url(lan_opt_in, "http://169.254.169.254/meta").is_err());
    assert!(validate_calendar_feed_url(lan_opt_in, "file:///etc/passwd").is_err());
}

#[tokio::test]
async fn create_feed_endpoint_rejects_ssrf_targets_with_400() {
    let (state, _user_id, pat) = setup_test_env(false).await;
    let app = build_app(state);

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/calendar/feeds")
        .header("authorization", format!("Bearer {pat}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&CreateFeedRequest {
                name: "SSRF Probe".to_string(),
                kind: InboundFeedKind::Ics,
                url: "http://169.254.169.254/latest/meta-data/".to_string(),
                color: None,
                enabled: true,
                caldav_username: None,
                caldav_password: None,
            })
            .unwrap(),
        ))
        .unwrap();

    let resp = app.oneshot(req).await.expect("response");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ============================================================================
// 4. Mock HTTP Inbound .ics (ETag 304 Not Modified) & CalDAV REPORT XML Tests
// ============================================================================

#[tokio::test]
async fn inbound_ics_etag_304_not_modified_and_agenda_query() {
    let hit_count = Arc::new(AtomicUsize::new(0));
    let today = crate::calendar_sync::inbound::today_utc_date();
    let yyyymmdd = format!("{:04}{:02}{:02}", today.year(), today.month(), today.day());
    let sample_ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:mock-ev-1\r\nDTSTART:{yyyymmdd}T140000Z\r\nDTEND:{yyyymmdd}T150000Z\r\nSUMMARY:Architecture Review\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );

    let mock_router = Router::new()
        .route(
            "/team.ics",
            get({
                let sample_ics = sample_ics.clone();
                move |State(counter): State<Arc<AtomicUsize>>, headers: HeaderMap| {
                    let sample_ics = sample_ics.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        let inm = headers
                            .get("if-none-match")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if inm == "\"v1-etag\"" {
                            return (
                                StatusCode::NOT_MODIFIED,
                                [("etag", "\"v1-etag\"")],
                                String::new(),
                            )
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            [
                                ("content-type", "text/calendar; charset=utf-8"),
                                ("etag", "\"v1-etag\""),
                                ("last-modified", "Wed, 01 Apr 2026 08:00:00 GMT"),
                            ],
                            sample_ics,
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/huge.ics",
            get(|| async move {
                let oversized = "A".repeat(MAX_ICS_BODY_BYTES + 1024);
                (StatusCode::OK, oversized).into_response()
            }),
        )
        .with_state(Arc::clone(&hit_count));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let (state, _user_id, pat) = setup_test_env(true).await;
    let app = build_app(state);

    // 1. Add inbound ICS feed
    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/calendar/feeds")
        .header("authorization", format!("Bearer {pat}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&CreateFeedRequest {
                name: "Team Calendar".to_string(),
                kind: InboundFeedKind::Ics,
                url: format!("http://{addr}/team.ics"),
                color: Some("#10b981".to_string()),
                enabled: true,
                caldav_username: None,
                caldav_password: None,
            })
            .unwrap(),
        ))
        .unwrap();
    let create_resp = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: FeedResponse = serde_json::from_slice(
        &to_bytes(create_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let feed_id = created.feed.id;
    assert_eq!(created.feed.color, "#10b981");

    // 2. First refresh -> 200 OK with ETag & cached event
    let refresh1_req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/calendar/feeds/{feed_id}/refresh"))
        .header("authorization", format!("Bearer {pat}"))
        .body(Body::empty())
        .unwrap();
    let refresh1_resp = app.clone().oneshot(refresh1_req).await.unwrap();
    assert_eq!(refresh1_resp.status(), StatusCode::OK);
    let r1: RefreshFeedResult = serde_json::from_slice(
        &to_bytes(refresh1_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r1.status, "updated");
    assert_eq!(r1.event_count, 1);
    assert_eq!(r1.feed.etag.as_deref(), Some("\"v1-etag\""));

    // 3. Second refresh sends If-None-Match -> 304 Not Modified short-circuit!
    let refresh2_req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/calendar/feeds/{feed_id}/refresh"))
        .header("authorization", format!("Bearer {pat}"))
        .body(Body::empty())
        .unwrap();
    let refresh2_resp = app.clone().oneshot(refresh2_req).await.unwrap();
    assert_eq!(refresh2_resp.status(), StatusCode::OK);
    let r2: RefreshFeedResult = serde_json::from_slice(
        &to_bytes(refresh2_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r2.status, "not_modified");
    assert_eq!(hit_count.load(Ordering::SeqCst), 2);

    // 4. Query cached events via GET /api/v1/calendar/events (cached event still intact after 304!)
    let events_req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/calendar/events?from={today}&to={today}"))
        .header("authorization", format!("Bearer {pat}"))
        .body(Body::empty())
        .unwrap();
    let events_resp = app.clone().oneshot(events_req).await.unwrap();
    assert_eq!(events_resp.status(), StatusCode::OK);
    let ev_body: CalendarEventsResponse = serde_json::from_slice(
        &to_bytes(events_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ev_body.events.len(), 1);
    assert_eq!(ev_body.events[0].title, "Architecture Review");
    assert_eq!(ev_body.events[0].calendar_name, "Team Calendar");
    assert_eq!(ev_body.events[0].color, "#10b981");

    // 5. Disable feed via PATCH -> events hidden from agenda query
    let patch_req = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/calendar/feeds/{feed_id}"))
        .header("authorization", format!("Bearer {pat}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&UpdateFeedRequest {
                enabled: Some(false),
                color: Some("#ef4444".to_string()),
                ..Default::default()
            })
            .unwrap(),
        ))
        .unwrap();
    let patch_resp = app.clone().oneshot(patch_req).await.unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);

    let hidden_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/events?from={today}&to={today}"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let hidden_body: CalendarEventsResponse = serde_json::from_slice(
        &to_bytes(hidden_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(hidden_body.events.is_empty());

    // 6. Oversized > 5 MiB feed rejected with 413 Payload Too Large
    let huge_feed_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/calendar/feeds")
                .header("authorization", format!("Bearer {pat}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateFeedRequest {
                        name: "Huge Feed".to_string(),
                        kind: InboundFeedKind::Ics,
                        url: format!("http://{addr}/huge.ics"),
                        color: None,
                        enabled: true,
                        caldav_username: None,
                        caldav_password: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let huge_feed: FeedResponse = serde_json::from_slice(
        &to_bytes(huge_feed_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();

    let huge_refresh = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/calendar/feeds/{}/refresh",
                    huge_feed.feed.id
                ))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(huge_refresh.status(), StatusCode::PAYLOAD_TOO_LARGE);

    mock_server.abort();
}

#[tokio::test]
async fn caldav_report_xml_parsing_and_encrypted_credentials_never_returned() {
    let today = crate::calendar_sync::inbound::today_utc_date();
    let yyyymmdd = format!("{:04}{:02}{:02}", today.year(), today.month(), today.day());

    // Unit test XML extraction across namespace prefixes, entities, and CDATA
    let sample_xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/ada/work/ev1.ics</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"etag-1"</d:getetag>
        <cal:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:caldav-ev-1
DTSTART:{yyyymmdd}T110000Z
DTEND:{yyyymmdd}T120000Z
SUMMARY:Design &amp; Sync
END:VEVENT
END:VCALENDAR</cal:calendar-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/calendars/ada/work/ev2.ics</d:href>
    <d:propstat>
      <d:prop>
        <C:calendar-data xmlns:C="urn:ietf:params:xml:ns:caldav"><![CDATA[BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:caldav-ev-2
DTSTART;VALUE=DATE:{yyyymmdd}
SUMMARY:Company Offsite
END:VEVENT
END:VCALENDAR]]></C:calendar-data>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#
    );

    let extracted = extract_caldav_calendar_data(&sample_xml);
    assert_eq!(extracted.len(), 2);
    assert!(extracted[0].contains("SUMMARY:Design & Sync"));
    assert!(extracted[1].contains("SUMMARY:Company Offsite"));

    // Verify REPORT query XML includes time-range
    let report_xml = build_caldav_report_xml(ExpansionWindow::new(today, today));
    assert!(report_xml.contains("<c:calendar-query"));
    assert!(report_xml.contains(&format!("start=\"{yyyymmdd}T000000Z\"")));

    // Integration test against mock CalDAV server verifying HTTP REPORT + Basic Auth
    let xml_for_mock = sample_xml.clone();
    let mock_router = Router::new().route(
        "/dav/calendars/ada/work/",
        any(move |req: Request<Body>| {
            let xml_for_mock = xml_for_mock.clone();
            async move {
                assert_eq!(req.method().as_str(), "REPORT");
                assert_eq!(
                    req.headers().get("depth").and_then(|v| v.to_str().ok()),
                    Some("1")
                );
                // Verify Basic Auth header ("ada:top-secret-app-pw")
                let auth_hdr = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert!(auth_hdr.starts_with("Basic "));
                let decoded = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    auth_hdr.trim_start_matches("Basic "),
                )
                .unwrap();
                assert_eq!(String::from_utf8(decoded).unwrap(), "ada:top-secret-app-pw");

                (
                    StatusCode::MULTI_STATUS,
                    [("content-type", "application/xml; charset=utf-8")],
                    xml_for_mock,
                )
                    .into_response()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let (state, _user_id, pat) = setup_test_env(true).await;
    let app = build_app(state);

    // Create CalDAV feed with password
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/calendar/feeds")
                .header("authorization", format!("Bearer {pat}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateFeedRequest {
                        name: "Fastmail Work".to_string(),
                        kind: InboundFeedKind::Caldav,
                        url: format!("http://{addr}/dav/calendars/ada/work/"),
                        color: Some("#6366f1".to_string()),
                        enabled: true,
                        caldav_username: Some("ada".to_string()),
                        caldav_password: Some("top-secret-app-pw".to_string()),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let create_bytes = to_bytes(create_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let create_text = String::from_utf8_lossy(&create_bytes);
    assert!(!create_text.contains("top-secret-app-pw"));
    let created: FeedResponse = serde_json::from_slice(&create_bytes).unwrap();
    assert!(created.feed.has_credentials);

    // GET /api/v1/calendar/feeds NEVER leaks plaintext CalDAV password
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/calendar/feeds")
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_bytes = to_bytes(list_resp.into_body(), 1024 * 1024).await.unwrap();
    let list_text = String::from_utf8_lossy(&list_bytes);
    assert!(!list_text.contains("top-secret-app-pw"));
    let list_parsed: ListFeedsResponse = serde_json::from_slice(&list_bytes).unwrap();
    assert_eq!(list_parsed.feeds.len(), 1);
    assert_eq!(list_parsed.feeds[0].kind, InboundFeedKind::Caldav);
    assert_eq!(list_parsed.feeds[0].caldav_username.as_deref(), Some("ada"));
    assert!(list_parsed.feeds[0].has_credentials);

    // Refresh CalDAV feed -> REPORT succeeds with decrypted Basic Auth & caches both events!
    let refresh_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/calendar/feeds/{}/refresh",
                    created.feed.id
                ))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refresh_resp.status(), StatusCode::OK);
    let refreshed: RefreshFeedResult = serde_json::from_slice(
        &to_bytes(refresh_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(refreshed.status, "updated");
    assert_eq!(refreshed.event_count, 2);

    // Verify both events appear in /api/v1/calendar/events
    let events_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/events?from={today}&to={today}"))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let ev_body: CalendarEventsResponse = serde_json::from_slice(
        &to_bytes(events_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ev_body.events.len(), 2);
    assert!(
        ev_body
            .events
            .iter()
            .any(|e| e.title == "Design & Sync" && !e.all_day)
    );
    assert!(
        ev_body
            .events
            .iter()
            .any(|e| e.title == "Company Offsite" && e.all_day)
    );

    mock_server.abort();
}

// ============================================================================
// 5. Outbound RFC 5545 Feed, 75-Octet UTF-8 Folding, Privacy, Rotation, Round-Trip
// ============================================================================

#[test]
fn fold_ics_line_enforces_75_octet_utf8_safe_limit() {
    // Mix ASCII, 3-byte CJK, and 4-byte emoji characters exceeding 75 bytes
    let long_summary = format!(
        "SUMMARY:🚀 Launch OpenDing Calendar — 日本語テスト with commas\\, semicolons\\; and long descriptive text {}",
        "🔥".repeat(25)
    );
    let folded = fold_ics_line(&long_summary);
    assert!(folded.contains("\r\n "));
    for segment in folded.split("\r\n") {
        assert!(
            segment.len() <= RFC5545_MAX_OCTETS,
            "segment exceeded 75 octets: {} bytes: {segment:?}",
            segment.len()
        );
    }
    // Unfolding must losslessly reconstruct the original UTF-8 line!
    let unfolded = unfold_ics_lines(&format!("{folded}\r\n"));
    assert_eq!(unfolded, vec![long_summary]);
    assert_eq!(escape_ics_text("a,b;c\\d\ne"), "a\\,b\\;c\\\\d\\ne");
}

#[tokio::test]
async fn outbound_ics_feed_privacy_scope_etag_rotation_and_roundtrip() {
    let (state, user_id, pat) = setup_test_env(false).await;
    let repo = Arc::clone(&state.repo);
    let now = Timestamp(1_743_465_600_000);

    // 1. Scheduled all-day task with secret notes
    let sched_task = make_task(
        user_id,
        "Prepare Q2 Roadmap",
        "CONFIDENTIAL_SALARY_NOTES_DO_NOT_LEAK",
        None,
    );
    repo.upsert_task(user_id, &sched_task).await.unwrap();
    repo.upsert_user_task_plan(&UserTaskPlan {
        user_id,
        task_id: sched_task.id,
        planning: PlanningBucket::Scheduled(date(2026, 4, 15)),
        evening_intent: false,
        today_order: None,
        updated_at: now,
    })
    .await
    .unwrap();

    // 2. Scheduled timed task with an active Reminder
    let timed_task = make_task(user_id, "Call Dentist", "Bring insurance card", None);
    repo.upsert_task(user_id, &timed_task).await.unwrap();
    repo.upsert_user_task_plan(&UserTaskPlan {
        user_id,
        task_id: timed_task.id,
        planning: PlanningBucket::Scheduled(date(2026, 4, 16)),
        evening_intent: false,
        today_order: None,
        updated_at: now,
    })
    .await
    .unwrap();
    repo.upsert_reminder(&Reminder {
        id: ReminderId::new(),
        task_id: timed_task.id,
        time: LocalWallTime::new(14, 30).unwrap(),
        timezone: IanaTz::new("America/New_York").unwrap(),
        state: ReminderState::Pending,
        updated_at: now,
    })
    .await
    .unwrap();

    // 3. Deadline-only task
    let deadline_task = make_task(
        user_id,
        "File Tax Return",
        "Private CPA notes",
        Some(date(2026, 4, 18)),
    );
    repo.upsert_task(user_id, &deadline_task).await.unwrap();

    // 4. Trashed task (MUST NEVER appear in outbound .ics!)
    let mut trashed_task = make_task(
        user_id,
        "TRASHED_SECRET_TASK",
        "Should never export",
        Some(date(2026, 4, 19)),
    );
    trashed_task.trashed_at = Some(now);
    repo.upsert_task(user_id, &trashed_task).await.unwrap();
    repo.upsert_user_task_plan(&UserTaskPlan {
        user_id,
        task_id: trashed_task.id,
        planning: PlanningBucket::Scheduled(date(2026, 4, 19)),
        evening_intent: false,
        today_order: None,
        updated_at: now,
    })
    .await
    .unwrap();

    let app = build_app(state);

    // Check default outbound status -> include_notes defaults to false!
    let status_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/calendar/outbound")
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status: OutboundFeedStatus = serde_json::from_slice(
        &to_bytes(status_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!status.configured);
    assert!(!status.include_notes);
    assert_eq!(status.scope, OutboundFeedScope::ScheduledAndDeadlines);

    // Provision secret token via POST /api/v1/calendar/outbound/rotate
    let rotate1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/calendar/outbound/rotate")
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rotate1_resp.status(), StatusCode::OK);
    let rot1: RotateOutboundResult = serde_json::from_slice(
        &to_bytes(rotate1_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(rot1.configured);
    assert!(!rot1.include_notes);
    assert!(
        rot1.feed_url
            .ends_with(&format!("/api/v1/calendar/feed/{}.ics", rot1.token))
    );

    // Fetch public .ics feed WITHOUT any session cookie or PAT!
    let feed_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/feed/{}.ics", rot1.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(feed_resp.status(), StatusCode::OK);
    assert_eq!(
        feed_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/calendar; charset=utf-8")
    );
    assert_eq!(
        feed_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some(OUTBOUND_CACHE_CONTROL)
    );
    let etag1 = feed_resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("strong ETag")
        .to_string();
    assert!(etag1.starts_with('"') && etag1.ends_with('"'));

    let ics_body = String::from_utf8(
        to_bytes(feed_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();

    // Verify RFC 5545 headers, CRLF, folding, UID stability, privacy & trashed exclusion
    assert!(ics_body.contains("BEGIN:VCALENDAR\r\n"));
    assert!(ics_body.contains("VERSION:2.0\r\n"));
    assert!(ics_body.contains(&format!("PRODID:{OPENDING_ICS_PRODID}\r\n")));
    assert!(ics_body.contains(&format!("UID:{}@opending\r\n", sched_task.id)));
    assert!(ics_body.contains(&format!("UID:{}@opending\r\n", timed_task.id)));
    assert!(ics_body.contains(&format!("UID:{}@opending\r\n", deadline_task.id)));
    assert!(ics_body.contains("DTSTART;TZID=America/New_York:20260416T143000\r\n"));
    assert!(ics_body.contains("SUMMARY:⚑ Deadline: File Tax Return\r\n"));
    // Privacy: notes excluded by default!
    assert!(!ics_body.contains("DESCRIPTION:"));
    assert!(!ics_body.contains("CONFIDENTIAL_SALARY_NOTES_DO_NOT_LEAK"));
    // Trashed task strictly excluded!
    assert!(!ics_body.contains("TRASHED_SECRET_TASK"));
    assert!(!ics_body.contains(&trashed_task.id.to_string()));
    // Every line <= 75 octets
    for line in ics_body.split("\r\n") {
        assert!(line.len() <= RFC5545_MAX_OCTETS);
    }

    // Round-trip parse the generated outbound .ics with our inbound parser!
    let roundtrip = parse_ics(
        &ics_body,
        ExpansionWindow::new(date(2026, 4, 1), date(2026, 4, 30)),
    )
    .expect("round-trip parse outbound .ics");
    assert_eq!(roundtrip.events.len(), 3);
    assert!(roundtrip.events.iter().any(|e| {
        e.title == "Prepare Q2 Roadmap" && e.all_day && e.start_date == date(2026, 4, 15)
    }));
    assert!(roundtrip.events.iter().any(|e| {
        e.title == "Call Dentist"
            && !e.all_day
            && e.start_date == date(2026, 4, 16)
            && e.start_time_local.as_deref() == Some("14:30")
    }));
    assert!(roundtrip.events.iter().any(|e| {
        e.title == "⚑ Deadline: File Tax Return" && e.all_day && e.start_date == date(2026, 4, 18)
    }));

    // Also works without `.ics` suffix AND returns 304 Not Modified when If-None-Match matches!
    let not_mod_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/feed/{}", rot1.token))
                .header("if-none-match", &etag1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod_resp.status(), StatusCode::NOT_MODIFIED);

    // Toggle scope=deadlines_only and include_notes=true -> only deadlines + notes included
    let patch_out = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/calendar/outbound")
                .header("authorization", format!("Bearer {pat}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&UpdateOutboundRequest {
                        scope: Some(OutboundFeedScope::DeadlinesOnly),
                        include_notes: Some(true),
                        enabled: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_out.status(), StatusCode::OK);

    let deadlines_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/feed/{}.ics", rot1.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deadlines_resp.status(), StatusCode::OK);
    let deadlines_ics = String::from_utf8(
        to_bytes(deadlines_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(deadlines_ics.contains("SUMMARY:⚑ Deadline: File Tax Return"));
    assert!(deadlines_ics.contains("DESCRIPTION:Private CPA notes"));
    assert!(!deadlines_ics.contains("Prepare Q2 Roadmap"));
    assert!(!deadlines_ics.contains("Call Dentist"));

    // Rotate token -> old token MUST immediately return 404 Not Found!
    let rotate2_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/calendar/outbound/rotate")
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rotate2_resp.status(), StatusCode::OK);
    let rot2: RotateOutboundResult = serde_json::from_slice(
        &to_bytes(rotate2_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_ne!(rot1.token, rot2.token);

    let old_token_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/feed/{}.ics", rot1.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_token_resp.status(), StatusCode::NOT_FOUND);

    let new_token_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/calendar/feed/{}.ics", rot2.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_token_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn calendar_events_requires_read_scope() {
    let (state, user_id, _full_pat) = setup_test_env(false).await;
    let capture_only_pat =
        create_scoped_pat(state.repo.as_ref(), user_id, &[Scope::CaptureInbox]).await;
    let read_only_pat = create_scoped_pat(state.repo.as_ref(), user_id, &[Scope::Read]).await;
    let app = build_app(state);

    let denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/calendar/events?from=2026-04-01&to=2026-04-07")
                .header("authorization", format!("Bearer {capture_only_pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let allowed = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/calendar/events?from=2026-04-01&to=2026-04-07")
                .header("authorization", format!("Bearer {read_only_pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
}

#[test]
fn render_outbound_ics_handles_task_with_both_schedule_and_deadline() {
    let user_id = UserId::new();
    let task = make_task(
        user_id,
        "Ship v1.0",
        "Secret notes",
        Some(date(2026, 5, 10)),
    );
    let plan = UserTaskPlan {
        user_id,
        task_id: task.id,
        planning: PlanningBucket::Scheduled(date(2026, 5, 8)),
        evening_intent: false,
        today_order: None,
        updated_at: task.updated_at,
    };

    let rendered = render_outbound_ics(
        &[OutboundTaskEntry {
            task: task.clone(),
            plan: Some(plan),
            active_reminder: None,
        }],
        &OutboundFeedOptions::default(),
    );

    assert!(
        rendered
            .body
            .contains(&format!("UID:{}@opending\r\n", task.id))
    );
    assert!(
        rendered
            .body
            .contains(&format!("UID:{}-deadline@opending\r\n", task.id))
    );
    assert!(!rendered.body.contains("Secret notes"));
}

#[tokio::test]
async fn delete_feed_removes_cached_events_and_redirect_is_blocked() {
    let today = crate::calendar_sync::inbound::today_utc_date();
    let yyyymmdd = format!("{:04}{:02}{:02}", today.year(), today.month(), today.day());
    let sample_ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:del-ev-1\r\nDTSTART;VALUE=DATE:{yyyymmdd}\r\nSUMMARY:Removable Event\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );

    let mock_router = Router::new()
        .route(
            "/ok.ics",
            get(move || async move { (StatusCode::OK, sample_ics) }),
        )
        .route(
            "/redirect.ics",
            get(|| async move {
                (
                    StatusCode::FOUND,
                    [("location", "http://169.254.169.254/latest/meta-data/")],
                    String::new(),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let (state, _user_id, pat) = setup_test_env(true).await;

    // Verify background poller shuts down cleanly on watch signal
    let (tx, rx) = tokio::sync::watch::channel(false);
    let poller = state.calendar_sync.spawn_poller(rx);
    let _ = tx.send(true);
    poller.await.expect("poller exits cleanly");

    let app = build_app(state);

    // Create + refresh + delete feed -> cached events removed
    let created: FeedResponse = serde_json::from_slice(
        &to_bytes(
            app.clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/calendar/feeds")
                        .header("authorization", format!("Bearer {pat}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&CreateFeedRequest {
                                name: "Temp Cal".to_string(),
                                kind: InboundFeedKind::Ics,
                                url: format!("http://{addr}/ok.ics"),
                                color: None,
                                enabled: true,
                                caldav_username: None,
                                caldav_password: None,
                            })
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap(),
    )
    .unwrap();

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/calendar/feeds/{}/refresh",
                    created.feed.id
                ))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/calendar/feeds/{}", created.feed.id))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);

    let ev_after: CalendarEventsResponse = serde_json::from_slice(
        &to_bytes(
            app.clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(format!("/api/v1/calendar/events?from={today}&to={today}"))
                        .header("authorization", format!("Bearer {pat}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(ev_after.events.is_empty());

    // Redirect 302 must be blocked by Policy::none()
    let redir_feed: FeedResponse = serde_json::from_slice(
        &to_bytes(
            app.clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/calendar/feeds")
                        .header("authorization", format!("Bearer {pat}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&CreateFeedRequest {
                                name: "Redirect Trap".to_string(),
                                kind: InboundFeedKind::Ics,
                                url: format!("http://{addr}/redirect.ics"),
                                color: None,
                                enabled: true,
                                caldav_username: None,
                                caldav_password: None,
                            })
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap(),
    )
    .unwrap();

    let redir_refresh = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/calendar/feeds/{}/refresh",
                    redir_feed.feed.id
                ))
                .header("authorization", format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(redir_refresh.status(), StatusCode::BAD_GATEWAY);

    mock_server.abort();
}

#[tokio::test]
async fn calendar_store_selects_durable_file_for_postgres_and_enforces_0600_wal_permissions() {
    use std::path::Path;

    use crate::calendar_sync::store::DEFAULT_CALENDAR_DB_PATH;
    use crate::config::DatabaseBackend;

    // 1. PostgreSQL URL without OPENDING_CALENDAR_DB_PATH must use a durable file, NOT in-memory
    let pg_cfg = ServerConfig {
        database_url: "postgres://opending:secret@db.internal:5432/opending".to_string(),
        database_backend: DatabaseBackend::Postgres,
        ..ServerConfig::default()
    };
    let pg_store = CalendarStore::from_server_config_with_override(&pg_cfg, None);
    assert_eq!(
        pg_store.file_path(),
        Some(Path::new(DEFAULT_CALENDAR_DB_PATH))
    );

    // Explicit override takes precedence
    let override_store =
        CalendarStore::from_server_config_with_override(&pg_cfg, Some("/var/lib/opending/cal.db"));
    assert_eq!(
        override_store.file_path(),
        Some(Path::new("/var/lib/opending/cal.db"))
    );

    // In-memory SQLite stays in-memory
    let mem_cfg = ServerConfig {
        database_url: "sqlite::memory:".to_string(),
        database_backend: DatabaseBackend::Sqlite,
        ..ServerConfig::default()
    };
    let mem_store = CalendarStore::from_server_config_with_override(&mem_cfg, None);
    assert_eq!(mem_store.file_path(), None);

    // File-backed SQLite uses sibling <stem>-calendar.db
    let sqlite_cfg = ServerConfig {
        database_url: "sqlite://./data/custom.db?mode=rwc".to_string(),
        database_backend: DatabaseBackend::Sqlite,
        ..ServerConfig::default()
    };
    let sqlite_store = CalendarStore::from_server_config_with_override(&sqlite_cfg, None);
    assert_eq!(
        sqlite_store.file_path(),
        Some(Path::new("./data/custom-calendar.db"))
    );

    // 2. File-backed WAL initialization enforces 0o600 on .db, -wal, and -shm after init_schema
    let temp_dir = std::env::temp_dir().join(format!("opending-cal-perm-{}", Uuid::now_v7()));
    let db_path = temp_dir.join("calendar.db");
    let store = CalendarStore::from_file(&db_path);
    let key1 = store
        .get_or_init_encryption_key(None)
        .await
        .expect("init key");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let dir_mode = std::fs::metadata(&temp_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "parent dir must be 0o700");

        let db_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(db_mode, 0o600, ".db file must be 0o600");

        let wal_path = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
        assert!(
            wal_path.exists(),
            "-wal file should exist after init_schema write"
        );
        let wal_mode = std::fs::metadata(&wal_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(wal_mode, 0o600, "-wal file must be 0o600");

        let shm_path = std::path::PathBuf::from(format!("{}-shm", db_path.display()));
        if shm_path.exists() {
            let shm_mode = std::fs::metadata(&shm_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(shm_mode, 0o600, "-shm file must be 0o600");
        }
    }

    // Reopening from disk preserves the local fallback AES key across restarts
    let reopened = CalendarStore::from_file(&db_path);
    let key2 = reopened
        .get_or_init_encryption_key(None)
        .await
        .expect("reload persisted key");
    assert_eq!(key1, key2);

    let _ = std::fs::remove_dir_all(&temp_dir);
}
