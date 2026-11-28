//! Comprehensive unit & integration tests for the M5-2 automated backup & restore engine.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get, put};
use jiff::Timestamp;
use opending_core::{
    LifecycleState, ProcessingState, Task, TaskId, Timestamp as CoreTimestamp, UserId,
};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, watch};
use url::Url;
use uuid::Uuid;

use crate::backup::cli::{
    BackupCliCommand, execute_backup_command, parse_backup_args, resolve_sqlite_source_path,
};
use crate::backup::config::{
    BACKUP_CRON_ENV, BACKUP_ENCRYPTION_KEY_ENV, BACKUP_LOCAL_DIR_ENV, BACKUP_RETENTION_DAYS_ENV,
    BACKUP_S3_ACCESS_KEY_ENV, BACKUP_S3_BUCKET_ENV, BACKUP_S3_ENDPOINT_ENV, BACKUP_S3_PREFIX_ENV,
    BACKUP_S3_REGION_ENV, BACKUP_S3_SECRET_KEY_ENV, BackupConfig, BackupEncryptionKey,
    CronSchedule, DEFAULT_BACKUP_CRON, DEFAULT_RETENTION_DAYS, MIN_KEEP_BACKUPS, S3BackupConfig,
};
use crate::backup::crypto::{
    BackupCipher, BackupCryptoError, ENCRYPTED_MAGIC, decode_backup, encode_backup, gzip_compress,
    gzip_decompress_with_limit, is_encrypted, is_gzip, sha256_hex,
};
use crate::backup::local::LocalBackupSink;
use crate::backup::retention::{RetentionPolicy, select_expired_backups};
use crate::backup::s3::{S3BackupSink, parse_list_objects_v2_xml, sign_s3_request, unescape_xml};
use crate::backup::scheduler::{BackupMetrics, BackupService};
use crate::backup::sqlite_hot::{
    PrivateTempDirGuard, check_sqlite_integrity, create_file_mode_0600, create_hot_snapshot,
    restore_backup_file, verify_backup_file,
};
use crate::backup::{
    BackupError, BackupObject, BackupSink, format_backup_filename, parse_backup_filename_timestamp,
};
use crate::config::ServerConfig;
use crate::db::{SqliteRepository, User, UserRepo, UserRole, WorkspaceRepo};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("opending-backup-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("temp dir should be created");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn core_ts(ms: i64) -> CoreTimestamp {
    CoreTimestamp::from_millis(ms)
}

fn make_user(tag: &str) -> User {
    let suffix = Uuid::now_v7().simple().to_string();
    User {
        id: UserId::new(),
        email: format!("{tag}-{suffix}@example.com"),
        username: format!("{tag}_{suffix}"),
        display_name: format!("Backup User {tag}"),
        password_hash: Some("$argon2id$v=19$m=19456,t=2,p=1$salt$hash".to_string()),
        role: UserRole::Member,
        disabled_at: None,
        created_at: core_ts(1_700_000_000_000),
        updated_at: core_ts(1_700_000_000_000),
    }
}

fn make_task(owner: UserId, title: &str, notes: &str, updated_ms: i64) -> Task {
    Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: notes.to_string(),
        processing: ProcessingState::Inbox,
        parent: None,
        deadline: None,
        effort_minutes: Some(15),
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: owner,
        updated_by: owner,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: core_ts(1_700_000_001_000),
        updated_at: core_ts(updated_ms),
    }
}

// =========================================================================
// 1. Concurrent-write hot backup + integrity check + restore row parity
// =========================================================================

