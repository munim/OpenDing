use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::post;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use opending_core::{
    ActorType, CalendarDate, IanaTz, LifecycleState, LocalWallTime, PlanningBucket,
    ProcessingState, Reminder, ReminderId, ReminderState, Task, TaskId, Timestamp, UserId,
    UserTaskPlan,
};
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, build_app};
use crate::auth::crypto::generate_pat;
use crate::auth::{AuthConfig, AuthContext, Scope, ScopeSet};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::realtime::{LiveDeltaEvent, RealtimeHub};
use crate::reminders::channels::apprise::send_apprise;
use crate::reminders::channels::gotify::send_gotify;
use crate::reminders::channels::ntfy::send_ntfy;
use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::reminders::channels::web_push::{
    aes128_gcm_encrypt, build_vapid_authorization, encrypt_web_push_payload_deterministic,
    send_web_push,
};
use crate::reminders::channels::ws::{ReminderClearReason, ReminderWsEvent};
use crate::reminders::channels::{HttpDeliveryConfig, NotificationPayload, build_http_client};
use crate::reminders::scheduler::{ReminderConfig, ReminderService};
use crate::reminders::store::{NotificationChannelKind, ReminderStore, VapidKeypair};
use crate::reminders::tz::{SnoozePreset, compute_fire_at_utc, compute_snooze_until};
use crate::sharing::{SharingService, user_scope_key};
use crate::sync::SyncService;

// ============================================================================
// Helpers
// ============================================================================

async fn seed_user(repo: &dyn Repository, email: &str) -> User {
    let now = Timestamp(1_700_000_000_000);
    let user = User {
        id: UserId::new(),
        email: email.to_string(),
        username: email.split('@').next().unwrap_or("user").to_string(),
        display_name: "Test User".to_string(),
        password_hash: None,
        role: UserRole::Member,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.create_user(&user).await.expect("seed user");
    user
}

fn make_auth(user_id: UserId) -> AuthContext {
    AuthContext {
        user_id,
        session_id: Some(Uuid::now_v7()),
        token_id: None,
        actor_type: ActorType::Human,
        scopes: ScopeSet::from_scopes([Scope::Read, Scope::WriteTasks, Scope::Sync]),
        forbid_hard_delete: false,
        via_cookie: false,
    }
}

fn make_task(owner_id: UserId, title: &str, deadline: Option<CalendarDate>) -> Task {
    let now = Timestamp(1_700_000_000_000);
    Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: "Test reminder notes".to_string(),
        processing: ProcessingState::Processed,
        parent: None,
        deadline,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: owner_id,
        updated_by: owner_id,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: now,
        updated_at: now,
    }
}

fn make_plan(user_id: UserId, task_id: TaskId, date: CalendarDate) -> UserTaskPlan {
    UserTaskPlan {
        user_id,
        task_id,
        planning: PlanningBucket::Scheduled(date),
        evening_intent: false,
        today_order: None,
        updated_at: Timestamp(1_700_000_000_000),
    }
}

fn generate_test_sub_keys() -> (String, String) {
    let secret = SecretKey::from_slice(&[7u8; 32]).expect("valid scalar");
    let pub_point = secret.public_key().to_encoded_point(false);
    let p256dh = URL_SAFE_NO_PAD.encode(pub_point.as_bytes());
    let auth = URL_SAFE_NO_PAD.encode([42u8; 16]);
    (p256dh, auth)
}

fn test_service(
    repo: Arc<dyn Repository>,
    realtime: RealtimeHub,
    store: ReminderStore,
    allow_private_lan: bool,
) -> Arc<ReminderService> {
    let sharing = Arc::new(SharingService::new(Arc::clone(&repo)));
    let sync = Arc::new(SyncService::new(
        Arc::clone(&repo),
        sharing,
        realtime.clone(),
    ));
    let config = ReminderConfig {
        poll_interval: Duration::from_secs(15),
        public_url: "https://tasks.example.test".to_string(),
        ssrf_policy: SsrfPolicy { allow_private_lan },
        http_delivery: HttpDeliveryConfig {
            timeout: Duration::from_secs(2),
            max_retries: 2,
            retry_base_delay: Duration::from_millis(10),
        },
    };
    Arc::new(ReminderService::new(repo, sync, realtime, store, config))
}

#[derive(Debug, Clone)]
struct CapturedHttpRequest {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Debug, Clone)]
struct MockHttpState {
    captured: Arc<Mutex<Vec<CapturedHttpRequest>>>,
    counter: Arc<AtomicUsize>,
    statuses: Arc<Vec<StatusCode>>,
}

async fn spawn_mock_http_server(
    statuses: Vec<StatusCode>,
) -> (String, Arc<Mutex<Vec<CapturedHttpRequest>>>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let state = MockHttpState {
        captured: Arc::clone(&captured),
        counter: Arc::new(AtomicUsize::new(0)),
        statuses: Arc::new(statuses),
    };

    let app = Router::new()
        .fallback(post(
            |AxumState(state): AxumState<MockHttpState>,
             uri: axum::http::Uri,
             headers: HeaderMap,
             body: axum::body::Bytes| async move {
                let idx = state.counter.fetch_add(1, Ordering::SeqCst);
                let hdrs = headers
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.as_str().to_ascii_lowercase(),
                            v.to_str().unwrap_or("").to_string(),
                        )
                    })
                    .collect();
                state.captured.lock().await.push(CapturedHttpRequest {
                    path: uri.path().to_string(),
                    headers: hdrs,
                    body: body.to_vec(),
                });
                let status = state
                    .statuses
                    .get(idx)
                    .copied()
                    .or_else(|| state.statuses.last().copied())
                    .unwrap_or(StatusCode::OK);
                (status, "ok")
            },
        ))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://127.0.0.1:{}", addr.port()), captured)
}

