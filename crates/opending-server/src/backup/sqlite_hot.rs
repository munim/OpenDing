//! Online SQLite hot backup (`VACUUM INTO`), read-only `PRAGMA integrity_check` verification,
//! and atomic restore with stale `-wal`/`-shm` sidecar cleanup and `0o600` file permissions.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{Connection, SqlitePool};
use uuid::Uuid;

use crate::backup::crypto::{BackupCipher, decode_backup, sha256_hex};
use crate::backup::{BackupError, BackupResult};

/// Busy timeout used when opening the live SQLite database for `VACUUM INTO`.
const HOT_BACKUP_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// SQLite header magic bytes verified before opening restored/verified artifacts.
const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Summary returned after verifying or restoring a backup artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBackupInfo {
    /// Size of the stored (compressed / optionally encrypted) artifact in bytes.
    pub artifact_size_bytes: u64,
    /// Size of the decompressed SQLite database file in bytes.
    pub uncompressed_size_bytes: u64,
    /// Lowercase hex SHA-256 checksum of the stored artifact bytes.
    pub sha256: String,
    /// Whether the artifact was wrapped in the `ODBK\x01` AES-256-GCM envelope.
    pub encrypted: bool,
}

/// RAII guard that removes a temporary SQLite file and any `-wal`/`-shm` sidecars on drop
/// unless explicitly disarmed (e.g. after atomic rename).
#[derive(Debug)]
pub(crate) struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
            remove_wal_sidecars(&self.path);
        }
    }
}

/// RAII guard for a private (`0o700` on Unix) temporary directory removed recursively on drop.
#[derive(Debug)]
pub(crate) struct PrivateTempDirGuard {
    path: PathBuf,
}

impl PrivateTempDirGuard {
    pub(crate) fn create_in(parent: &Path, prefix: &str) -> BackupResult<Self> {
        fs::create_dir_all(parent).map_err(|source| BackupError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        let dir_path = parent.join(format!(".{prefix}-{}", Uuid::new_v4()));
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&dir_path)
            .map_err(|source| BackupError::Io {
                path: dir_path.clone(),
                source,
            })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir_path, fs::Permissions::from_mode(0o700)).map_err(
                |source| BackupError::Io {
                    path: dir_path.clone(),
                    source,
                },
            )?;
        }
        Ok(Self { path: dir_path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateTempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Atomically creates a new file with `0o600` permissions from creation time on Unix (`O_CREAT|O_EXCL`).
pub(crate) fn create_file_mode_0600(path: &Path) -> BackupResult<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path).map_err(|source| BackupError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    // Enforce exact 0o600 even under restrictive/unusual umask setups.
    set_mode_0600(path)?;
    Ok(file)
}

/// Sets restrictive `0o600` (owner read/write only) permissions on Unix platforms.
pub(crate) fn set_mode_0600(path: &Path) -> BackupResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|source| {
            BackupError::Io {
                path: path.to_path_buf(),
                source,
            }
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Removes stale SQLite WAL sidecar files (`<db>-wal`, `<db>-shm`, `<db>-journal`) if present.
pub(crate) fn remove_wal_sidecars(db_path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut os = OsString::from(db_path.as_os_str());
        os.push(suffix);
        let sidecar = PathBuf::from(os);
        let _ = fs::remove_file(sidecar);
    }
}

/// Formats and escapes a filesystem path for safe embedding in `VACUUM INTO '<path>'`.
fn escape_sqlite_string_literal(path: &Path) -> BackupResult<String> {
    let raw = path.to_str().ok_or_else(|| {
        BackupError::InvalidPath(format!(
            "temporary snapshot path '{}' is not valid UTF-8",
            path.display()
        ))
    })?;
    if raw.contains('\0') {
        return Err(BackupError::InvalidPath(
            "temporary snapshot path must not contain NUL bytes".to_string(),
        ));
    }
    Ok(raw.replace('\'', "''"))
}

/// Runs `PRAGMA integrity_check;` on `snapshot_path` opened **read-only**.
///
/// Fails with [`BackupError::IntegrityCheckFailed`] unless SQLite returns a single `"ok"` row.
pub async fn check_sqlite_integrity(snapshot_path: &Path) -> BackupResult<()> {
    let opts = SqliteConnectOptions::new()
        .filename(snapshot_path)
        .read_only(true)
        .create_if_missing(false)
        .busy_timeout(Duration::from_secs(10));

    let mut conn = SqliteConnection::connect_with(&opts).await?;
    let rows: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check;")
        .fetch_all(&mut conn)
        .await?;
    let close_res = conn.close().await;
    if let Err(err) = close_res {
        tracing::debug!(error = %err, "non-fatal error closing read-only integrity check connection");
    }

    if rows.len() == 1 && rows[0].0.eq_ignore_ascii_case("ok") {
        Ok(())
    } else {
        let details = if rows.is_empty() {
            "empty integrity_check result".to_string()
        } else {
            rows.into_iter()
                .map(|(line,)| line)
                .collect::<Vec<_>>()
                .join("; ")
        };
        Err(BackupError::IntegrityCheckFailed(details))
    }
}

/// Creates a transactionally consistent online hot backup snapshot of `source_db_path` using
/// SQLite `VACUUM INTO`, immediately verifies it read-only with `PRAGMA integrity_check;`,
/// and returns the verified raw SQLite bytes.
///
/// The temporary snapshot file is always cleaned up on both success and failure.
pub async fn create_hot_snapshot(source_db_path: &Path, temp_dir: &Path) -> BackupResult<Vec<u8>> {
    if !source_db_path.exists() {
        return Err(BackupError::Io {
            path: source_db_path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "source SQLite database file does not exist",
            ),
        });
    }

    let opts = SqliteConnectOptions::new()
        .filename(source_db_path)
        .read_only(false)
        .create_if_missing(false)
        .busy_timeout(HOT_BACKUP_BUSY_TIMEOUT);

    let mut conn = SqliteConnection::connect_with(&opts).await?;
    let result = vacuum_into_and_verify(&mut conn, temp_dir).await;
    let _ = conn.close().await;
    result
}

