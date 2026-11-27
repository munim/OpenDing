//! Local newline-delimited JSON IPC server for `opending capture` CLI integration.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Environment variable overriding the default local IPC socket/pipe path.
pub const IPC_SOCKET_ENV: &str = "OPENDING_IPC_SOCKET";

/// Maximum accepted single-line IPC message size (64 KiB).
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

/// Maximum duration to wait for a client to send a complete request line.
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum duration to wait for writing and flushing a response line.
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Optional Quick Entry prefill fields sent by the `opending capture` CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickEntryPrefill {
    /// Initial task title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Initial Markdown notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional source URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Newline-delimited JSON request envelope accepted by the local desktop IPC server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    /// Summons the pre-warmed Quick Entry overlay with optional prefill data.
    OpenQuickEntry {
        /// Optional prefill payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefill: Option<QuickEntryPrefill>,
    },
}

/// Newline-delimited JSON response returned by the local desktop IPC server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    /// Whether the request was handled successfully.
    pub ok: bool,
    /// Optional human-readable error message when `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    /// Constructs a successful `{"ok":true}` IPC response.
    #[must_use]
    pub const fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    /// Constructs a failure `{"ok":false,"error":"..."}` IPC response.
    #[must_use]
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
        }
    }
}

/// Errors emitted while binding or operating the local IPC server.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying OS I/O error.
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Failed to enforce owner-only (`0600`) socket permissions on Unix.
    #[error("IPC socket permission violation at {path}: expected 0600, found {mode:04o}")]
    InvalidSocketPermissions {
        /// Socket path.
        path: PathBuf,
        /// Observed permission bits.
        mode: u32,
    },
}

/// Callback invoked for each validated [`IpcRequest`].
pub type IpcHandler = Arc<dyn Fn(IpcRequest) -> Result<(), String> + Send + Sync>;

/// Resolves the default local IPC endpoint path for the current platform and environment.
///
/// Honors `OPENDING_IPC_SOCKET` when set and non-empty.
#[must_use]
pub fn default_ipc_socket_path() -> PathBuf {
    resolve_ipc_socket_path(
        std::env::var_os(IPC_SOCKET_ENV),
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::var_os("TMPDIR"),
        std::env::var_os("USERNAME"),
    )
}

/// Pure resolver for the local IPC socket/pipe path (testable without mutating process env).
#[must_use]
pub fn resolve_ipc_socket_path(
    override_env: Option<OsString>,
    xdg_runtime_dir: Option<OsString>,
    tmpdir: Option<OsString>,
    username: Option<OsString>,
) -> PathBuf {
    if let Some(custom) = override_env
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    #[cfg(unix)]
    {
        let _ = username;
        if let Some(runtime_dir) = xdg_runtime_dir
            && !runtime_dir.is_empty()
        {
            return PathBuf::from(runtime_dir).join("opending-ipc.sock");
        }
        let uid = current_uid();
        let base = match tmpdir {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => PathBuf::from("/tmp"),
        };
        base.join(format!("opending-{uid}.sock"))
    }

    #[cfg(windows)]
    {
        let _ = (xdg_runtime_dir, tmpdir);
        let raw_user = username
            .and_then(|u| u.into_string().ok())
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        let sanitized: String = raw_user
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        PathBuf::from(format!(r"\\.\pipe\opending-ipc-{sanitized}"))
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `libc::geteuid()` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Running local IPC server handle. Stops accepting and cleans up Unix socket files on shutdown/drop.
pub struct IpcServerHandle {
    socket_path: PathBuf,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl fmt::Debug for IpcServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcServerHandle")
            .field("socket_path", &self.socket_path)
            .finish_non_exhaustive()
    }
}

impl IpcServerHandle {
    /// Returns the bound local IPC socket/pipe path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Gracefully stops the IPC server and removes the Unix socket file.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        cleanup_socket_file(&self.socket_path);
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        cleanup_socket_file(&self.socket_path);
    }
}