#[tokio::test]
async fn concurrent_write_hot_backup_verifies_and_restores_with_full_row_parity() {
    let tmp = TempDirGuard::new("concurrent-hot");
    let source_db_path = tmp.path().join("live.db");
    let backup_dir = tmp.path().join("backups");
    let restored_db_path = tmp.path().join("restored.db");
    let source_url = format!("sqlite://{}?mode=rwc", source_db_path.display());

    let repo = SqliteRepository::connect(&source_url, 4)
        .await
        .expect("live SQLite WAL repo should connect");

    let user = make_user("hotbackup");
    repo.create_user(&user)
        .await
        .expect("seed user should succeed");

    // Seed 25 baseline tasks before concurrent writes begin.
    let mut baseline_tasks = Vec::new();
    for i in 0..25 {
        let task = make_task(
            user.id,
            &format!("Baseline Task {i:02}"),
            &format!("Baseline notes payload {i}"),
            1_700_000_010_000 + i,
        );
        repo.upsert_task(user.id, &task)
            .await
            .expect("baseline task insert should succeed");
        baseline_tasks.push(task);
    }

    // Spawn a continuous background writer inserting & updating tasks while VACUUM INTO runs.
    let stop_flag = Arc::new(AtomicBool::new(false));
    let committed_writes = Arc::new(AtomicUsize::new(0));
    let writer_repo = repo.clone();
    let writer_stop = Arc::clone(&stop_flag);
    let writer_counter = Arc::clone(&committed_writes);
    let first_baseline = baseline_tasks[0].clone();
    let owner_id = user.id;

    let writer_handle = tokio::spawn(async move {
        let mut seq: usize = 0;
        while !writer_stop.load(Ordering::Relaxed) {
            seq += 1;
            let t = make_task(
                owner_id,
                &format!("Concurrent Task {seq}"),
                &format!("Written concurrently at seq {seq}"),
                1_700_001_000_000 + seq as i64,
            );
            writer_repo
                .upsert_task(owner_id, &t)
                .await
                .expect("concurrent insert must succeed while VACUUM INTO runs");

            let mut updated = first_baseline.clone();
            updated.notes = format!("Updated concurrently to rev {seq}");
            updated.updated_at = core_ts(1_700_002_000_000 + seq as i64);
            writer_repo
                .upsert_task(owner_id, &updated)
                .await
                .expect("concurrent update must succeed while VACUUM INTO runs");

            writer_counter.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
        }
    });

    // Wait until background writer has actively produced concurrent WAL traffic.
    while committed_writes.load(Ordering::Relaxed) < 5 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let encryption_key = BackupEncryptionKey::new(b"super-secret-backup-passphrase".to_vec())
        .expect("key should construct");
    let config = BackupConfig {
        local_dir: Some(backup_dir.clone()),
        encryption_key: Some(encryption_key.clone()),
        ..BackupConfig::default()
    };
    let metrics = Arc::new(BackupMetrics::new());
    let service =
        BackupService::from_config(source_db_path.clone(), config.clone(), Arc::clone(&metrics))
            .expect("backup service should build");

    // Execute encrypted hot backup DURING active concurrent writes.
    let concurrent_report = service
        .run_backup_once()
        .await
        .expect("hot backup during concurrent writes must succeed");
    assert!(concurrent_report.encrypted);
    assert!(concurrent_report.size_bytes > 0);
    assert!(concurrent_report.uncompressed_size_bytes > 0);
    assert_eq!(metrics.snapshot().successes_total, 1);
    assert_eq!(metrics.snapshot().failures_total, 0);

    let concurrent_artifact_path = backup_dir.join(&concurrent_report.filename);
    assert!(concurrent_artifact_path.exists());

    // Verify Unix 0o600 permissions on stored backup artifact.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&concurrent_artifact_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "local backup artifact must be 0o600");
    }

    // Verify artifact integrity independently (decrypt -> gunzip -> PRAGMA integrity_check == ok).
    let cipher = BackupCipher::from_secret_key(encryption_key.as_bytes()).unwrap();
    let verified = verify_backup_file(&concurrent_artifact_path, Some(&cipher))
        .await
        .expect("concurrent hot backup artifact must pass integrity_check");
    assert_eq!(verified.sha256, concurrent_report.sha256);
    assert!(verified.encrypted);

    // Stop concurrent writer cleanly so we can also assert exact 100% row parity.
    stop_flag.store(true, Ordering::Relaxed);
    writer_handle
        .await
        .expect("background writer task should exit cleanly");
    assert!(
        committed_writes.load(Ordering::Relaxed) >= 5,
        "background writer should have committed writes"
    );

    // First verify the concurrent snapshot restores cleanly and contains all 25 baseline tasks + consistent concurrent tasks.
    let concurrent_restore_path = tmp.path().join("restored-concurrent.db");
    // Pre-create stale -wal/-shm sidecars to confirm restore removes them safely.
    fs::write(
        format!("{}-wal", concurrent_restore_path.display()),
        b"stale-wal-garbage",
    )
    .unwrap();
    fs::write(
        format!("{}-shm", concurrent_restore_path.display()),
        b"stale-shm-garbage",
    )
    .unwrap();

    restore_backup_file(
        &concurrent_artifact_path,
        &concurrent_restore_path,
        Some(&cipher),
    )
    .await
    .expect("concurrent backup restore must succeed");
    assert!(
        !PathBuf::from(format!("{}-wal", concurrent_restore_path.display())).exists(),
        "stale -wal sidecar must be removed"
    );
    assert!(
        !PathBuf::from(format!("{}-shm", concurrent_restore_path.display())).exists(),
        "stale -shm sidecar must be removed"
    );

    let concurrent_restored_repo = SqliteRepository::connect(
        &format!("sqlite://{}?mode=rwc", concurrent_restore_path.display()),
        2,
    )
    .await
    .expect("restored concurrent DB must open cleanly");
    let concurrent_tasks = concurrent_restored_repo
        .list_tasks_by_owner(user.id, true)
        .await
        .expect("listing tasks from restored concurrent DB should succeed");
    assert!(
        concurrent_tasks.len() >= 30,
        "restored concurrent snapshot should contain all 25 baseline tasks plus concurrent writes, got {}",
        concurrent_tasks.len()
    );
    for base in &baseline_tasks {
        assert!(
            concurrent_tasks.iter().any(|t| t.id == base.id),
            "baseline task {} missing from concurrent hot backup",
            base.id
        );
    }

    // Now run a final hot backup after writer quiesced and verify 100% EXACT row-for-row parity!
    let final_report = service
        .run_backup_once()
        .await
        .expect("quiesced hot backup should succeed");
    let final_artifact_path = backup_dir.join(&final_report.filename);

    restore_backup_file(&final_artifact_path, &restored_db_path, Some(&cipher))
        .await
        .expect("final restore should succeed");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&restored_db_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "restored DB must have 0o600 permissions");
    }

    let restored_repo = SqliteRepository::connect(
        &format!("sqlite://{}?mode=rwc", restored_db_path.display()),
        2,
    )
    .await
    .expect("restored DB must open with SqliteRepository");

    let mut live_tasks = repo.list_tasks_by_owner(user.id, true).await.unwrap();
    let mut restored_tasks = restored_repo
        .list_tasks_by_owner(user.id, true)
        .await
        .unwrap();
    live_tasks.sort_by_key(|t| t.id);
    restored_tasks.sort_by_key(|t| t.id);

    assert_eq!(
        restored_tasks.len(),
        live_tasks.len(),
        "100% task count parity required"
    );
    assert_eq!(
        restored_tasks, live_tasks,
        "100% row-for-row task parity required"
    );

    let restored_user = restored_repo
        .get_user_by_id(user.id)
        .await
        .unwrap()
        .expect("restored user must exist");
    assert_eq!(restored_user.email, user.email);
    assert_eq!(restored_user.username, user.username);
}

// =========================================================================
// 2. Encryption/decryption round-trip + wrong-key & tampered rejection
// =========================================================================

