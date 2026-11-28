//! End-to-end local IPC integration tests between `opending-desktop` and `opending` CLI.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opending_cli::{
    CapturePrefill, QuickCommitPayload, send_focus_main, send_open_quick_entry, send_quick_commit,
};
use opending_core::{StoragePort, StorageTransaction, UserId};
use opending_desktop::ipc::{IpcRequest, QuickEntryPrefill, spawn_ipc_server};
use opending_desktop::ipc_server::{
    ExpandedIpcRequest, ExpandedIpcResponse, QuickCommitRequest, execute_quick_commit,
    spawn_expanded_ipc_server,
};
use opending_desktop::storage::SqliteStorage;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_roundtrip_latency_permissions_and_cli_binary() {
    use std::os::unix::fs::PermissionsExt;

    let socket_path = std::env::temp_dir().join(format!("od-it-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket_path);

    let received: Arc<Mutex<Vec<IpcRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let received_cb = Arc::clone(&received);

    let server = spawn_ipc_server(
        socket_path.clone(),
        Arc::new(move |req| {
            received_cb.lock().unwrap().push(req);
            Ok(())
        }),
    )
    .expect("spawn desktop IPC server");

    // 1. Verify strict owner-only 0600 permissions on Unix socket.
    let mode = std::fs::symlink_metadata(&socket_path)
        .expect("read socket metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "Unix IPC socket must have 0600 permissions");

    // 2. Warmup + measure client->server->client local socket roundtrip latency (<10 ms).
    let prefill = CapturePrefill {
        title: Some("Follow up on ADR 0005".to_string()),
        notes: Some("Check SQLite WAL vacuum behavior".to_string()),
        url: Some("https://opending.dev/adr/0005".to_string()),
    };
    send_open_quick_entry(&socket_path, Some(prefill.clone())).expect("warmup IPC call");

    let start = Instant::now();
    send_open_quick_entry(&socket_path, Some(prefill)).expect("measured IPC call");
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(10),
        "local IPC socket roundtrip exceeded 10 ms: {elapsed:?}"
    );

    // 3. Invoke the real `opending` CLI binary end-to-end against the desktop IPC server.
    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let output = Command::new(cli_bin)
        .args([
            "capture",
            "--title",
            "Review M0-6 PR",
            "--notes",
            "Verify tray & CLI IPC",
            "--url",
            "https://github.com/munim/OpenDing/issues/6",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .expect("execute opending CLI binary");
    assert!(
        output.status.success(),
        "opending capture exited non-zero: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    let captured = received.lock().unwrap().clone();
    assert_eq!(captured.len(), 3);
    assert_eq!(
        captured[2],
        IpcRequest::OpenQuickEntry {
            prefill: Some(QuickEntryPrefill {
                title: Some("Review M0-6 PR".to_string()),
                notes: Some("Verify tray & CLI IPC".to_string()),
                url: Some("https://github.com/munim/OpenDing/issues/6".to_string()),
            }),
        }
    );

    // 4. Shutdown server and verify CLI reports clear diagnostic when daemon is stopped.
    server.shutdown().await;
    assert!(!socket_path.exists());

    let offline_output = Command::new(cli_bin)
        .args([
            "capture",
            "--title",
            "Offline test",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .expect("execute opending CLI while daemon stopped");
    assert!(!offline_output.status.success());
    let stderr = String::from_utf8_lossy(&offline_output.stderr);
    assert!(
        stderr.contains("start OpenDing Desktop"),
        "expected helpful daemon diagnostic on stderr, got: {stderr}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expanded_ipc_quick_commit_focus_and_under_10ms_benchmark() {
    let db_dir = std::env::temp_dir().join(format!("od-m33-db-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&db_dir);
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("workspace.sqlite");
    let socket_path = db_dir.join("ipc.sock");

    let storage = SqliteStorage::open(&db_path).expect("open SQLite WAL database");
    let focus_hits = Arc::new(AtomicUsize::new(0));
    let sync_wake_hits = Arc::new(AtomicUsize::new(0));

    let storage_cb = storage.clone();
    let focus_cb = Arc::clone(&focus_hits);
    let wake_cb = Arc::clone(&sync_wake_hits);

    let server = spawn_expanded_ipc_server(
        socket_path.clone(),
        Arc::new(move |req| {
            let storage = storage_cb.clone();
            let focus = Arc::clone(&focus_cb);
            let wake = Arc::clone(&wake_cb);
            Box::pin(async move {
                match req {
                    ExpandedIpcRequest::OpenQuickEntry { .. } => ExpandedIpcResponse::ok(),
                    ExpandedIpcRequest::QuickCommit {
                        raw_text,
                        title,
                        notes,
                        source_url,
                        stay_in_inbox,
                    } => {
                        match execute_quick_commit(
                            &storage,
                            QuickCommitRequest {
                                raw_text,
                                title,
                                notes,
                                source_url,
                                stay_in_inbox,
                            },
                            None,
                            |_| {
                                wake.fetch_add(1, Ordering::SeqCst);
                            },
                        )
                        .await
                        {
                            Ok(out) => ExpandedIpcResponse::committed(out.task_id, out.title),
                            Err(err) => ExpandedIpcResponse::err(err),
                        }
                    }
                    ExpandedIpcRequest::FocusMain => {
                        focus.fetch_add(1, Ordering::SeqCst);
                        ExpandedIpcResponse::ok()
                    }
                }
            })
        }),
    )
    .expect("spawn expanded IPC server");

    // 1. Warmup + <10ms roundtrip benchmark for `open_quick_entry` & `focus_main`.
    send_open_quick_entry(&socket_path, None).unwrap();
    let start_open = Instant::now();
    send_open_quick_entry(&socket_path, None).unwrap();
    let open_elapsed = start_open.elapsed();
    assert!(
        open_elapsed < Duration::from_millis(10),
        "open_quick_entry IPC roundtrip exceeded 10ms: {open_elapsed:?}"
    );

    let start_focus = Instant::now();
    send_focus_main(&socket_path).unwrap();
    let focus_elapsed = start_focus.elapsed();
    assert!(
        focus_elapsed < Duration::from_millis(10),
        "focus_main IPC roundtrip exceeded 10ms: {focus_elapsed:?}"
    );
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);

    // 2. Warmup + <10ms offline SQLite `quick_commit` over Unix socket.
    let _ = send_quick_commit(
        &socket_path,
        QuickCommitPayload {
            raw_text: Some("Warmup task".to_string()),
            ..QuickCommitPayload::default()
        },
    )
    .unwrap();

    let start_qc = Instant::now();
    let (qc_id, qc_title) = send_quick_commit(
        &socket_path,
        QuickCommitPayload {
            raw_text: Some("Buy coffee beans #pantry ~10m".to_string()),
            ..QuickCommitPayload::default()
        },
    )
    .unwrap();
    let qc_elapsed = start_qc.elapsed();
    assert_eq!(qc_title, "Buy coffee beans");
    assert!(!qc_id.is_empty());
    assert!(
        qc_elapsed < Duration::from_millis(10),
        "offline quick_commit IPC roundtrip exceeded 10ms: {qc_elapsed:?}"
    );

    // 3. Real `opending` CLI binary: `--quick`, `focus`, `capture --focus`, and unsafe URL rejection.
    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let quick_out = Command::new(cli_bin)
        .args([
            "capture",
            "--quick",
            "Buy milk tomorrow #home",
            "--url",
            "https://groceries.example.com/milk",
            "--notes",
            "Whole organic",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .expect("run opending capture --quick");
    assert!(
        quick_out.status.success(),
        "capture --quick failed: {}",
        String::from_utf8_lossy(&quick_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&quick_out.stdout);
    assert!(
        stdout.contains("Captured: Buy milk"),
        "expected clean captured title on stdout, got: {stdout}"
    );

    let focus_out = Command::new(cli_bin)
        .args(["focus", "--socket", socket_path.to_str().unwrap()])
        .output()
        .expect("run opending focus");
    assert!(focus_out.status.success());

    let capture_focus_out = Command::new(cli_bin)
        .args([
            "capture",
            "--focus",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .expect("run opending capture --focus");
    assert!(capture_focus_out.status.success());
    assert_eq!(focus_hits.load(Ordering::SeqCst), 3);
    assert!(sync_wake_hits.load(Ordering::SeqCst) >= 3);

    // Unsafe URL scheme is rejected cleanly.
    let bad_url = Command::new(cli_bin)
        .args([
            "capture",
            "--url",
            "javascript:alert(1)",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .expect("run opending capture with unsafe URL");
    assert!(!bad_url.status.success());
    assert!(
        String::from_utf8_lossy(&bad_url.stderr).contains("unsupported URL scheme"),
        "expected scheme rejection on stderr"
    );

    // Verify tasks and tags were durably committed to SQLite WAL offline.
    let tx = storage.begin().await.unwrap();
    let tasks = tx.list_tasks().await.unwrap();
    assert_eq!(tasks.len(), 3);
    let milk = tasks.iter().find(|t| t.title == "Buy milk").unwrap();
    assert_eq!(
        milk.source_url.as_deref(),
        Some("https://groceries.example.com/milk")
    );
    assert_eq!(milk.notes, "Whole organic");
    let tags = tx.list_tags().await.unwrap();
    assert!(tags.iter().any(|t| t.name == "home"));
    assert!(tags.iter().any(|t| t.name == "pantry"));
    drop(tx);

    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&db_dir);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_autostart_spawns_desktop_background_and_waits_for_socket() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("od-auto-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let socket_path = tmp_dir.join("autostart.sock");
    let marker_path = tmp_dir.join("launched.txt");
    let fake_bin = tmp_dir.join("fake-opending-desktop.sh");

    let script = format!(
        "#!/bin/sh\nprintf '%s' \"$*\" > \"{}\"\n",
        marker_path.display()
    );
    std::fs::write(&fake_bin, script).unwrap();
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Background watcher: once `--autostart` spawns `fake_bin --background`, start the IPC server.
    let received_open = Arc::new(AtomicUsize::new(0));
    let received_cb = Arc::clone(&received_open);
    let marker_watch = marker_path.clone();
    let sock_watch = socket_path.clone();

    let server_task = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !marker_watch.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(marker_watch.exists(), "autostart did not launch helper bin");
        spawn_expanded_ipc_server(
            sock_watch,
            Arc::new(move |req| {
                let received = Arc::clone(&received_cb);
                Box::pin(async move {
                    if matches!(req, ExpandedIpcRequest::OpenQuickEntry { .. }) {
                        received.fetch_add(1, Ordering::SeqCst);
                    }
                    ExpandedIpcResponse::ok()
                })
            }),
        )
        .expect("spawn autostarted IPC server")
    });

    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let sock_arg = socket_path.clone();
    let bin_arg = fake_bin.clone();
    let cli_output = tokio::task::spawn_blocking(move || {
        Command::new(cli_bin)
            .args([
                "capture",
                "--autostart",
                "--desktop-bin",
                bin_arg.to_str().unwrap(),
                "--socket",
                sock_arg.to_str().unwrap(),
            ])
            .output()
            .expect("run opending capture --autostart")
    })
    .await
    .unwrap();

    assert!(
        cli_output.status.success(),
        "capture --autostart failed: stderr={}",
        String::from_utf8_lossy(&cli_output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&marker_path).unwrap(),
        "--background"
    );
    assert_eq!(received_open.load(Ordering::SeqCst), 1);

    let server = server_task.await.unwrap();
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_quick_capture_falls_back_to_http_when_daemon_closed() {
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{Value, json};

    let user_id = UserId::new();
    let pushed_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let pushed_state = Arc::clone(&pushed_bodies);

    let app = Router::new()
        .route(
            "/api/v1/auth/me",
            get(move |headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer pat_test_secret" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error":"unauthorized"})),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": user_id,
                        "actor_type": "human"
                    })),
                )
            }),
        )
        .route(
            "/api/v1/sync/push",
            post(
                |State(log): State<Arc<Mutex<Vec<Value>>>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != "Bearer pat_test_secret" {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error":"unauthorized"})),
                        );
                    }
                    log.lock().unwrap().push(body);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "protocol_version": 1,
                            "accepted_op_ids": [],
                            "duplicate_op_ids": [],
                            "rejected": [],
                            "latest_seq": 1
                        })),
                    )
                },
            ),
        )
        .with_state(pushed_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let missing_sock = std::env::temp_dir().join(format!("od-closed-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&missing_sock);

    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let server_url = format!("http://{addr}");
    let out = tokio::task::spawn_blocking(move || {
        Command::new(cli_bin)
            .args([
                "capture",
                "--quick",
                "Buy sourdough #bakery ~10m",
                "--socket",
                missing_sock.to_str().unwrap(),
                "--server-url",
                &server_url,
                "--token",
                "pat_test_secret",
            ])
            .output()
            .expect("run opending capture --quick HTTP fallback")
    })
    .await
    .unwrap();

    assert!(
        out.status.success(),
        "HTTP fallback failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Captured (remote): Buy sourdough"),
        "expected remote capture confirmation, got: {stdout}"
    );

    let requests = pushed_bodies.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let ops = requests[0]["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 2, "expected UpsertTag + CreateTask");
    assert_eq!(ops[0]["action"]["type"], "upsert_tag");
    assert_eq!(ops[0]["action"]["name"], "bakery");
    assert_eq!(ops[1]["action"]["type"], "create_task");
    assert_eq!(ops[1]["action"]["title"], "Buy sourdough");
    assert_eq!(ops[1]["action"]["effort_minutes"], 10);

    server_handle.abort();
}

#[test]
fn cli_capture_help_documents_flags() {
    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let output = Command::new(cli_bin)
        .args(["capture", "--help"])
        .output()
        .expect("run opending capture --help");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--quick"));
    assert!(stdout.contains("--title"));
    assert!(stdout.contains("--notes"));
    assert!(stdout.contains("--url"));
    assert!(stdout.contains("--autostart"));
    assert!(stdout.contains("--focus"));
    assert!(stdout.contains("--stay-in-inbox"));
    assert!(stdout.contains("--socket"));
}