fn cleanup_socket_file(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            use std::os::unix::fs::FileTypeExt;
            if meta.file_type().is_socket() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Spawns the local IPC server on `socket_path` (Unix domain socket with `0600` permissions on Unix,
/// Named Pipe on Windows).
pub fn spawn_ipc_server(
    socket_path: PathBuf,
    handler: IpcHandler,
) -> Result<IpcServerHandle, IpcError> {
    #[cfg(unix)]
    {
        spawn_unix_ipc_server(socket_path, handler)
    }

    #[cfg(windows)]
    {
        spawn_windows_ipc_server(socket_path, handler)
    }
}

#[cfg(unix)]
struct StagingDirGuard {
    dir: PathBuf,
    sock: PathBuf,
}

#[cfg(unix)]
impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[cfg(unix)]
fn ensure_replaceable_socket_path(socket_path: &Path) -> Result<(), IpcError> {
    use std::os::unix::fs::FileTypeExt;

    if let Ok(meta) = std::fs::symlink_metadata(socket_path)
        && !meta.file_type().is_socket()
    {
        return Err(IpcError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "refusing to replace non-socket path at {}",
                socket_path.display()
            ),
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn spawn_unix_ipc_server(
    socket_path: PathBuf,
    handler: IpcHandler,
) -> Result<IpcServerHandle, IpcError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use tokio::net::UnixListener;

    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    ensure_replaceable_socket_path(&socket_path)?;

    // Bind and chmod 0600 inside an owner-only (0700) staging directory on the same
    // filesystem, then atomically rename to `socket_path` to eliminate TOCTOU races.
    let short_id = &uuid::Uuid::now_v7().simple().to_string()[..10];
    let staging_dir = parent.join(format!("od-{short_id}"));
    let staging_sock = staging_dir.join("s");

    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging_dir)?;
    let _staging_guard = StagingDirGuard {
        dir: staging_dir.clone(),
        sock: staging_sock.clone(),
    };

    let dir_mode = std::fs::symlink_metadata(&staging_dir)?
        .permissions()
        .mode()
        & 0o777;
    if dir_mode & 0o077 != 0 {
        return Err(IpcError::InvalidSocketPermissions {
            path: staging_dir,
            mode: dir_mode,
        });
    }

    let listener = UnixListener::bind(&staging_sock)?;

    std::fs::set_permissions(&staging_sock, std::fs::Permissions::from_mode(0o600))?;
    let actual_mode = std::fs::symlink_metadata(&staging_sock)?
        .permissions()
        .mode()
        & 0o777;
    if actual_mode != 0o600 {
        return Err(IpcError::InvalidSocketPermissions {
            path: staging_sock,
            mode: actual_mode,
        });
    }

    ensure_replaceable_socket_path(&socket_path)?;
    std::fs::rename(&staging_sock, &socket_path)?;
    drop(_staging_guard);

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _addr)) => {
                            let handler = Arc::clone(&handler);
                            tokio::spawn(async move {
                                let _ = handle_stream(stream, handler).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    });

    Ok(IpcServerHandle {
        socket_path,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

#[cfg(windows)]
fn spawn_windows_ipc_server(
    socket_path: PathBuf,
    handler: IpcHandler,
) -> Result<IpcServerHandle, IpcError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let pipe_name = socket_path.to_string_lossy().into_owned();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&pipe_name)?;

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                connected = server.connect() => {
                    if connected.is_err() {
                        break;
                    }
                    let connected_pipe = server;
                    match ServerOptions::new().create(&pipe_name) {
                        Ok(next) => server = next,
                        Err(_) => {
                            let _ = handle_stream(connected_pipe, Arc::clone(&handler)).await;
                            break;
                        }
                    }
                    let handler = Arc::clone(&handler);
                    tokio::spawn(async move {
                        let _ = handle_stream(connected_pipe, handler).await;
                    });
                }
            }
        }
    });

    Ok(IpcServerHandle {
        socket_path,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

async fn handle_stream<S>(stream: S, handler: IpcHandler) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    handle_stream_with_timeouts(stream, handler, IPC_READ_TIMEOUT, IPC_WRITE_TIMEOUT).await
}

async fn handle_stream_with_timeouts<S>(
    stream: S,
    handler: IpcHandler,
    read_timeout: Duration,
    write_timeout: Duration,
) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut limited = tokio::io::AsyncReadExt::take(reader, (MAX_IPC_LINE_BYTES + 1) as u64);
    let mut buf_reader = BufReader::new(&mut limited);
    let mut line = String::new();
    let bytes = tokio::time::timeout(read_timeout, buf_reader.read_line(&mut line))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC read timed out"))??;

    let response = if bytes == 0 {
        IpcResponse::err("empty IPC request")
    } else if bytes > MAX_IPC_LINE_BYTES {
        IpcResponse::err("IPC request exceeds maximum size limit")
    } else {
        match serde_json::from_str::<IpcRequest>(line.trim()) {
            Ok(req) => match handler(req) {
                Ok(()) => IpcResponse::ok(),
                Err(err) => IpcResponse::err(err),
            },
            Err(err) => IpcResponse::err(format!("invalid IPC JSON request: {err}")),
        }
    };

    let mut encoded = serde_json::to_string(&response)
        .unwrap_or_else(|_| r#"{"ok":false,"error":"failed to serialize response"}"#.to_string());
    encoded.push('\n');
    tokio::time::timeout(write_timeout, async {
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC write timed out"))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_protocol_serde_roundtrip() {
        let req = IpcRequest::OpenQuickEntry {
            prefill: Some(QuickEntryPrefill {
                title: Some("Ship M0-6".to_string()),
                notes: Some("Verify 0600 permissions".to_string()),
                url: Some("https://github.com/munim/OpenDing/issues/6".to_string()),
            }),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""cmd":"open_quick_entry""#));
        let decoded: IpcRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, req);

        // Prefill is optional.
        let bare: IpcRequest = serde_json::from_str(r#"{"cmd":"open_quick_entry"}"#).unwrap();
        assert_eq!(bare, IpcRequest::OpenQuickEntry { prefill: None });

        let ok = serde_json::to_string(&IpcResponse::ok()).unwrap();
        assert_eq!(ok, r#"{"ok":true}"#);
        let err = serde_json::to_string(&IpcResponse::err("boom")).unwrap();
        assert_eq!(err, r#"{"ok":false,"error":"boom"}"#);
    }

    #[test]
    fn resolve_socket_path_honors_override_and_platform_defaults() {
        let override_path = resolve_ipc_socket_path(
            Some(OsString::from("/custom/opending.sock")),
            Some(OsString::from("/run/user/1000")),
            Some(OsString::from("/var/tmp")),
            Some(OsString::from("alice")),
        );
        assert_eq!(override_path, PathBuf::from("/custom/opending.sock"));

        #[cfg(unix)]
        {
            let xdg = resolve_ipc_socket_path(
                None,
                Some(OsString::from("/run/user/1000")),
                Some(OsString::from("/var/tmp")),
                None,
            );
            assert_eq!(xdg, PathBuf::from("/run/user/1000/opending-ipc.sock"));

            let tmp = resolve_ipc_socket_path(None, None, Some(OsString::from("/var/tmp")), None);
            let uid = current_uid();
            assert_eq!(tmp, PathBuf::from(format!("/var/tmp/opending-{uid}.sock")));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_ipc_server_enforces_0600_and_handles_requests() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Mutex;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixStream;

        let short_id = &uuid::Uuid::now_v7().simple().to_string()[..12];
        let socket_path = std::env::temp_dir().join(format!("od-u-{short_id}.sock"));
        let received = Arc::new(Mutex::new(Vec::<IpcRequest>::new()));
        let received_cb = Arc::clone(&received);

        let handle = spawn_ipc_server(
            socket_path.clone(),
            Arc::new(move |req| {
                received_cb.lock().unwrap().push(req);
                Ok(())
            }),
        )
        .expect("spawn unix IPC server");

        let mode = std::fs::symlink_metadata(&socket_path)
            .expect("socket metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "IPC socket must be owner-only 0600");

        let stream = UnixStream::connect(&socket_path).await.unwrap();
        let (reader, mut writer) = stream.into_split();
        let payload = serde_json::to_string(&IpcRequest::OpenQuickEntry {
            prefill: Some(QuickEntryPrefill {
                title: Some("Draft spec".to_string()),
                notes: None,
                url: None,
            }),
        })
        .unwrap();
        writer
            .write_all(format!("{payload}\n").as_bytes())
            .await
            .unwrap();
        writer.flush().await.unwrap();

        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        buf_reader.read_line(&mut line).await.unwrap();
        let resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(resp, IpcResponse::ok());

        assert_eq!(received.lock().unwrap().len(), 1);

        handle.shutdown().await;
        assert!(!socket_path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_ipc_server_refuses_non_socket_and_replaces_stale_socket() {
        use std::os::unix::fs::PermissionsExt;

        let short_id = &uuid::Uuid::now_v7().simple().to_string()[..10];
        let base_dir = std::env::temp_dir().join(format!("od-r-{short_id}"));
        std::fs::create_dir_all(&base_dir).unwrap();

        // Must refuse to overwrite a regular file.
        let file_path = base_dir.join("not-a-sock");
        std::fs::write(&file_path, b"keep").unwrap();
        let err = spawn_ipc_server(file_path.clone(), Arc::new(|_| Ok(()))).unwrap_err();
        assert!(matches!(
            err,
            IpcError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists
        ));
        assert_eq!(std::fs::read(&file_path).unwrap(), b"keep");

        // Must atomically replace a stale socket and preserve 0600 permissions without leaving staging dirs.
        let sock_path = base_dir.join("s.sock");
        let stale_listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        drop(stale_listener);
        assert!(sock_path.exists());

        let handle = spawn_ipc_server(sock_path.clone(), Arc::new(|_| Ok(())))
            .expect("replace stale unix socket");
        let mode = std::fs::symlink_metadata(&sock_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // No leftover staging directory inside `base_dir`.
        let entries: Vec<_> = std::fs::read_dir(&base_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 2);

        handle.shutdown().await;
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn stalled_ipc_client_times_out_and_disconnects() {
        use tokio::io::AsyncReadExt;

        let (mut client_end, server_end) = tokio::io::duplex(64);
        let start = std::time::Instant::now();
        let err = handle_stream_with_timeouts(
            server_end,
            Arc::new(|_| Ok(())),
            Duration::from_millis(50),
            Duration::from_millis(50),
        )
        .await
        .expect_err("stalled client must time out");

        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "read timeout should fire promptly"
        );

        // Server side was dropped after timeout, so client observes EOF.
        let mut buf = [0u8; 16];
        let n = client_end.read(&mut buf).await.unwrap();
        assert_eq!(n, 0);
    }
}