#[test]
fn crypto_round_trip_and_tamper_wrong_key_rejection() {
    let payload = b"SQLite format 3\0mock-database-payload-for-compression-and-gcm-test".repeat(16);

    // Unencrypted gzip round-trip
    let plain_encoded = encode_backup(&payload, None).expect("gzip encode should succeed");
    assert!(is_gzip(&plain_encoded));
    assert!(!is_encrypted(&plain_encoded));
    let (plain_decoded, was_enc) =
        decode_backup(&plain_encoded, None).expect("gzip decode should succeed");
    assert!(!was_enc);
    assert_eq!(plain_decoded, payload);

    // Encrypted AES-256-GCM round-trip with ODBK\x01 magic header
    let cipher_a = BackupCipher::from_secret_key(b"correct-horse-battery-staple").unwrap();
    let cipher_b = BackupCipher::from_secret_key(b"wrong-key-material").unwrap();

    let enc1 = encode_backup(&payload, Some(&cipher_a)).expect("encrypted encode should succeed");
    let enc2 = encode_backup(&payload, Some(&cipher_a)).expect("second encode should succeed");
    assert!(is_encrypted(&enc1));
    assert_eq!(&enc1[..5], ENCRYPTED_MAGIC);
    // Random 96-bit nonce ensures distinct ciphertexts for identical plaintext.
    assert_ne!(enc1, enc2);

    let (dec, was_enc) = decode_backup(&enc1, Some(&cipher_a)).expect("decrypt should succeed");
    assert!(was_enc);
    assert_eq!(dec, payload);

    // Missing key -> EncryptionKeyRequired
    let missing_err = decode_backup(&enc1, None).expect_err("must require key");
    assert_eq!(missing_err, BackupCryptoError::EncryptionKeyRequired);

    // Wrong key -> AuthenticationFailed
    let wrong_key_err = decode_backup(&enc1, Some(&cipher_b)).expect_err("wrong key must fail");
    assert_eq!(wrong_key_err, BackupCryptoError::AuthenticationFailed);

    // Tampered ciphertext body -> AuthenticationFailed
    let mut tampered_body = enc1.clone();
    let last_idx = tampered_body.len() - 1;
    tampered_body[last_idx] ^= 0x01;
    let tamper_err =
        decode_backup(&tampered_body, Some(&cipher_a)).expect_err("tampered body must fail");
    assert_eq!(tamper_err, BackupCryptoError::AuthenticationFailed);

    // Tampered nonce -> AuthenticationFailed
    let mut tampered_nonce = enc1.clone();
    tampered_nonce[6] ^= 0x80;
    let nonce_err =
        decode_backup(&tampered_nonce, Some(&cipher_a)).expect_err("tampered nonce must fail");
    assert_eq!(nonce_err, BackupCryptoError::AuthenticationFailed);

    // Tampered header -> MalformedEnvelope
    let mut bad_header = enc1.clone();
    bad_header[4] = 0x02;
    let header_err = cipher_a
        .decrypt(&bad_header)
        .expect_err("wrong version byte must fail");
    assert!(matches!(
        header_err,
        BackupCryptoError::MalformedEnvelope(_)
    ));

    // Empty key rejected
    assert_eq!(
        BackupCipher::from_secret_key(b"").unwrap_err(),
        BackupCryptoError::EmptyKey
    );

    // Secret redaction in Debug output
    assert!(!format!("{cipher_a:?}").contains("correct-horse"));
    let ek = BackupEncryptionKey::new(b"top-secret-key".to_vec()).unwrap();
    assert!(!format!("{ek:?}").contains("top-secret-key"));
    let s3_cfg = S3BackupConfig::new(
        "my-bucket",
        None,
        "us-east-1",
        "AKIA_PUBLIC",
        "SECRET_MUST_NOT_LEAK",
        "backups",
    );
    assert!(!format!("{s3_cfg:?}").contains("SECRET_MUST_NOT_LEAK"));
}

// =========================================================================
// 3. Retention pruning: min_keep = 3 + zero deletions on backup failure
// =========================================================================

#[test]
fn retention_always_preserves_min_keep_3_even_when_all_backups_exceed_retention_days() {
    let now: Timestamp = "2026-11-28T03:00:00Z".parse().unwrap();
    let policy = RetentionPolicy::with_min_keep(30, 1); // even if caller asks for 1, floor is 3!
    assert_eq!(policy.effective_min_keep(), MIN_KEEP_BACKUPS);

    // Create 6 backups all OLDER than 30 days (ages 40..90 days).
    let backups: Vec<BackupObject> = [40, 50, 60, 70, 80, 90]
        .iter()
        .enumerate()
        .map(|(i, days_ago)| {
            let created_at =
                Timestamp::from_second(now.as_second() - i64::from(*days_ago) * 86_400).unwrap();
            BackupObject {
                key: format_backup_filename(created_at, &format!("0000000{i}"), false),
                size_bytes: 1024,
                created_at,
            }
        })
        .collect();

    let expired = select_expired_backups(&backups, now, &policy);
    assert_eq!(expired.len(), 3, "only the 3 oldest should be expired");
    // The 3 newest (40, 50, 60 days old) MUST NOT be in `expired`.
    for kept in &backups[..3] {
        assert!(
            !expired.iter().any(|e| e.key == kept.key),
            "newest backup {} must be preserved by min_keep=3",
            kept.key
        );
    }
    // The 3 oldest (70, 80, 90 days old) MUST be in `expired`.
    for old in &backups[3..] {
        assert!(
            expired.iter().any(|e| e.key == old.key),
            "old backup {} should be selected for pruning",
            old.key
        );
    }

    // With <= 3 backups all 365 days old, ZERO are expired.
    let only_three = &backups[3..];
    assert!(select_expired_backups(only_three, now, &policy).is_empty());
}