// ============================================================================
// 1. IANA TZ & DST-Safe Fire-Time & Snooze Tests
// ============================================================================

#[test]
fn dst_spring_forward_gap_shifts_to_first_valid_instant_after_gap() {
    // America/New_York 2026-03-08: clocks jump 02:00 EST (-05:00) -> 03:00 EDT (-04:00).
    // Wall time 02:30 does not exist. First valid instant after gap is 03:00:00-04:00 = 07:00:00Z.
    let date = CalendarDate::new(2026, 3, 8).unwrap();
    let time = LocalWallTime::new(2, 30).unwrap();
    let tz = IanaTz::new("America/New_York").unwrap();

    let fire_ms = compute_fire_at_utc(date, time, &tz).expect("spring-forward fire instant");
    let expected: jiff::Timestamp = "2026-03-08T07:00:00Z".parse().unwrap();
    assert_eq!(fire_ms, Timestamp(expected.as_millisecond()));
}

#[test]
fn dst_spring_forward_half_hour_gap_lord_howe() {
    // Australia/Lord_Howe 2026-10-04: clocks jump 02:00 (+10:30) -> 02:30 (+11:00).
    // Wall time 02:15 does not exist; first valid instant is 02:30+11:00 = 2026-10-03T15:30:00Z.
    let date = CalendarDate::new(2026, 10, 4).unwrap();
    let time = LocalWallTime::new(2, 15).unwrap();
    let tz = IanaTz::new("Australia/Lord_Howe").unwrap();

    let fire_ms = compute_fire_at_utc(date, time, &tz).expect("lord howe gap");
    let expected: jiff::Timestamp = "2026-10-03T15:30:00Z".parse().unwrap();
    assert_eq!(fire_ms, Timestamp(expected.as_millisecond()));
}

#[test]
fn dst_fall_back_overlap_fires_once_on_first_occurrence() {
    // America/New_York 2026-11-01: 01:30 occurs twice:
    //   1st occurrence: 01:30 EDT (-04:00) = 2026-11-01T05:30:00Z
    //   2nd occurrence: 01:30 EST (-05:00) = 2026-11-01T06:30:00Z
    // Must pick FIRST occurrence (05:30:00Z).
    let date = CalendarDate::new(2026, 11, 1).unwrap();
    let time = LocalWallTime::new(1, 30).unwrap();
    let tz = IanaTz::new("America/New_York").unwrap();

    let fire_ms = compute_fire_at_utc(date, time, &tz).expect("fall-back fire instant");
    let expected: jiff::Timestamp = "2026-11-01T05:30:00Z".parse().unwrap();
    assert_eq!(fire_ms, Timestamp(expected.as_millisecond()));
}

#[test]
fn snooze_presets_including_tomorrow_0900_in_user_tz() {
    let tz = IanaTz::new("America/New_York").unwrap();
    // 2026-03-07 22:00 EST (-05:00) = 2026-03-08T03:00:00Z (night before spring-forward!)
    let now_ts: jiff::Timestamp = "2026-03-08T03:00:00Z".parse().unwrap();
    let now_ms = Timestamp(now_ts.as_millisecond());

    assert_eq!(
        compute_snooze_until(now_ms, SnoozePreset::Minutes15, &tz).unwrap(),
        Timestamp(now_ms.0 + 15 * 60_000)
    );
    assert_eq!(
        compute_snooze_until(now_ms, SnoozePreset::Hours1, &tz).unwrap(),
        Timestamp(now_ms.0 + 3_600_000)
    );
    assert_eq!(
        compute_snooze_until(now_ms, SnoozePreset::Hours3, &tz).unwrap(),
        Timestamp(now_ms.0 + 3 * 3_600_000)
    );

    // Local date is 2026-03-07 -> tomorrow is 2026-03-08 09:00 EDT (-04:00) = 2026-03-08T13:00:00Z!
    let tomorrow_ms = compute_snooze_until(now_ms, SnoozePreset::Tomorrow0900, &tz).unwrap();
    let expected: jiff::Timestamp = "2026-03-08T13:00:00Z".parse().unwrap();
    assert_eq!(tomorrow_ms, Timestamp(expected.as_millisecond()));
}

// ============================================================================
// 2. Deadlines Never Auto-Fire & Restart At-Most-Once Dedup
// ============================================================================