/// Creates a transactionally consistent online hot backup snapshot from an existing [`SqlitePool`]
/// using `VACUUM INTO`, immediately verifies it read-only with `PRAGMA integrity_check;`,
/// and returns the verified raw SQLite bytes.
pub async fn create_hot_snapshot_from_pool(
    pool: &SqlitePool,
    temp_dir: &Path,
) -> BackupResult<Vec<u8>> {
    let mut conn = pool.acquire().await?;
    vacuum_into_and_verify(&mut conn, temp_dir).await
}

async fn vacuum_into_and_verify(
    conn: &mut SqliteConnection,
    temp_dir: &Path,
) -> BackupResult<Vec<u8>> {
    let private_dir = PrivateTempDirGuard::create_in(temp_dir, "opending-hot-backup")?;
    let tmp_path = private_dir
        .path()
        .join(format!("snapshot-{}.sqlite", Uuid::new_v4()));
    let guard = TempFileGuard::new(tmp_path);

    let escaped = escape_sqlite_string_literal(guard.path())?;
    let sql = format!("VACUUM INTO '{escaped}'");
    sqlx::query(&sql).execute(conn).await?;

    set_mode_0600(guard.path())?;
    check_sqlite_integrity(guard.path()).await?;

    let bytes = fs::read(guard.path()).map_err(|source| BackupError::Io {
        path: guard.path().to_path_buf(),
        source,
    })?;

    // `guard` and `private_dir` drop here, removing the snapshot and its 0o700 directory.
    Ok(bytes)
}