#[tokio::test]
async fn failed_backup_never_deletes_existing_backups_or_runs_retention_pruning() {
    let tmp = TempDirGuard::new("failure-no-prune");
    let backup_dir = tmp.path().join("backups");
    let sink = LocalBackupSink::new(backup_dir.clone());

    // Pre-populate 5 very old backups (all 100+ days old, well past retention_days = 7).
    let now: Timestamp = "2026-11-28T03:00:00Z".parse().unwrap();
    for i in 0..5 {
        let ts = Timestamp::from_second(now.as_second() - (100 + i) * 86_400).unwrap();
        let name = format_backup_filename(ts, &format!("deadbeef{i}"), false);
        sink.put(&name, b"pre-existing-backup-artifact")
            .await
            .expect("seed old backup should succeed");
    }
    assert_eq!(sink.list().await.unwrap().len(), 5);

    // Point BackupService at a corrupted non-SQLite file so VACUUM INTO fails loudly.
    let corrupt_db = tmp.path().join("corrupt.db");
    fs::write(&corrupt_db, b"not a valid sqlite database at all").unwrap();

    let config = BackupConfig {
        local_dir: Some(backup_dir.clone()),
        retention_days: 7,
        min_keep: MIN_KEEP_BACKUPS,
        ..BackupConfig::default()
    };
    let metrics = Arc::new(BackupMetrics::new());
    let service = BackupService::from_config(corrupt_db, config, Arc::clone(&metrics)).unwrap();

    let err = service
        .run_backup_at(now)
        .await
        .expect_err("corrupted source DB backup must fail");
    assert!(
        matches!(
            err,
            BackupError::Sqlite(_) | BackupError::IntegrityCheckFailed(_)
        ),
        "unexpected error variant: {err}"
    );

    // Metrics must reflect the failure without touching successes.
    let snap = metrics.snapshot();
    assert_eq!(snap.failures_total, 1);
    assert_eq!(snap.successes_total, 0);
    assert_eq!(snap.last_success_timestamp, 0);

    // CRITICAL INVARIANT: All 5 old backups MUST still exist untouched!
    let remaining = sink.list().await.unwrap();
    assert_eq!(
        remaining.len(),
        5,
        "retention pruning MUST NOT run when the new backup failed"
    );

    // Also verify corrupt integrity_check deletes temp files and never leaves artifacts.
    let check_err = check_sqlite_integrity(&tmp.path().join("corrupt.db")).await;
    assert!(check_err.is_err());

    // And verify restore of a corrupt artifact does NOT overwrite an existing target DB.
    let existing_target = tmp.path().join("existing.db");
    fs::write(&existing_target, b"original-database-bytes").unwrap();
    let bad_artifact = tmp.path().join("bad.sqlite.gz");
    fs::write(
        &bad_artifact,
        encode_backup(b"corrupt-non-sqlite", None).unwrap(),
    )
    .unwrap();
    let restore_err = restore_backup_file(&bad_artifact, &existing_target, None).await;
    assert!(restore_err.is_err());
    assert_eq!(
        fs::read(&existing_target).unwrap(),
        b"original-database-bytes",
        "failed restore must leave target DB untouched"
    );
}

// =========================================================================
// 4. Mock Axum S3 server test: exact SigV4 verification, PUT, LIST, DELETE
// =========================================================================

type MockS3ObjectStore = Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>>;

#[derive(Debug, Clone)]
struct MockS3State {
    access_key: String,
    secret_key: String,
    region: String,
    bucket: String,
    objects: MockS3ObjectStore,
    verified_requests: Arc<Mutex<Vec<(String, String)>>>,
    page_size: usize,
}

fn verify_sigv4_headers(
    state: &MockS3State,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), (StatusCode, String)> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::FORBIDDEN, "missing Authorization header".into()))?;
    let amz_date = headers
        .get("x-amz-date")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::FORBIDDEN, "missing x-amz-date header".into()))?;
    let payload_hash = headers
        .get("x-amz-content-sha256")
        .and_then(|v| v.to_str().ok())
        .ok_or((
            StatusCode::FORBIDDEN,
            "missing x-amz-content-sha256 header".into(),
        ))?;
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::FORBIDDEN, "missing Host header".into()))?;

    let actual_payload_hash = sha256_hex(body);
    if payload_hash != actual_payload_hash {
        return Err((StatusCode::FORBIDDEN, "payload SHA-256 mismatch".into()));
    }

    // Parse x-amz-date (`YYYYMMDDTHHMMSSZ`) back into Timestamp.
    let iso = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &amz_date[0..4],
        &amz_date[4..6],
        &amz_date[6..8],
        &amz_date[9..11],
        &amz_date[11..13],
        &amz_date[13..15],
    );
    let ts: Timestamp = iso
        .parse()
        .map_err(|_| (StatusCode::FORBIDDEN, "invalid x-amz-date".into()))?;

    let full_url = Url::parse(&format!("http://{host}{uri}"))
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("bad url: {e}")))?;
    let owned_pairs: Vec<(String, String)> = full_url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let query_refs: Vec<(&str, &str)> = owned_pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let content_type = headers.get("content-type").and_then(|v| v.to_str().ok());

    let expected = sign_s3_request(
        method.as_str(),
        &full_url,
        &query_refs,
        body,
        content_type,
        &state.region,
        &state.access_key,
        &state.secret_key,
        ts,
    )
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    if auth != expected.authorization {
        return Err((
            StatusCode::FORBIDDEN,
            format!(
                "SigV4 mismatch:\n  got:      {auth}\n  expected: {}",
                expected.authorization
            ),
        ));
    }

    Ok(())
}

async fn mock_s3_list_handler(
    State(state): State<MockS3State>,
    AxumPath(bucket): AxumPath<String>,
    Query(params): Query<BTreeMap<String, String>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> impl IntoResponse {
    if bucket != state.bucket {
        return (StatusCode::NOT_FOUND, "NoSuchBucket".to_string());
    }
    if let Err(err) = verify_sigv4_headers(&state, &method, &uri, &headers, b"") {
        return err;
    }
    if params.get("list-type").map(String::as_str) != Some("2") {
        return (StatusCode::BAD_REQUEST, "expected list-type=2".to_string());
    }

    state
        .verified_requests
        .lock()
        .await
        .push(("GET".to_string(), uri.to_string()));

    let prefix = params.get("prefix").cloned().unwrap_or_default();
    let start_offset: usize = params
        .get("continuation-token")
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);

    let store = state.objects.lock().await;
    let matched: Vec<(&String, &(Vec<u8>, String))> = store
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .collect();

    let end = (start_offset + state.page_size).min(matched.len());
    let is_truncated = end < matched.len();
    let page_items = if start_offset < matched.len() {
        &matched[start_offset..end]
    } else {
        &[]
    };

    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">"#,
    );
    xml.push_str(&format!("<Name>{}</Name>", state.bucket));
    xml.push_str(&format!("<Prefix>{prefix}</Prefix>"));
    xml.push_str(&format!("<IsTruncated>{is_truncated}</IsTruncated>"));
    if is_truncated {
        xml.push_str(&format!(
            "<NextContinuationToken>{end}</NextContinuationToken>"
        ));
    }
    for (key, (bytes, last_modified)) in page_items {
        xml.push_str(&format!(
            "<Contents><Key>{key}</Key><LastModified>{last_modified}</LastModified><Size>{}</Size></Contents>",
            bytes.len()
        ));
    }
    xml.push_str("</ListBucketResult>");

    (StatusCode::OK, xml)
}