#[tokio::test]
async fn deadline_without_explicit_reminder_never_fires() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let user = seed_user(repo.as_ref(), "deadline@example.com").await;

    let date = CalendarDate::new(2026, 5, 10).unwrap();
    let task = make_task(user.id, "Tax filing", Some(date));
    repo.upsert_task(user.id, &task).await.unwrap();
    repo.upsert_user_task_plan(&make_plan(user.id, task.id, date))
        .await
        .unwrap();

    let realtime = RealtimeHub::default();
    let svc = test_service(repo, realtime, ReminderStore::in_memory(), false);
    let mut ws_sub = svc.ws().subscribe(user.id);

    let now_ms: jiff::Timestamp = "2026-05-11T12:00:00Z".parse().unwrap();
    let report = svc
        .poll_once(Timestamp(now_ms.as_millisecond()))
        .await
        .unwrap();
    assert_eq!(report.scanned_reminders, 0);
    assert_eq!(report.due_count, 0);
    assert_eq!(report.dispatched_count, 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), ws_sub.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn restart_preserves_at_most_once_delivery_guarantee() {
    let tmp_dir = std::env::temp_dir().join(format!("opending-rem-test-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let main_db = tmp_dir.join("main.db");
    let rem_db = tmp_dir.join("reminders.db");
    let db_url = format!("sqlite://{}?mode=rwc", main_db.display());

    let date = CalendarDate::new(2026, 6, 15).unwrap();
    let time = LocalWallTime::new(9, 0).unwrap();
    let tz = IanaTz::new("UTC").unwrap();
    let fire_ms = compute_fire_at_utc(date, time, &tz).unwrap();

    let (user_id, task_id, reminder_id);

    // Phase 1: Initial server boot, create due reminder, poll once -> dispatches once.
    {
        let repo: Arc<dyn Repository> = Arc::new(
            SqliteRepository::connect(&db_url, 2)
                .await
                .expect("file sqlite repo"),
        );
        let user = seed_user(repo.as_ref(), "restart@example.com").await;
        user_id = user.id;

        let task = make_task(user.id, "Standup", None);
        task_id = task.id;
        repo.upsert_task(user.id, &task).await.unwrap();
        repo.upsert_user_task_plan(&make_plan(user.id, task.id, date))
            .await
            .unwrap();

        let reminder = Reminder {
            id: ReminderId::new(),
            task_id: task.id,
            time,
            timezone: tz.clone(),
            state: ReminderState::Pending,
            updated_at: Timestamp(fire_ms.0 - 60_000),
        };
        reminder_id = reminder.id;
        repo.upsert_reminder(&reminder).await.unwrap();

        let realtime = RealtimeHub::default();
        let store = ReminderStore::from_file(&rem_db);
        let svc = test_service(repo, realtime, store.clone(), false);
        let mut ws_sub = svc.ws().subscribe(user_id);

        let report1 = svc.poll_once(Timestamp(fire_ms.0 + 1_000)).await.unwrap();
        assert_eq!(report1.due_count, 1);
        assert_eq!(report1.dispatched_count, 1);
        assert_eq!(report1.skipped_dedup_count, 0);

        let evt = tokio::time::timeout(Duration::from_secs(1), ws_sub.recv())
            .await
            .expect("ws event")
            .expect("recv ok");
        assert!(matches!(
            evt,
            ReminderWsEvent::ReminderFired {
                reminder_id: rid,
                task_id: tid,
                ..
            } if rid == reminder_id && tid == task_id
        ));
        assert_eq!(store.count_deliveries(reminder_id).await.unwrap(), 1);
    }

    // Phase 2: Simulated full server restart — reopen BOTH SQLite DB and ReminderStore from disk.
    {
        let repo: Arc<dyn Repository> = Arc::new(
            SqliteRepository::connect(&db_url, 2)
                .await
                .expect("reopen sqlite repo"),
        );
        let realtime = RealtimeHub::default();
        let reopened_store = ReminderStore::from_file(&rem_db);
        let svc = test_service(repo, realtime, reopened_store.clone(), false);
        let mut ws_sub = svc.ws().subscribe(user_id);

        let report2 = svc.poll_once(Timestamp(fire_ms.0 + 30_000)).await.unwrap();
        assert_eq!(report2.due_count, 1);
        assert_eq!(
            report2.dispatched_count, 0,
            "must NOT re-fire after restart"
        );
        assert_eq!(report2.skipped_dedup_count, 1);
        assert_eq!(
            reopened_store.count_deliveries(reminder_id).await.unwrap(),
            1
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), ws_sub.recv())
                .await
                .is_err()
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

// ============================================================================
// 3. Snooze & Dismiss Synced Ops + WS ReminderCleared Broadcast
// ============================================================================

#[tokio::test]
async fn snooze_and_dismiss_write_synced_ops_and_broadcast_ws_cleared() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let user = seed_user(repo.as_ref(), "snooze@example.com").await;
    let auth = make_auth(user.id);

    let date = CalendarDate::new(2026, 7, 1).unwrap();
    let time = LocalWallTime::new(10, 0).unwrap();
    let tz = IanaTz::new("UTC").unwrap();
    let fire_ms = compute_fire_at_utc(date, time, &tz).unwrap();

    let task = make_task(user.id, "Deploy release", None);
    repo.upsert_task(user.id, &task).await.unwrap();
    repo.upsert_user_task_plan(&make_plan(user.id, task.id, date))
        .await
        .unwrap();

    let reminder = Reminder {
        id: ReminderId::new(),
        task_id: task.id,
        time,
        timezone: tz,
        state: ReminderState::Pending,
        updated_at: Timestamp(fire_ms.0 - 60_000),
    };
    repo.upsert_reminder(&reminder).await.unwrap();

    let realtime = RealtimeHub::default();
    let svc = test_service(
        Arc::clone(&repo),
        realtime.clone(),
        ReminderStore::in_memory(),
        false,
    );
    let mut typed_ws = svc.ws().subscribe(user.id);
    let mut hub_sub = realtime.subscribe(user_scope_key(user.id));

    // Snooze 15m -> synced op + ReminderCleared on WS + RealtimeHub!
    let snooze_now = Timestamp(fire_ms.0 + 5_000);
    let snooze_res = svc
        .snooze_reminder(
            &auth,
            reminder.id,
            Some(SnoozePreset::Minutes15),
            None,
            None,
            snooze_now,
        )
        .await
        .expect("snooze ok");

    assert_eq!(snooze_res.status, "snoozed");
    assert_eq!(
        snooze_res.until_utc_ms,
        Timestamp(snooze_now.0 + 15 * 60_000)
    );
    assert!(snooze_res.latest_seq >= 1);
    assert!(snooze_res.cleared_ws_receivers >= 2);

    // Persisted reminder state updated via SyncService::push.
    let persisted = repo.get_reminder(reminder.id).await.unwrap().unwrap();
    assert_eq!(
        persisted.state,
        ReminderState::Snoozed {
            until: snooze_res.until_utc_ms
        }
    );

    // Typed WS received ReminderCleared(Snoozed).
    let cleared = tokio::time::timeout(Duration::from_secs(1), typed_ws.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cleared,
        ReminderWsEvent::ReminderCleared {
            reminder_id: reminder.id,
            task_id: task.id,
            reason: ReminderClearReason::Snoozed {
                until_utc_ms: snooze_res.until_utc_ms
            },
            cleared_at_utc_ms: snooze_now,
        }
    );

    // RealtimeHub received both synced OpsAvailable and ReminderCleared signal.
    use tokio_stream::StreamExt;
    let mut saw_ops = false;
    let mut saw_clear_signal = false;
    for _ in 0..2 {
        if let Ok(Some(Ok(evt))) =
            tokio::time::timeout(Duration::from_secs(1), hub_sub.next()).await
        {
            match evt {
                LiveDeltaEvent::OpsAvailable { .. } => saw_ops = true,
                LiveDeltaEvent::ResyncRequired { reason }
                    if reason.starts_with("reminder_cleared:") =>
                {
                    saw_clear_signal = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_ops, "expected synced OpsAvailable on RealtimeHub");
    assert!(
        saw_clear_signal,
        "expected reminder_cleared signal on RealtimeHub"
    );

    // Snoozed reminder must NOT fire before `until_utc_ms`, and DOES fire at `until_utc_ms`.
    let before = svc
        .poll_once(Timestamp(snooze_res.until_utc_ms.0 - 1))
        .await
        .unwrap();
    assert_eq!(before.dispatched_count, 0);
    let at_snooze = svc.poll_once(snooze_res.until_utc_ms).await.unwrap();
    assert_eq!(at_snooze.dispatched_count, 1);

    // Drain the ReminderFired event before testing Dismiss.
    let _ = typed_ws.recv().await.unwrap();

    // Dismiss -> synced DismissReminder op + ReminderCleared(Dismissed).
    let dismiss_now = Timestamp(snooze_res.until_utc_ms.0 + 1_000);
    let dismiss_res = svc
        .dismiss_reminder(&auth, reminder.id, dismiss_now)
        .await
        .expect("dismiss ok");
    assert_eq!(dismiss_res.status, "dismissed");
    assert!(dismiss_res.latest_seq > snooze_res.latest_seq);

    let dismissed_persisted = repo.get_reminder(reminder.id).await.unwrap().unwrap();
    assert!(matches!(
        dismissed_persisted.state,
        ReminderState::Dismissed { .. }
    ));

    let cleared2 = tokio::time::timeout(Duration::from_secs(1), typed_ws.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cleared2,
        ReminderWsEvent::ReminderCleared {
            reminder_id: reminder.id,
            task_id: task.id,
            reason: ReminderClearReason::Dismissed,
            cleared_at_utc_ms: dismiss_now,
        }
    );
}

// ============================================================================
// 4. SSRF Blocking vs Private LAN Opt-In
// ============================================================================

#[test]
fn ssrf_blocks_private_loopback_link_local_by_default_and_allows_lan_opt_in() {
    let strict = SsrfPolicy {
        allow_private_lan: false,
    };
    let homelab = SsrfPolicy {
        allow_private_lan: true,
    };

    // Public IP passes both.
    assert!(
        strict
            .validate_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)))
            .is_ok()
    );
    assert!(
        homelab
            .validate_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)))
            .is_ok()
    );

    // Private / loopback / ULA blocked under strict, allowed under homelab opt-in.
    let lan_ips = [
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 10, 2)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6("fd12:3456:789a::1".parse().unwrap()),
    ];
    for ip in lan_ips {
        assert!(strict.validate_ip(ip).is_err(), "strict must block {ip}");
        assert!(homelab.validate_ip(ip).is_ok(), "homelab must allow {ip}");
    }

    // Metadata / link-local / unspecified ALWAYS blocked even with homelab opt-in!
    let always_blocked = [
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
        IpAddr::V6("fe80::1".parse().unwrap()),
        IpAddr::V6("::ffff:169.254.169.254".parse().unwrap()),
    ];
    for ip in always_blocked {
        assert!(strict.validate_ip(ip).is_err(), "strict must block {ip}");
        assert!(
            homelab.validate_ip(ip).is_err(),
            "homelab must still block {ip}"
        );
    }

    // Scheme & hostname checks.
    assert!(strict.validate_url_syntax("file:///etc/passwd").is_err());
    assert!(
        strict
            .validate_url_syntax("http://localhost:8080/topic")
            .is_err()
    );
    assert!(
        homelab
            .validate_url_syntax("http://localhost:8080/topic")
            .is_ok()
    );
    assert!(
        homelab
            .validate_url_syntax("http://metadata.google.internal/computeMetadata")
            .is_err()
    );

    // IPv4-compatible IPv6 (`::a.b.c.d`) and NAT64 (`64:ff9b::/96` & `64:ff9b:1::/48`) checks.
    let ipv4_compat_and_nat64_lan: [IpAddr; 3] = [
        IpAddr::V6("::127.0.0.1".parse().unwrap()),
        IpAddr::V6("64:ff9b::127.0.0.1".parse().unwrap()),
        IpAddr::V6("64:ff9b:1::10.0.0.1".parse().unwrap()),
    ];
    for ip in ipv4_compat_and_nat64_lan {
        assert!(strict.validate_ip(ip).is_err(), "strict must block {ip}");
        assert!(homelab.validate_ip(ip).is_ok(), "homelab allows LAN {ip}");
    }

    // Metadata embedded in IPv4-compatible IPv6 or NAT64 MUST remain blocked even in homelab mode.
    let ipv4_compat_and_nat64_metadata: [IpAddr; 3] = [
        IpAddr::V6("::169.254.169.254".parse().unwrap()),
        IpAddr::V6("64:ff9b::169.254.169.254".parse().unwrap()),
        IpAddr::V6("64:ff9b:1::169.254.169.254".parse().unwrap()),
    ];
    for ip in ipv4_compat_and_nat64_metadata {
        assert!(strict.validate_ip(ip).is_err(), "strict must block {ip}");
        assert!(
            homelab.validate_ip(ip).is_err(),
            "homelab must still block metadata {ip}"
        );
    }
}