/// Verifies in-memory backup artifact bytes: decrypts (if `ODBK\x01`), decompresses gzip,
/// writes to a temporary file, and runs read-only `PRAGMA integrity_check;`.
pub async fn verify_backup_bytes(
    artifact_bytes: &[u8],
    cipher: Option<&BackupCipher>,
    temp_dir: &Path,
) -> BackupResult<VerifiedBackupInfo> {
    let sha256 = sha256_hex(artifact_bytes);
    let (raw_sqlite, encrypted) = decode_backup(artifact_bytes, cipher)?;
    validate_sqlite_magic(&raw_sqlite)?;

    let private_dir = PrivateTempDirGuard::create_in(temp_dir, "opending-verify")?;
    let tmp_path = private_dir
        .path()
        .join(format!("verify-{}.sqlite", Uuid::new_v4()));
    let guard = TempFileGuard::new(tmp_path);
    write_temp_sqlite_file(guard.path(), &raw_sqlite)?;

    check_sqlite_integrity(guard.path()).await?;

    Ok(VerifiedBackupInfo {
        artifact_size_bytes: artifact_bytes.len() as u64,
        uncompressed_size_bytes: raw_sqlite.len() as u64,
        sha256,
        encrypted,
    })
}

/// Verifies a backup artifact on disk without modifying any database.
pub async fn verify_backup_file(
    backup_path: &Path,
    cipher: Option<&BackupCipher>,
) -> BackupResult<VerifiedBackupInfo> {
    let artifact_bytes = fs::read(backup_path).map_err(|source| BackupError::Io {
        path: backup_path.to_path_buf(),
        source,
    })?;
    let temp_dir = std::env::temp_dir();
    verify_backup_bytes(&artifact_bytes, cipher, &temp_dir).await
}

/// Verifies a backup artifact and atomically restores it to `target_db_path`.
///
/// Guarantees:
/// 1. Decryption, gzip decompression, and `PRAGMA integrity_check == "ok"` are validated on a
///    staged temp file BEFORE touching `target_db_path` or its `-wal`/`-shm` sidecars.
/// 2. Stale `-wal`/`-shm` sidecars are removed before atomically renaming the staged file into place.
/// 3. Restored database file permissions are set to `0o600` on Unix.
pub async fn restore_backup_file(
    backup_path: &Path,
    target_db_path: &Path,
    cipher: Option<&BackupCipher>,
) -> BackupResult<VerifiedBackupInfo> {
    let artifact_bytes = fs::read(backup_path).map_err(|source| BackupError::Io {
        path: backup_path.to_path_buf(),
        source,
    })?;
    let sha256 = sha256_hex(&artifact_bytes);
    let (raw_sqlite, encrypted) = decode_backup(&artifact_bytes, cipher)?;
    validate_sqlite_magic(&raw_sqlite)?;

    let parent_dir = target_db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent_dir).map_err(|source| BackupError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;

    // Stage in the target parent directory so `fs::rename` is atomic on the same filesystem.
    let staged_path = parent_dir.join(format!(".opending-restore-{}.tmp", Uuid::new_v4()));
    let mut guard = TempFileGuard::new(staged_path);
    write_temp_sqlite_file(guard.path(), &raw_sqlite)?;

    // Verify integrity BEFORE touching target_db_path or its WAL sidecars.
    check_sqlite_integrity(guard.path()).await?;

    // Remove stale WAL/SHM sidecars so SQLite will never replay old WAL frames onto the restored DB.
    remove_wal_sidecars(target_db_path);

    fs::rename(guard.path(), target_db_path).map_err(|source| BackupError::Io {
        path: target_db_path.to_path_buf(),
        source,
    })?;
    guard.disarm();

    set_mode_0600(target_db_path)?;
    remove_wal_sidecars(target_db_path);

    Ok(VerifiedBackupInfo {
        artifact_size_bytes: artifact_bytes.len() as u64,
        uncompressed_size_bytes: raw_sqlite.len() as u64,
        sha256,
        encrypted,
    })
}

fn validate_sqlite_magic(raw: &[u8]) -> BackupResult<()> {
    if raw.len() < SQLITE_HEADER_MAGIC.len() || &raw[..16] != SQLITE_HEADER_MAGIC {
        return Err(BackupError::IntegrityCheckFailed(
            "decoded payload is not a valid SQLite 3 database header".to_string(),
        ));
    }
    Ok(())
}

fn write_temp_sqlite_file(path: &Path, bytes: &[u8]) -> BackupResult<()> {
    let mut file = create_file_mode_0600(path)?;
    file.write_all(bytes).map_err(|source| BackupError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| BackupError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}