async fn mock_s3_put_handler(
    State(state): State<MockS3State>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if bucket != state.bucket {
        return (StatusCode::NOT_FOUND, "NoSuchBucket".to_string());
    }
    if let Err(err) = verify_sigv4_headers(&state, &method, &uri, &headers, &body) {
        return err;
    }

    state
        .verified_requests
        .lock()
        .await
        .push(("PUT".to_string(), key.clone()));
    state
        .objects
        .lock()
        .await
        .insert(key, (body.to_vec(), "2026-11-28T03:00:00.000Z".to_string()));

    (StatusCode::OK, String::new())
}

async fn mock_s3_delete_handler(
    State(state): State<MockS3State>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> impl IntoResponse {
    if bucket != state.bucket {
        return (StatusCode::NOT_FOUND, "NoSuchBucket".to_string());
    }
    if let Err(err) = verify_sigv4_headers(&state, &method, &uri, &headers, b"") {
        return err;
    }

    state
        .verified_requests
        .lock()
        .await
        .push(("DELETE".to_string(), key.clone()));
    state.objects.lock().await.remove(&key);

    (StatusCode::NO_CONTENT, String::new())
}

#[tokio::test]
async fn mock_axum_s3_verifies_sigv4_upload_xml_list_pagination_and_retention_delete() {
    let tmp = TempDirGuard::new("mock-s3");
    let source_db_path = tmp.path().join("source.db");
    let repo = SqliteRepository::connect(
        &format!("sqlite://{}?mode=rwc", source_db_path.display()),
        2,
    )
    .await
    .unwrap();
    let user = make_user("s3user");
    repo.create_user(&user).await.unwrap();
    repo.upsert_task(
        user.id,
        &make_task(user.id, "S3 Task", "Backed up to S3", 1_700_000_005_000),
    )
    .await
    .unwrap();

    let state = MockS3State {
        access_key: "AKIA_TEST_KEY".to_string(),
        secret_key: "super-secret-s3-signing-key-12345".to_string(),
        region: "us-east-1".to_string(),
        bucket: "opending-backups".to_string(),
        objects: Arc::new(Mutex::new(BTreeMap::new())),
        verified_requests: Arc::new(Mutex::new(Vec::new())),
        page_size: 2, // Force multi-page ListObjectsV2 pagination!
    };

    // Pre-seed 4 old backups (all 45..75 days old) under prefix `prod/sqlite/`.
    let now: Timestamp = "2026-11-28T03:00:00Z".parse().unwrap();
    let mut seeded_old_keys = Vec::new();
    for (idx, days_ago) in [45, 55, 65, 75].iter().enumerate() {
        let ts = Timestamp::from_second(now.as_second() - i64::from(*days_ago) * 86_400).unwrap();
        let filename = format_backup_filename(ts, &format!("old0000{idx}"), false);
        let full_key = format!("prod/sqlite/{filename}");
        state.objects.lock().await.insert(
            full_key.clone(),
            (b"old-backup-bytes".to_vec(), ts.to_string()),
        );
        seeded_old_keys.push((filename, full_key));
    }
    // Also seed an unrelated non-backup object that must be ignored by listing & retention!
    state.objects.lock().await.insert(
        "prod/sqlite/README.txt".to_string(),
        (b"ignore me".to_vec(), "2020-01-01T00:00:00Z".to_string()),
    );

    let router = Router::new()
        .route("/{bucket}", get(mock_s3_list_handler))
        .route(
            "/{bucket}/{*key}",
            put(mock_s3_put_handler).delete(mock_s3_delete_handler),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let s3_config = S3BackupConfig::new(
        "opending-backups",
        Some(format!("http://{addr}")),
        "us-east-1",
        "AKIA_TEST_KEY",
        "super-secret-s3-signing-key-12345",
        "prod/sqlite",
    );
    let config = BackupConfig {
        s3: Some(s3_config.clone()),
        retention_days: 30,
        min_keep: MIN_KEEP_BACKUPS,
        ..BackupConfig::default()
    };
    let metrics = Arc::new(BackupMetrics::new());
    let service = BackupService::from_config(source_db_path, config, Arc::clone(&metrics))
        .expect("S3 backup service should construct");

    let report = service
        .run_backup_at(now)
        .await
        .expect("S3 backup + retention should succeed against mock SigV4 server");
    assert_eq!(
        report.uploaded_sinks,
        vec!["s3://opending-backups/prod/sqlite"]
    );
    assert_eq!(metrics.snapshot().successes_total, 1);

    // After uploading 1 new backup + 4 old backups = 5 total; retention_days=30, min_keep=3:
    // Keep 1 new + 2 newest old (45d, 55d) = 3 backups; delete 2 oldest (65d, 75d)!
    let (_, retention_report) = &report.retention_reports[0];
    assert_eq!(retention_report.kept, 3);
    assert_eq!(retention_report.deleted.len(), 2);
    assert!(retention_report.deleted.contains(&seeded_old_keys[2].0));
    assert!(retention_report.deleted.contains(&seeded_old_keys[3].0));

    // Confirm remaining objects on mock S3 server via S3BackupSink::list_objects
    let s3_sink = S3BackupSink::new(s3_config).unwrap();
    let listed = s3_sink.list().await.unwrap();
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].key, report.filename);
    assert_eq!(listed[1].key, seeded_old_keys[0].0);
    assert_eq!(listed[2].key, seeded_old_keys[1].0);

    // Confirm uploaded bytes pass full verification!
    let uploaded_full_key = format!("prod/sqlite/{}", report.filename);
    let uploaded_bytes = state
        .objects
        .lock()
        .await
        .get(&uploaded_full_key)
        .expect("uploaded backup must exist in mock S3")
        .0
        .clone();
    assert_eq!(sha256_hex(&uploaded_bytes), report.sha256);

    // Unrelated file was never touched
    assert!(
        state
            .objects
            .lock()
            .await
            .contains_key("prod/sqlite/README.txt")
    );

    // Confirm PUT, paginated GET, and DELETE all passed strict SigV4 verification!
    let reqs = state.verified_requests.lock().await;
    assert!(reqs.iter().any(|(m, _)| m == "PUT"));
    assert!(reqs.iter().filter(|(m, _)| m == "GET").count() >= 3);
    assert_eq!(reqs.iter().filter(|(m, _)| m == "DELETE").count(), 2);

    server_handle.abort();
}