#[tokio::test]
async fn ssrf_safe_resolver_blocks_localhost_at_connect_time() {
    let (mock_base, reqs) = spawn_mock_http_server(vec![StatusCode::OK]).await;
    let port = url::Url::parse(&mock_base).unwrap().port().unwrap();
    let strict_client = build_http_client(
        Duration::from_secs(2),
        SsrfPolicy {
            allow_private_lan: false,
        },
    );

    // Connecting to `localhost` must be rejected inside `SsrfSafeResolver::resolve()`.
    let res = strict_client
        .post(format!("http://localhost:{port}/rebinding-test"))
        .body("blocked")
        .send()
        .await;
    assert!(
        res.is_err(),
        "strict SsrfSafeResolver must reject localhost at connect time"
    );
    assert!(
        reqs.lock().await.is_empty(),
        "no request may reach localhost mock server"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reminders_store_enforces_0600_file_and_0700_dir_permissions_on_unix() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("opending-rem-perms-{}", Uuid::now_v7()));
    let nested_dir = tmp_dir.join("secrets");
    let db_path = nested_dir.join("opending-reminders.db");

    let store = ReminderStore::from_file(&db_path);
    // Trigger lazy pool init + schema creation + VAPID key persistence.
    let _vapid = store.get_or_create_vapid_keypair().await.unwrap();

    let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
    let file_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "newly created parent dir must be 0700");
    assert_eq!(file_mode, 0o600, "reminders sqlite db file must be 0600");

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

