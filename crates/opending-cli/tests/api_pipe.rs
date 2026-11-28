//! End-to-end integration tests for `opending login`, `opending inbox` (stdin pipes & `--single`),
//! `opending ls <view>`, and `opending done <task_id>` against a live local `opending-server`.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use opending_cli::{CLI_CONFIG_ENV, InboxCaptureResult};
use opending_core::query::ViewResult;
use opending_core::{LifecycleState, Task, UserId};
use opending_server::app::{AppState, build_app};
use opending_server::auth::AuthConfig;
use opending_server::auth::crypto::{generate_pat, now_timestamp};
use opending_server::config::ServerConfig;
use opending_server::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use opending_server::realtime::RealtimeHub;
use tokio::net::TcpListener;
use uuid::Uuid;

struct LiveServer {
    base_url: String,
    pat: String,
    repo: Arc<dyn Repository>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl LiveServer {
    async fn start() -> Self {
        let sqlite = SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("sqlite memory");
        let repo: Arc<dyn Repository> = Arc::new(sqlite);
        let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
        let auth_config = AuthConfig::from_server_config(&config);
        let state = AppState::new(
            config,
            Arc::clone(&repo),
            auth_config,
            RealtimeHub::default(),
        )
        .expect("app state");
        let app = build_app(state);

        let now = now_timestamp();
        let uid = UserId::new();
        repo.create_user(&User {
            id: uid,
            email: "cli@example.com".to_string(),
            username: "cliuser".to_string(),
            display_name: "CLI User".to_string(),
            password_hash: Some("hash".to_string()),
            role: UserRole::Member,
            disabled_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("create user");

        let generated = generate_pat();
        repo.create_pat(&PersonalAccessToken {
            id: Uuid::now_v7(),
            user_id: uid,
            name: "cli-test".to_string(),
            token_prefix: generated.prefix,
            token_hash: generated.hash,
            scopes: vec![
                "read".to_string(),
                "write_tasks".to_string(),
                "capture_inbox".to_string(),
            ],
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
            created_at: now,
        })
        .await
        .expect("create pat");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
        });

        Self {
            base_url: format!("http://{addr}"),
            pat: generated.plaintext,
            repo,
            shutdown_tx: Some(shutdown_tx),
        }
    }
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

fn temp_config_path(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opending-cli-{label}-{}", Uuid::now_v7()));
    dir.join("cli.json")
}

fn run_opending(
    args: &[&str],
    config_path: &PathBuf,
    stdin_data: Option<&str>,
) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_opending");
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env(CLI_CONFIG_ENV, config_path)
        .env_remove("OPENDING_SERVER_URL")
        .env_remove("OPENDING_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd.spawn().expect("spawn opending binary");
    if let Some(data) = stdin_data {
        let mut stdin = child.stdin.take().expect("child stdin");
        stdin.write_all(data.as_bytes()).expect("write stdin");
    }
    child.wait_with_output().expect("wait opending")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_login_inbox_pipe_ls_and_done() {
    let server = LiveServer::start().await;
    let config_path = temp_config_path("e2e");

    // 1. Invalid token fails login and does NOT create config file
    let bad_login = run_opending(
        &[
            "login",
            "--server",
            &server.base_url,
            "--token",
            "od_pat_invalid_token_1234567890",
        ],
        &config_path,
        None,
    );
    assert!(!bad_login.status.success(), "bad token login must fail");
    assert!(!config_path.exists());

    // 2. Valid `opending login` validates via /api/v1/auth/me and writes 0600 cli.json
    let login_out = run_opending(
        &[
            "login",
            "--server",
            &server.base_url,
            "--token",
            &server.pat,
        ],
        &config_path,
        None,
    );
    assert!(
        login_out.status.success(),
        "login failed: {}",
        String::from_utf8_lossy(&login_out.stderr)
    );
    assert!(config_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&config_path)
            .expect("config metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "cli.json must have 0600 Unix permissions");
    }

    // 3. `echo "Test pipe #cli" | opending inbox` using saved credentials
    let pipe_out = run_opending(&["inbox"], &config_path, Some("Test pipe #cli\n"));
    assert!(
        pipe_out.status.success(),
        "inbox pipe failed: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );
    let pipe_stdout = String::from_utf8_lossy(&pipe_out.stdout);
    assert!(
        pipe_stdout.contains("Captured: Test pipe"),
        "unexpected stdout: {pipe_stdout}"
    );

    // 4. `opending ls inbox --json` lists the captured task
    let ls_json_out = run_opending(&["ls", "inbox", "--json"], &config_path, None);
    assert!(
        ls_json_out.status.success(),
        "ls inbox --json failed: {}",
        String::from_utf8_lossy(&ls_json_out.stderr)
    );
    let view: ViewResult =
        serde_json::from_slice(&ls_json_out.stdout).expect("valid ViewResult JSON");
    let task_id = match view {
        ViewResult::Inbox(inbox) => {
            assert_eq!(inbox.tasks.len(), 1);
            assert_eq!(inbox.tasks[0].title, "Test pipe");
            inbox.tasks[0].task_id
        }
        other => panic!("expected Inbox view, got {other:?}"),
    };

    // Human-readable `opending ls inbox` renders table with ID and title
    let ls_table_out = run_opending(&["ls", "inbox"], &config_path, None);
    assert!(ls_table_out.status.success());
    let ls_table = String::from_utf8_lossy(&ls_table_out.stdout);
    assert!(ls_table.contains(&task_id.to_string()));
    assert!(ls_table.contains("Test pipe"));

    // 5. `opending done <id>` completes the task on the server
    let task_id_str = task_id.to_string();
    let done_out = run_opending(&["done", &task_id_str, "--json"], &config_path, None);
    assert!(
        done_out.status.success(),
        "done failed: {}",
        String::from_utf8_lossy(&done_out.stderr)
    );
    let completed: Task = serde_json::from_slice(&done_out.stdout).expect("valid Task JSON");
    assert_eq!(completed.id, task_id);
    assert!(matches!(
        completed.lifecycle,
        LifecycleState::Completed { .. }
    ));

    // Verify persisted state in server repository
    let db_task = server.repo.get_task(task_id).await.unwrap().unwrap();
    assert!(matches!(
        db_task.lifecycle,
        LifecycleState::Completed { .. }
    ));
    assert_eq!(
        db_task.tag_ids.len(),
        1,
        "#cli tag should have been parsed & attached"
    );

    // 6. Multi-line stdin pipe creates 2 tasks; `--single` creates 1 task with notes
    let multi_out = run_opending(
        &["inbox", "--json"],
        &config_path,
        Some("Line task one\n\nLine task two\n"),
    );
    assert!(multi_out.status.success());
    let multi_items: Vec<InboxCaptureResult> =
        serde_json::from_slice(&multi_out.stdout).expect("valid Vec<InboxCaptureResult>");
    assert_eq!(multi_items.len(), 2);
    assert_eq!(multi_items[0].task.title, "Line task one");
    assert_eq!(multi_items[1].task.title, "Line task two");

    let single_out = run_opending(
        &["inbox", "--single", "--json"],
        &config_path,
        Some("Single title\nFirst note line\nSecond note line\n"),
    );
    assert!(single_out.status.success());
    let single_items: Vec<InboxCaptureResult> =
        serde_json::from_slice(&single_out.stdout).expect("valid Vec<InboxCaptureResult>");
    assert_eq!(single_items.len(), 1);
    assert_eq!(single_items[0].task.title, "Single title");
    assert_eq!(
        single_items[0].task.notes,
        "First note line\nSecond note line"
    );

    // Cleanup temp directory
    if let Some(parent) = config_path.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }
}