#[test]
fn xml_list_objects_v2_parser_handles_entities_and_pagination() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <IsTruncated>true</IsTruncated>
  <NextContinuationToken>tok&amp;2</NextContinuationToken>
  <Contents>
    <Key>prefix/opending-backup-20261128T030000Z-aaaa1111.sqlite.gz</Key>
    <LastModified>2026-11-28T03:00:00.000Z</LastModified>
    <Size>4096</Size>
  </Contents>
</ListBucketResult>"#;
    let parsed = parse_list_objects_v2_xml(xml).unwrap();
    assert!(parsed.is_truncated);
    assert_eq!(parsed.next_continuation_token.as_deref(), Some("tok&2"));
    assert_eq!(parsed.objects.len(), 1);
    assert_eq!(parsed.objects[0].size_bytes, 4096);
    assert_eq!(
        parsed.objects[0].last_modified,
        Some("2026-11-28T03:00:00Z".parse().unwrap())
    );
}

// =========================================================================
// 5. Cron parser tests (`0 3 * * *`, `*/15 * * * *`, ranges, lists, errors)
// =========================================================================

#[test]
fn cron_schedule_parses_and_computes_next_fire_times() {
    // Daily 03:00 UTC
    let daily = CronSchedule::from_str("0 3 * * *").unwrap();
    assert_eq!(
        daily.next_fire_after("2026-11-28T02:15:30Z".parse().unwrap()),
        Some("2026-11-28T03:00:00Z".parse().unwrap())
    );
    // Exact boundary advances strictly to the NEXT occurrence (next day)
    assert_eq!(
        daily.next_fire_after("2026-11-28T03:00:00Z".parse().unwrap()),
        Some("2026-11-29T03:00:00Z".parse().unwrap())
    );
    assert_eq!(
        daily.next_fire_after("2026-11-28T03:00:01Z".parse().unwrap()),
        Some("2026-11-29T03:00:00Z".parse().unwrap())
    );

    // Every 15 minutes
    let every_15 = CronSchedule::from_str("*/15 * * * *").unwrap();
    assert_eq!(
        every_15.next_fire_after("2026-11-28T10:00:00Z".parse().unwrap()),
        Some("2026-11-28T10:15:00Z".parse().unwrap())
    );
    assert_eq!(
        every_15.next_fire_after("2026-11-28T10:44:59Z".parse().unwrap()),
        Some("2026-11-28T10:45:00Z".parse().unwrap())
    );
    assert_eq!(
        every_15.next_fire_after("2026-11-28T10:45:00Z".parse().unwrap()),
        Some("2026-11-28T11:00:00Z".parse().unwrap())
    );

    // Ranges & lists: weekdays (Mon-Fri = 1-5) at 02:30 and 14:30
    // 2026-11-28 is Saturday -> next weekday is Monday 2026-11-30
    let weekdays = CronSchedule::from_str("30 2,14 * * 1-5").unwrap();
    assert_eq!(
        weekdays.next_fire_after("2026-11-28T00:00:00Z".parse().unwrap()),
        Some("2026-11-30T02:30:00Z".parse().unwrap())
    );
    assert_eq!(
        weekdays.next_fire_after("2026-11-30T02:30:00Z".parse().unwrap()),
        Some("2026-11-30T14:30:00Z".parse().unwrap())
    );

    // Stepped range + Sunday=7 alias + leap day
    let stepped = CronSchedule::from_str("5-25/10 0 * * 7").unwrap();
    // 2026-11-29 is Sunday
    assert_eq!(
        stepped.next_fire_after("2026-11-28T23:59:00Z".parse().unwrap()),
        Some("2026-11-29T00:05:00Z".parse().unwrap())
    );
    assert_eq!(
        stepped.next_fire_after("2026-11-29T00:05:00Z".parse().unwrap()),
        Some("2026-11-29T00:15:00Z".parse().unwrap())
    );

    let leap_day = CronSchedule::from_str("0 0 29 2 *").unwrap();
    assert_eq!(
        leap_day.next_fire_after("2026-11-28T00:00:00Z".parse().unwrap()),
        Some("2028-02-29T00:00:00Z".parse().unwrap())
    );

    // Invalid cron expressions rejected
    assert!(CronSchedule::from_str("0 3 * *").is_err());
    assert!(CronSchedule::from_str("60 3 * * *").is_err());
    assert!(CronSchedule::from_str("0 24 * * *").is_err());
    assert!(CronSchedule::from_str("*/0 * * * *").is_err());
    assert!(CronSchedule::from_str("10-5 * * * *").is_err());
    assert!(CronSchedule::from_str("0 3 0 * *").is_err());
    assert!(CronSchedule::from_str("0 3 * 13 *").is_err());
}

// =========================================================================
// 6. Config, filename parsing, CLI args, and scheduler graceful shutdown
// =========================================================================