// ============================================================================
// 5. Crypto Verification: AES-128-GCM NIST Vector + RFC 8291 + VAPID ES256
// ============================================================================

#[test]
fn aes128_gcm_matches_nist_sp_800_38d_test_case_2() {
    // NIST SP 800-38D Test Case 2 (zero key, zero IV, zero 16-byte plaintext, empty AAD).
    let key = [0u8; 16];
    let nonce = [0u8; 12];
    let plaintext = [0u8; 16];
    let out = aes128_gcm_encrypt(&key, &nonce, &[], &plaintext);

    let expected_ct = hex::decode("0388dace60b6a392f328c2b971b2fe78").unwrap();
    let expected_tag = hex::decode("ab6e47d42cec13bdf53a67b21257bddf").unwrap();
    assert_eq!(&out[..16], expected_ct.as_slice());
    assert_eq!(&out[16..], expected_tag.as_slice());
}

#[test]
fn rfc_8291_appendix_a_deterministic_encryption_vector() {
    // Official RFC 8291 Appendix A test vector.
    let ua_pub_bytes = URL_SAFE_NO_PAD
        .decode("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4")
        .unwrap();
    let ua_public = PublicKey::from_sec1_bytes(&ua_pub_bytes).unwrap();
    let auth_secret: [u8; 16] = URL_SAFE_NO_PAD
        .decode("BTBZMqHH6r4Tts7J_aSIgg")
        .unwrap()
        .try_into()
        .unwrap();
    let as_priv_bytes = URL_SAFE_NO_PAD
        .decode("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")
        .unwrap();
    let as_secret = SecretKey::from_slice(&as_priv_bytes).unwrap();
    let salt: [u8; 16] = URL_SAFE_NO_PAD
        .decode("DGv6ra1nlYgDCS1FRnbzlw")
        .unwrap()
        .try_into()
        .unwrap();
    let plaintext = b"When I grow up, I want to be a watermelon";

    let body = encrypt_web_push_payload_deterministic(
        &ua_public,
        &auth_secret,
        &as_secret,
        &salt,
        plaintext,
    )
    .expect("rfc8291 encrypt");

    let expected = URL_SAFE_NO_PAD
        .decode(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN",
        )
        .unwrap();
    assert_eq!(
        body, expected,
        "must match RFC 8291 Appendix A byte-for-byte"
    );
}

