//! End-to-end local IPC integration tests between `opending-desktop` and `opending` CLI.

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opending_cli::{CapturePrefill, send_open_quick_entry};
use opending_desktop::ipc::{IpcRequest, QuickEntryPrefill, spawn_ipc_server};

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

#[test]
fn cli_capture_help_documents_flags() {
    let cli_bin = env!("CARGO_BIN_EXE_opending");
    let output = Command::new(cli_bin)
        .args(["capture", "--help"])
        .output()
        .expect("run opending capture --help");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--title"));
    assert!(stdout.contains("--notes"));
    assert!(stdout.contains("--url"));
    assert!(stdout.contains("--socket"));
}