#[test]
fn config_cli_and_filename_helpers_behave_as_expected() {
    // Defaults: disabled when no destination configured
    let default_cfg = BackupConfig::from_lookup(|_| None).unwrap();
    assert!(!default_cfg.is_enabled());
    assert!(!default_cfg.cron_configured);
    assert_eq!(default_cfg.cron.expression(), DEFAULT_BACKUP_CRON);
    assert_eq!(default_cfg.retention_days, DEFAULT_RETENTION_DAYS);
    assert_eq!(default_cfg.min_keep, MIN_KEEP_BACKUPS);

    // Full config with local + S3 + encryption
    let full_cfg = BackupConfig::from_lookup(|key| match key {
        BACKUP_CRON_ENV => Some("*/30 * * * *".to_string()),
        BACKUP_LOCAL_DIR_ENV => Some("/data/backups".to_string()),
        BACKUP_S3_BUCKET_ENV => Some("my-s3-bucket".to_string()),
        BACKUP_S3_ENDPOINT_ENV => Some("https://r2.example.com/".to_string()),
        BACKUP_S3_REGION_ENV => Some("auto".to_string()),
        BACKUP_S3_ACCESS_KEY_ENV => Some("AKIA123".to_string()),
        BACKUP_S3_SECRET_KEY_ENV => Some("SECRET456".to_string()),
        BACKUP_S3_PREFIX_ENV => Some("/opending/prod/".to_string()),
        BACKUP_RETENTION_DAYS_ENV => Some("14".to_string()),
        BACKUP_ENCRYPTION_KEY_ENV => Some("my-enc-key".to_string()),
        _ => None,
    })
    .unwrap();
    assert!(full_cfg.is_enabled());
    assert!(full_cfg.cron_configured);
    assert_eq!(full_cfg.local_dir, Some(PathBuf::from("/data/backups")));
    assert_eq!(full_cfg.retention_days, 14);
    let s3 = full_cfg.s3.as_ref().unwrap();
    assert_eq!(s3.bucket, "my-s3-bucket");
    assert_eq!(s3.endpoint.as_deref(), Some("https://r2.example.com"));
    assert_eq!(s3.region, "auto");
    assert_eq!(s3.prefix, "opending/prod");

    // Partial S3 config rejected
    assert!(
        BackupConfig::from_lookup(|key| match key {
            BACKUP_S3_BUCKET_ENV => Some("bucket-only".to_string()),
            _ => None,
        })
        .is_err()
    );

    // Filename timestamp round-trip
    let ts: Timestamp = "2026-11-28T03:04:05Z".parse().unwrap();
    let name = format_backup_filename(ts, "abcd1234", true);
    assert_eq!(
        name,
        "opending-backup-20261128T030405Z-abcd1234.sqlite.gz.enc"
    );
    assert_eq!(parse_backup_filename_timestamp(&name), Some(ts));

    // CLI argument parsing
    assert_eq!(
        parse_backup_args(&["now".into()]).unwrap(),
        BackupCliCommand::Now
    );
    assert_eq!(
        parse_backup_args(&["verify".into(), "/tmp/b.sqlite.gz".into()]).unwrap(),
        BackupCliCommand::Verify {
            file: PathBuf::from("/tmp/b.sqlite.gz")
        }
    );
    assert_eq!(
        parse_backup_args(&[
            "restore".into(),
            "/tmp/b.sqlite.gz".into(),
            "--target".into(),
            "/data/opending.db".into()
        ])
        .unwrap(),
        BackupCliCommand::Restore {
            file: PathBuf::from("/tmp/b.sqlite.gz"),
            target: PathBuf::from("/data/opending.db"),
        }
    );
    assert_eq!(
        parse_backup_args(&[
            "restore".into(),
            "--target=/data/opending.db".into(),
            "/tmp/b.sqlite.gz".into(),
        ])
        .unwrap(),
        BackupCliCommand::Restore {
            file: PathBuf::from("/tmp/b.sqlite.gz"),
            target: PathBuf::from("/data/opending.db"),
        }
    );
    assert!(parse_backup_args(&[]).is_err());
    assert!(parse_backup_args(&["restore".into(), "/tmp/b.sqlite.gz".into()]).is_err());

    // Source DB resolution rejects in-memory SQLite and Postgres
    let mem_cfg = ServerConfig::with_database_url("sqlite::memory:").unwrap();
    assert!(resolve_sqlite_source_path(&mem_cfg).is_err());
    let pg_cfg = ServerConfig::with_database_url("postgres://localhost/opending").unwrap();
    assert!(resolve_sqlite_source_path(&pg_cfg).is_err());
    let file_cfg = ServerConfig::with_database_url("sqlite://./data/opending.db?mode=rwc").unwrap();
    assert_eq!(
        resolve_sqlite_source_path(&file_cfg).unwrap(),
        PathBuf::from("./data/opending.db")
    );
}

#[tokio::test]
async fn scheduler_shuts_down_cleanly_on_watch_signal_and_hot_snapshot_works() {
    let tmp = TempDirGuard::new("scheduler-shutdown");
    let db_path = tmp.path().join("sched.db");
    let backup_dir = tmp.path().join("backups");

    let _repo = SqliteRepository::connect(&format!("sqlite://{}?mode=rwc", db_path.display()), 2)
        .await
        .unwrap();

    // Direct hot snapshot check
    let raw = create_hot_snapshot(&db_path, tmp.path()).await.unwrap();
    assert!(raw.starts_with(b"SQLite format 3\0"));

    let config = BackupConfig {
        local_dir: Some(backup_dir),
        ..BackupConfig::default()
    };
    let service = Arc::new(
        BackupService::from_config(db_path, config, Arc::new(BackupMetrics::new())).unwrap(),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handle = service.spawn_scheduler(shutdown_rx);

    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("scheduler must stop promptly on shutdown signal")
        .expect("scheduler task must not panic");
}

#[tokio::test]
async fn cli_verify_and_restore_commands_work_end_to_end() {
    let tmp = TempDirGuard::new("cli-e2e");
    let source_db = tmp.path().join("source.db");
    let backup_dir = tmp.path().join("backups");
    let restored_db = tmp.path().join("cli-restored.db");

    let repo = SqliteRepository::connect(&format!("sqlite://{}?mode=rwc", source_db.display()), 2)
        .await
        .unwrap();
    let user = make_user("cliuser");
    repo.create_user(&user).await.unwrap();
    repo.upsert_task(
        user.id,
        &make_task(
            user.id,
            "CLI Restore Task",
            "Verify via CLI",
            1_700_000_099_000,
        ),
    )
    .await
    .unwrap();

    let config = BackupConfig {
        local_dir: Some(backup_dir.clone()),
        ..BackupConfig::default()
    };
    let service =
        BackupService::from_config(source_db, config, Arc::new(BackupMetrics::new())).unwrap();
    let report = service.run_backup_once().await.unwrap();
    let artifact = backup_dir.join(&report.filename);

    let verify_out = execute_backup_command(BackupCliCommand::Verify {
        file: artifact.clone(),
    })
    .await
    .expect("CLI verify should succeed");
    assert!(verify_out.starts_with("OK "));
    assert!(verify_out.contains(&report.sha256));

    let restore_out = execute_backup_command(BackupCliCommand::Restore {
        file: artifact,
        target: restored_db.clone(),
    })
    .await
    .expect("CLI restore should succeed");
    assert!(restore_out.starts_with("RESTORED "));
    assert!(restore_out.contains(&report.sha256));

    let restored_repo =
        SqliteRepository::connect(&format!("sqlite://{}?mode=rwc", restored_db.display()), 2)
            .await
            .unwrap();
    let tasks = restored_repo
        .list_tasks_by_owner(user.id, true)
        .await
        .unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "CLI Restore Task");
}