#[test]
fn vapid_jwt_signature_verifies_against_public_key() {
    let vapid = VapidKeypair::generate("mailto:alerts@example.com");
    let header = build_vapid_authorization(
        "https://fcm.googleapis.com/fcm/send/abc123",
        &vapid,
        1_750_000_000,
    )
    .expect("vapid header");

    assert!(header.starts_with("vapid t="));
    let parts: Vec<&str> = header.strip_prefix("vapid ").unwrap().split(", ").collect();
    let jwt = parts[0].strip_prefix("t=").unwrap();
    let pub_k = parts[1].strip_prefix("k=").unwrap();
    assert_eq!(pub_k, vapid.public_key_b64);

    let jwt_parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(jwt_parts.len(), 3);
    let claims: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt_parts[1]).unwrap()).unwrap();
    assert_eq!(claims["aud"], "https://fcm.googleapis.com");
    assert_eq!(claims["sub"], "mailto:alerts@example.com");

    let pub_bytes = URL_SAFE_NO_PAD.decode(pub_k).unwrap();
    let verifying_key = VerifyingKey::from_sec1_bytes(&pub_bytes).unwrap();
    let sig_bytes = URL_SAFE_NO_PAD.decode(jwt_parts[2]).unwrap();
    let sig = Signature::from_slice(&sig_bytes).unwrap();
    let signing_input = format!("{}.{}", jwt_parts[0], jwt_parts[1]);
    assert!(verifying_key.verify(signing_input.as_bytes(), &sig).is_ok());
}

// ============================================================================
// 6. Mock HTTP Delivery Tests: ntfy, Gotify, Apprise & Web Push 410 Auto-Cleanup
// ============================================================================

#[tokio::test]
async fn mock_http_delivery_ntfy_gotify_apprise_with_retries() {
    let ssrf = SsrfPolicy {
        allow_private_lan: true,
    };
    let client = build_http_client(Duration::from_secs(2), ssrf);
    let delivery_cfg = HttpDeliveryConfig {
        timeout: Duration::from_secs(2),
        max_retries: 2,
        retry_base_delay: Duration::from_millis(5),
    };
    let payload = NotificationPayload {
        reminder_id: ReminderId::new(),
        task_id: TaskId::new(),
        title: "Ship M4-1".to_string(),
        body: "Verify push delivery".to_string(),
        url: "https://tasks.example.test/?task=123".to_string(),
        fire_at_utc_ms: Timestamp(1_750_000_000_000),
        timezone: "UTC".to_string(),
    };
    let uid = UserId::new();

    // ntfy: 503 on first attempt, 200 on retry.
    let (ntfy_base, ntfy_reqs) =
        spawn_mock_http_server(vec![StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK]).await;
    let ntfy_ch = crate::reminders::store::NotificationChannelRecord {
        id: Uuid::now_v7(),
        user_id: uid,
        kind: NotificationChannelKind::Ntfy,
        name: "Homelab ntfy".to_string(),
        url: format!("{ntfy_base}/opending-alerts"),
        auth_token: Some("tk_secret".to_string()),
        priority: Some(4),
        enabled: true,
        created_at_ms: Timestamp(0),
        updated_at_ms: Timestamp(0),
    };
    let ntfy_res = send_ntfy(&client, &ssrf, delivery_cfg, &ntfy_ch, &payload).await;
    assert!(ntfy_res.ok);
    assert_eq!(ntfy_res.attempts, 2);
    let captured_ntfy = ntfy_reqs.lock().await;
    assert_eq!(captured_ntfy.len(), 2);
    assert_eq!(captured_ntfy[1].path, "/opending-alerts");
    assert!(
        captured_ntfy[1]
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer tk_secret")
    );
    assert!(
        captured_ntfy[1]
            .headers
            .iter()
            .any(|(k, v)| k == "title" && v == "Ship M4-1")
    );

    // Gotify: automatically appends `/message` and sends `X-Gotify-Key`.
    let (gotify_base, gotify_reqs) = spawn_mock_http_server(vec![StatusCode::OK]).await;
    let gotify_ch = crate::reminders::store::NotificationChannelRecord {
        id: Uuid::now_v7(),
        user_id: uid,
        kind: NotificationChannelKind::Gotify,
        name: "Homelab Gotify".to_string(),
        url: gotify_base.clone(),
        auth_token: Some("A_gotify_app_token".to_string()),
        priority: Some(7),
        enabled: true,
        created_at_ms: Timestamp(0),
        updated_at_ms: Timestamp(0),
    };
    let gotify_res = send_gotify(&client, &ssrf, delivery_cfg, &gotify_ch, &payload).await;
    assert!(gotify_res.ok);
    let captured_gotify = gotify_reqs.lock().await;
    assert_eq!(captured_gotify[0].path, "/message");
    assert!(
        captured_gotify[0]
            .headers
            .iter()
            .any(|(k, v)| k == "x-gotify-key" && v == "A_gotify_app_token")
    );
    let gotify_json: Value = serde_json::from_slice(&captured_gotify[0].body).unwrap();
    assert_eq!(gotify_json["title"], "Ship M4-1");
    assert_eq!(gotify_json["priority"], 7);

    // Apprise: sends JSON `{title, body, type}`.
    let (apprise_base, apprise_reqs) = spawn_mock_http_server(vec![StatusCode::OK]).await;
    let apprise_ch = crate::reminders::store::NotificationChannelRecord {
        id: Uuid::now_v7(),
        user_id: uid,
        kind: NotificationChannelKind::Apprise,
        name: "Homelab Apprise".to_string(),
        url: format!("{apprise_base}/notify/opending"),
        auth_token: Some("apprise_tok".to_string()),
        priority: None,
        enabled: true,
        created_at_ms: Timestamp(0),
        updated_at_ms: Timestamp(0),
    };
    let apprise_res = send_apprise(&client, &ssrf, delivery_cfg, &apprise_ch, &payload).await;
    assert!(apprise_res.ok);
    let captured_apprise = apprise_reqs.lock().await;
    assert_eq!(captured_apprise[0].path, "/notify/opending");
    let apprise_json: Value = serde_json::from_slice(&captured_apprise[0].body).unwrap();
    assert_eq!(apprise_json["title"], "Ship M4-1");
    assert_eq!(apprise_json["body"], "Verify push delivery");
}