// =========================================================================
// 7. Security & edge-case regression tests (review hardening)
// =========================================================================

#[test]
fn gzip_decompression_enforces_size_cap_against_gzip_bombs() {
    let payload = vec![b'A'; 4096];
    let compressed = gzip_compress(&payload).expect("compress should succeed");
    assert!(compressed.len() < 128, "payload should compress tightly");

    // Exact cap succeeds
    let ok = gzip_decompress_with_limit(&compressed, 4096).expect("exact limit should pass");
    assert_eq!(ok.len(), 4096);

    // One byte over cap fails loudly with Decompression error
    let err = gzip_decompress_with_limit(&compressed, 4095)
        .expect_err("payload exceeding limit must be rejected");
    assert!(
        matches!(err, BackupCryptoError::Decompression(ref msg) if msg.contains("exceeds maximum")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn private_temp_dir_0700_and_atomic_0600_file_creation() {
    let tmp = TempDirGuard::new("perms-check");
    let dir_path = {
        let guard = PrivateTempDirGuard::create_in(tmp.path(), "priv").unwrap();
        let path = guard.path().to_path_buf();
        assert!(path.is_dir());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "private temp dir must be 0o700");
        }

        let file_path = path.join("secret.sqlite");
        let _file = create_file_mode_0600(&file_path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "created temp file must be 0o600");
        }
        // `create_new(true)` must reject overwriting an existing file
        assert!(create_file_mode_0600(&file_path).is_err());
        path
    };

    // RAII drop must remove the private directory and its contents
    assert!(!dir_path.exists());
}

#[test]
fn cron_dow_seven_ranges_are_validated_before_normalization() {
    // `7-7` must match Sunday ONLY (not all weekdays!)
    let sunday_only = CronSchedule::from_str("0 3 * * 7-7").unwrap();
    // 2026-11-28 is Saturday -> next fire is Sunday 2026-11-29 03:00
    assert_eq!(
        sunday_only.next_fire_after("2026-11-28T00:00:00Z".parse().unwrap()),
        Some("2026-11-29T03:00:00Z".parse().unwrap())
    );
    // After Sunday 03:00 -> next fire must jump a full week to Sunday 2026-12-06 03:00!
    assert_eq!(
        sunday_only.next_fire_after("2026-11-29T03:00:00Z".parse().unwrap()),
        Some("2026-12-06T03:00:00Z".parse().unwrap())
    );

    // `5-7` still matches Fri(5), Sat(6), Sun(0)
    let weekend = CronSchedule::from_str("0 3 * * 5-7").unwrap();
    // 2026-11-27 is Friday
    assert_eq!(
        weekend.next_fire_after("2026-11-27T00:00:00Z".parse().unwrap()),
        Some("2026-11-27T03:00:00Z".parse().unwrap())
    );
    assert_eq!(
        weekend.next_fire_after("2026-11-27T03:00:00Z".parse().unwrap()),
        Some("2026-11-28T03:00:00Z".parse().unwrap())
    );
    assert_eq!(
        weekend.next_fire_after("2026-11-28T03:00:00Z".parse().unwrap()),
        Some("2026-11-29T03:00:00Z".parse().unwrap())
    );
    // After Sunday 2026-11-29 -> skips Mon-Thu to Friday 2026-12-04
    assert_eq!(
        weekend.next_fire_after("2026-11-29T03:00:00Z".parse().unwrap()),
        Some("2026-12-04T03:00:00Z".parse().unwrap())
    );

    // `7-5` is an inverted range and MUST fail cleanly
    assert!(CronSchedule::from_str("0 3 * * 7-5").is_err());
    assert!(CronSchedule::from_str("0 3 * * 8-8").is_err());
}

#[test]
fn xml_unescape_single_pass_and_attribute_tag_parsing() {
    assert_eq!(unescape_xml("&amp;lt;"), "&lt;");
    assert_eq!(
        unescape_xml("&amp;amp;&lt;tag&gt;&quot;x&quot;&apos;y&apos;"),
        "&amp;<tag>\"x\"'y'"
    );

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <KeyCount>1</KeyCount>
  <IsTruncated xml:space="preserve">true</IsTruncated>
  <NextContinuationToken encoding="raw">a&amp;lt;b</NextContinuationToken>
  <Contents xmlns:s3="urn:test">
    <Key type="string">prod/opending-backup-20261128T030000Z-11112222.sqlite.gz</Key>
    <LastModified format="iso">2026-11-28T03:00:00.000Z</LastModified>
    <Size unit="bytes">2048</Size>
  </Contents>
</ListBucketResult>"#;

    let page = parse_list_objects_v2_xml(xml).expect("XML with attributes should parse");
    assert!(page.is_truncated);
    assert_eq!(page.next_continuation_token.as_deref(), Some("a&lt;b"));
    assert_eq!(page.objects.len(), 1);
    assert_eq!(
        page.objects[0].key,
        "prod/opending-backup-20261128T030000Z-11112222.sqlite.gz"
    );
    assert_eq!(page.objects[0].size_bytes, 2048);
}

#[tokio::test]
async fn s3_list_objects_terminates_on_repeated_continuation_token() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_handler = Arc::clone(&calls);

    let router = Router::new().route(
        "/loop-bucket",
        get(move || {
            let counter = Arc::clone(&calls_handler);
            async move {
                counter.fetch_add(1, Ordering::Relaxed);
                (
                    StatusCode::OK,
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <IsTruncated>true</IsTruncated>
  <NextContinuationToken>stuck-token</NextContinuationToken>
</ListBucketResult>"#,
                )
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let cfg = S3BackupConfig::new(
        "loop-bucket",
        Some(format!("http://{addr}")),
        "us-east-1",
        "AKIA",
        "SECRET",
        "",
    );
    let sink = S3BackupSink::new(cfg).unwrap();
    let err = sink
        .list_objects()
        .await
        .expect_err("repeated NextContinuationToken must error instead of infinite loop");
    assert!(
        matches!(err, BackupError::S3(ref msg) if msg.contains("repeated NextContinuationToken")),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "must stop on the second page as soon as token repeats"
    );

    server_handle.abort();
}