#[tokio::test]
async fn web_push_410_gone_automatically_removes_dead_subscription() {
    let (push_base, push_reqs) = spawn_mock_http_server(vec![StatusCode::GONE]).await;
    let store = ReminderStore::in_memory();
    let user_id = UserId::new();
    let (p256dh, auth) = generate_test_sub_keys();
    let endpoint = format!("{push_base}/push/sub-1");

    let sub = store
        .upsert_push_subscription(user_id, &endpoint, &p256dh, &auth, Some("TestBrowser"))
        .await
        .unwrap();
    assert_eq!(
        store.list_push_subscriptions(user_id).await.unwrap().len(),
        1
    );

    let vapid = store.get_or_create_vapid_keypair().await.unwrap();
    let ssrf = SsrfPolicy {
        allow_private_lan: true,
    };
    let client = build_http_client(Duration::from_secs(2), ssrf);
    let payload = NotificationPayload {
        reminder_id: ReminderId::new(),
        task_id: TaskId::new(),
        title: "Expired Sub".to_string(),
        body: "Should cleanup".to_string(),
        url: "https://tasks.example.test/".to_string(),
        fire_at_utc_ms: Timestamp(1_750_000_000_000),
        timezone: "UTC".to_string(),
    };

    let result = send_web_push(
        &client,
        &store,
        &ssrf,
        HttpDeliveryConfig::default(),
        &vapid,
        &sub,
        &payload,
    )
    .await;

    assert!(!result.ok);
    assert_eq!(result.status_code, Some(410));
    assert!(
        result.removed_expired,
        "410 Gone must auto-remove subscription"
    );
    assert!(
        store
            .list_push_subscriptions(user_id)
            .await
            .unwrap()
            .is_empty(),
        "subscription table must be empty after 410 cleanup"
    );

    // Verify encrypted RFC 8291 payload & VAPID headers were sent.
    let reqs = push_reqs.lock().await;
    assert_eq!(reqs.len(), 1);
    assert!(
        reqs[0]
            .headers
            .iter()
            .any(|(k, v)| k == "content-encoding" && v == "aes128gcm")
    );
    assert!(
        reqs[0]
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v.starts_with("vapid t="))
    );
    assert!(reqs[0].body.len() > 86 + 16);
}

// ============================================================================
// 7. End-to-End HTTP Routes Test via AppState / build_app
// ============================================================================

#[tokio::test]
async fn notification_http_routes_end_to_end() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let server_cfg = ServerConfig::with_database_url("sqlite::memory:").unwrap();
    let auth_cfg = AuthConfig::from_server_config(&server_cfg);
    let mut state = AppState::new(
        server_cfg,
        Arc::clone(&repo),
        auth_cfg,
        RealtimeHub::default(),
    )
    .expect("app state");

    // Allow localhost mock targets inside this test.
    let mut rem_cfg = state.reminders.config().clone();
    rem_cfg.ssrf_policy.allow_private_lan = true;
    state.reminders = Arc::new(ReminderService::new(
        Arc::clone(&state.repo),
        Arc::clone(&state.sync),
        state.realtime.clone(),
        ReminderStore::in_memory(),
        rem_cfg,
    ));

    // Register a user and mint a PAT for clean bearer auth.
    let user = seed_user(repo.as_ref(), "routes@example.com").await;
    let generated_pat = generate_pat();
    repo.create_pat(&PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id: user.id,
        name: "test-pat".to_string(),
        token_prefix: generated_pat.prefix,
        token_hash: generated_pat.hash,
        scopes: vec![
            Scope::Read.as_str().to_string(),
            Scope::WriteTasks.as_str().to_string(),
            Scope::Sync.as_str().to_string(),
        ],
        expires_at: None,
        revoked_at: None,
        last_used_at: None,
        created_at: Timestamp(1_700_000_000_000),
    })
    .await
    .expect("create pat");
    let pat_plaintext = generated_pat.plaintext;

    let task = make_task(user.id, "Route task", None);
    repo.upsert_task(user.id, &task).await.unwrap();
    let reminder = Reminder {
        id: ReminderId::new(),
        task_id: task.id,
        time: LocalWallTime::new(14, 0).unwrap(),
        timezone: IanaTz::new("UTC").unwrap(),
        state: ReminderState::Pending,
        updated_at: Timestamp(1_700_000_000_000),
    };
    repo.upsert_reminder(&reminder).await.unwrap();

    let app = build_app(state);
    let bearer = format!("Bearer {pat_plaintext}");

    // 1. GET /api/v1/notifications/vapid-public-key
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/notifications/vapid-public-key")
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let vapid_json: Value = serde_json::from_slice(&body).unwrap();
    let pub_key = vapid_json["public_key"].as_str().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(pub_key).unwrap().len(), 65);

    // 2. POST & DELETE /api/v1/notifications/web-push/subscribe
    let (p256dh, auth_k) = generate_test_sub_keys();
    let sub_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/notifications/web-push/subscribe")
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "endpoint": "https://push.example.com/sub/xyz",
                        "keys": { "p256dh": p256dh, "auth": auth_k }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), StatusCode::CREATED);

    let unsub_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v1/notifications/web-push/subscribe")
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "endpoint": "https://push.example.com/sub/xyz" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsub_resp.status(), StatusCode::OK);
    let unsub_json: Value =
        serde_json::from_slice(&unsub_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(unsub_json["removed"], true);

    // 3. POST / GET / TEST / DELETE /api/v1/notifications/channels
    let (mock_url, mock_reqs) = spawn_mock_http_server(vec![StatusCode::OK]).await;
    let create_ch = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/notifications/channels")
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "kind": "ntfy",
                        "name": "Local ntfy",
                        "url": format!("{mock_url}/test-topic"),
                        "auth_token": "secret123",
                        "priority": 4
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_ch.status(), StatusCode::CREATED);
    let created_json: Value =
        serde_json::from_slice(&create_ch.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let channel_id = created_json["id"].as_str().unwrap().to_string();
    assert_eq!(created_json["has_auth_token"], true);
    assert!(created_json.get("auth_token").is_none());

    let list_ch = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/notifications/channels")
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_ch.status(), StatusCode::OK);
    let list_json: Value =
        serde_json::from_slice(&list_ch.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(list_json["channels"].as_array().unwrap().len(), 1);

    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/notifications/test")
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    assert_eq!(mock_reqs.lock().await.len(), 1);

    let del_ch = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/notifications/channels/{channel_id}"))
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_ch.status(), StatusCode::OK);

    // 4. POST /api/v1/notifications/reminders/{id}/snooze & /dismiss
    let snooze_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v1/notifications/reminders/{}/snooze",
                    reminder.id
                ))
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"preset":"1h"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snooze_resp.status(), StatusCode::OK);

    let dismiss_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v1/notifications/reminders/{}/dismiss",
                    reminder.id
                ))
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dismiss_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn background_scheduler_wakes_on_notify_and_shuts_down_cleanly() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let user = seed_user(repo.as_ref(), "wake@example.com").await;

    let date = CalendarDate::new(2020, 1, 2).unwrap();
    let time = LocalWallTime::new(8, 0).unwrap();
    let tz = IanaTz::new("UTC").unwrap();
    let task = make_task(user.id, "Wake loop task", None);
    repo.upsert_task(user.id, &task).await.unwrap();
    repo.upsert_user_task_plan(&make_plan(user.id, task.id, date))
        .await
        .unwrap();

    let reminder = Reminder {
        id: ReminderId::new(),
        task_id: task.id,
        time,
        timezone: tz,
        state: ReminderState::Pending,
        updated_at: Timestamp(1_500_000_000_000),
    };
    repo.upsert_reminder(&reminder).await.unwrap();

    let realtime = RealtimeHub::default();
    let svc = test_service(repo, realtime, ReminderStore::in_memory(), false);
    let mut ws_sub = svc.ws().subscribe(user.id);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let handle = svc.spawn_scheduler(shutdown_rx);

    let evt = tokio::time::timeout(Duration::from_secs(2), ws_sub.recv())
        .await
        .expect("scheduler should fire due reminder")
        .expect("ws recv");
    assert!(matches!(
        evt,
        ReminderWsEvent::ReminderFired {
            reminder_id,
            ..
        } if reminder_id == reminder.id
    ));

    // Wake and then gracefully stop.
    svc.wake();
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("scheduler should exit promptly")
        .expect("task join ok");

    // Verify env lookup for SSRF policy.
    assert!(
        SsrfPolicy::from_lookup(|k| (k == "OPENDING_ALLOW_PRIVATE_WEBHOOKS").then(|| "true".into()))
            .allow_private_lan
    );
    assert!(!SsrfPolicy::from_lookup(|_| None).allow_private_lan);
}
