//! Offline/online administrative CLI (`opending-server admin ...`) operating directly against
//! the configured SQLite WAL or PostgreSQL [`Repository`].

use std::fmt;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use clap::{Args, Parser, Subcommand};
use hmac::{Hmac, Mac};
use opending_core::{Timestamp, UserId};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::Row;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::auth::crypto::{
    generate_random_token, hash_password, now_timestamp, sha256_hex, validate_password_policy,
};
use crate::config::{DatabaseBackend, ServerConfig, sqlite_file_path};
use crate::db::{DbError, Repository, User, UserRole, connect_repository};

type HmacSha256 = Hmac<Sha256>;

/// Prefix used for generated signup invite tokens (`od_inv_<payload>.<tag>`).
pub const SIGNUP_INVITE_PREFIX: &str = "od_inv_";
/// Domain separation prefix for HMAC-signed signup invites.
const SIGNUP_INVITE_HMAC_DOMAIN: &[u8] = b"opending:signup-invite:v1:";
/// Optional signing secret environment variable for signed signup invite tokens.
pub const INVITE_SIGNING_SECRET_ENV: &str = "OPENDING_INVITE_SECRET";
/// Fallback master secret environment variable when `OPENDING_INVITE_SECRET` is unset.
const MASTER_KEY_ENV: &str = "OPENDING_MASTER_KEY";
/// Environment variable overriding the file path for the durable admin signup invites SQLite store.
pub const ADMIN_INVITES_DB_PATH_ENV: &str = "OPENDING_ADMIN_INVITES_DB_PATH";

/// Top-level `opending-server` binary CLI arguments.
#[derive(Debug, Parser)]
#[command(
    name = "opending-server",
    version,
    about = "OpenDing self-hosted sync server and administrative CLI"
)]
pub struct ServerCli {
    /// Optional subcommand; when omitted, starts the HTTP/WS server.
    #[command(subcommand)]
    pub command: Option<TopLevelCommand>,
}

/// Top-level subcommands supported by `opending-server`.
#[derive(Debug, Subcommand)]
pub enum TopLevelCommand {
    /// Run administrative database, user, or invite commands.
    Admin(AdminArgs),
}

/// Arguments for `opending-server admin ...`.
#[derive(Debug, Args)]
pub struct AdminArgs {
    /// Administrative resource group.
    #[command(subcommand)]
    pub command: AdminCommand,
}

/// Top-level `admin` subcommand groups.
#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    /// Manage user accounts, passwords, and active sessions/tokens.
    User(UserArgs),
    /// Generate signup invitation tokens.
    Invite(InviteArgs),
    /// Run database migrations and inspect database health/statistics.
    Db(DbArgs),
}

/// Arguments for `opending-server admin user ...`.
#[derive(Debug, Args)]
pub struct UserArgs {
    /// User management action.
    #[command(subcommand)]
    pub command: UserCommand,
}

/// User administration commands.
#[derive(Debug, Subcommand)]
pub enum UserCommand {
    /// Create a new local user account with an Argon2id password hash.
    Create {
        /// Unique user email address.
        #[arg(long)]
        email: String,
        /// Human-readable display name.
        #[arg(long)]
        name: String,
        /// Plaintext password (prefer `--password-stdin` in scripts/shells).
        #[arg(long, conflicts_with = "password_stdin")]
        password: Option<String>,
        /// Read password from standard input (trailing newline stripped).
        #[arg(long, conflicts_with = "password")]
        password_stdin: bool,
        /// Account role (`admin` or `user`).
        #[arg(long, default_value = "user")]
        role: String,
    },
    /// Reset a user's password and revoke all existing sessions.
    ResetPassword {
        /// Target user's email address.
        #[arg(long)]
        email: String,
        /// New plaintext password (prefer `--password-stdin` in scripts/shells).
        #[arg(long, conflicts_with = "password_stdin")]
        password: Option<String>,
        /// Read new password from standard input (trailing newline stripped).
        #[arg(long, conflicts_with = "password")]
        password_stdin: bool,
    },
    /// Disable a user account and revoke all active sessions and PATs.
    Disable {
        /// Target user's email address.
        #[arg(long)]
        email: String,
    },
}

/// Arguments for `opending-server admin invite ...`.
#[derive(Debug, Args)]
pub struct InviteArgs {
    /// Invite administration action.
    #[command(subcommand)]
    pub command: InviteCommand,
}

/// Invite administration commands.
#[derive(Debug, Subcommand)]
pub enum InviteCommand {
    /// Create a signed/hashed signup invite token and print the plaintext token once.
    Create {
        /// Maximum number of times this invite may be used (>= 1).
        #[arg(long, default_value_t = 1)]
        uses: u32,
        /// Expiration duration (e.g. `7d`, `24h`, `30m`, `1d12h`).
        #[arg(long, default_value = "7d")]
        expires: String,
    },
}

/// Arguments for `opending-server admin db ...`.
#[derive(Debug, Args)]
pub struct DbArgs {
    /// Database administration action.
    #[command(subcommand)]
    pub command: DbCommand,
}

/// Database administration commands.
#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// Apply all embedded schema migrations idempotently.
    Migrate,
    /// Ping the database and report backend, user count, task count, and latest `server_seq`.
    Status,
}

/// Errors returned by administrative CLI operations.
#[derive(Debug, Error)]
pub enum AdminError {
    /// Invalid CLI flag, email, role, password policy, or duration value.
    #[error("invalid argument: {0}")]
    InvalidInput(String),
    /// Email address is already registered.
    #[error("a user with email '{0}' already exists")]
    DuplicateEmail(String),
    /// Target user was not found.
    #[error("user '{0}' not found")]
    UserNotFound(String),
    /// Invite verification failed.
    #[error("invalid invite token: {0}")]
    InvalidInvite(String),
    /// Database error.
    #[error("database error: {0}")]
    Database(#[from] DbError),
    /// Password hashing or auth subsystem error.
    #[error("auth error: {0}")]
    Auth(String),
    /// Standard I/O error reading stdin or writing output.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Durable invite store error.
    #[error("invite store error: {0}")]
    InviteStore(String),
}

/// Persisted record of a CLI-created signup invite stored in [`AdminInviteStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSignupInvite {
    /// Unique invite identifier.
    pub id: Uuid,
    /// SHA-256 hex digest of the plaintext invite token.
    pub token_hash: String,
    /// Maximum allowed redemptions.
    pub max_uses: u32,
    /// Number of times this invite has been redeemed.
    pub used_count: u32,
    /// Expiration timestamp (UTC epoch ms).
    pub expires_at: Timestamp,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
}

#[derive(Debug, Clone)]
enum InviteStoreLocation {
    InMemory,
    File(PathBuf),
}

#[derive(Debug)]
struct InviteStoreInner {
    location: InviteStoreLocation,
    pool: OnceCell<SqlitePool>,
}

/// Durable SQLite WAL (`0o600` on Unix) or in-memory store for CLI-created signup invites.
///
/// Shared between `opending-server admin invite create` and `POST /api/v1/auth/register` so
/// offline/online CLI invites work seamlessly across both SQLite and PostgreSQL deployments.
#[derive(Debug, Clone)]
pub struct AdminInviteStore {
    inner: Arc<InviteStoreInner>,
}

impl AdminInviteStore {
    /// Creates an isolated in-memory invite store (ideal for deterministic tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(InviteStoreInner {
                location: InviteStoreLocation::InMemory,
                pool: OnceCell::new(),
            }),
        }
    }

    /// Creates a file-backed SQLite WAL invite store at `path` (enforcing `0o600` on Unix).
    #[must_use]
    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(InviteStoreInner {
                location: InviteStoreLocation::File(path.into()),
                pool: OnceCell::new(),
            }),
        }
    }

    /// Derives an [`AdminInviteStore`] alongside the configured server database:
    /// - Uses `OPENDING_ADMIN_INVITES_DB_PATH` when set.
    /// - Otherwise derives a sibling `<stem>-admin-invites.db` next to file-backed SQLite DBs.
    /// - Uses `./data/opending-admin-invites.db` for PostgreSQL deployments.
    /// - Uses an isolated in-memory SQLite store for in-memory SQLite test configs.
    #[must_use]
    pub fn from_server_config(config: &ServerConfig) -> Self {
        let location = if let Ok(explicit) = std::env::var(ADMIN_INVITES_DB_PATH_ENV)
            && !explicit.trim().is_empty()
        {
            InviteStoreLocation::File(PathBuf::from(explicit.trim()))
        } else if let Some(main_db_path) = sqlite_file_path(&config.database_url) {
            InviteStoreLocation::File(derive_sibling_invites_path(&main_db_path))
        } else if config.database_backend == DatabaseBackend::Postgres {
            InviteStoreLocation::File(PathBuf::from("./data/opending-admin-invites.db"))
        } else {
            InviteStoreLocation::InMemory
        };

        Self {
            inner: Arc::new(InviteStoreInner {
                location,
                pool: OnceCell::new(),
            }),
        }
    }

    /// Returns the filesystem path when file-backed.
    #[must_use]
    pub fn file_path(&self) -> Option<&Path> {
        match &self.inner.location {
            InviteStoreLocation::File(p) => Some(p.as_path()),
            InviteStoreLocation::InMemory => None,
        }
    }

    async fn pool(&self) -> Result<&SqlitePool, AdminError> {
        self.inner
            .pool
            .get_or_try_init(|| async {
                let pool = match &self.inner.location {
                    InviteStoreLocation::InMemory => {
                        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
                            .map_err(|err| AdminError::InviteStore(err.to_string()))?
                            .create_if_missing(true)
                            .journal_mode(SqliteJournalMode::Wal)
                            .synchronous(SqliteSynchronous::Normal)
                            .busy_timeout(Duration::from_millis(5000));
                        SqlitePoolOptions::new()
                            .max_connections(1)
                            .connect_with(opts)
                            .await
                            .map_err(|err| AdminError::InviteStore(err.to_string()))?
                    }
                    InviteStoreLocation::File(path) => {
                        if let Some(parent) = path.parent()
                            && !parent.as_os_str().is_empty()
                            && parent != Path::new(".")
                            && !parent.exists()
                        {
                            std::fs::create_dir_all(parent)?;
                        }
                        let opts = SqliteConnectOptions::new()
                            .filename(path)
                            .create_if_missing(true)
                            .journal_mode(SqliteJournalMode::Wal)
                            .synchronous(SqliteSynchronous::Normal)
                            .busy_timeout(Duration::from_millis(5000));
                        let pool = SqlitePoolOptions::new()
                            .max_connections(1)
                            .connect_with(opts)
                            .await
                            .map_err(|err| AdminError::InviteStore(err.to_string()))?;

                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let perms = std::fs::Permissions::from_mode(0o600);
                            let _ = std::fs::set_permissions(path, perms);
                        }

                        pool
                    }
                };

                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS admin_signup_invites (
                        id TEXT PRIMARY KEY,
                        token_hash TEXT NOT NULL UNIQUE,
                        max_uses INTEGER NOT NULL,
                        used_count INTEGER NOT NULL DEFAULT 0,
                        expires_at_ms INTEGER NOT NULL,
                        created_at_ms INTEGER NOT NULL
                    )",
                )
                .execute(&pool)
                .await
                .map_err(|err| AdminError::InviteStore(err.to_string()))?;

                Ok(pool)
            })
            .await
    }

    /// Persists a newly generated signup invite (hashed token only — never plaintext).
    pub async fn insert_invite(&self, invite: &CreatedSignupInvite) -> Result<(), AdminError> {
        let pool = self.pool().await?;
        sqlx::query(
            "INSERT INTO admin_signup_invites
                (id, token_hash, max_uses, used_count, expires_at_ms, created_at_ms)
             VALUES (?, ?, ?, 0, ?, ?)",
        )
        .bind(invite.id.to_string())
        .bind(&invite.token_hash)
        .bind(i64::from(invite.max_uses))
        .bind(invite.expires_at.as_millis())
        .bind(invite.issued_at.as_millis())
        .execute(pool)
        .await
        .map_err(|err| AdminError::InviteStore(err.to_string()))?;
        Ok(())
    }

    /// Atomically validates and consumes one use of `plaintext_token` if it exists, has not
    /// expired (`expires_at_ms > now`), and has remaining uses (`used_count < max_uses`).
    ///
    /// Returns `Ok(true)` if consumed, `Ok(false)` if invalid, exhausted, or expired.
    pub async fn consume_invite(
        &self,
        plaintext_token: &str,
        now: Timestamp,
    ) -> Result<bool, AdminError> {
        let trimmed = plaintext_token.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let token_hash = sha256_hex(trimmed.as_bytes());
        let pool = self.pool().await?;
        let res = sqlx::query(
            "UPDATE admin_signup_invites
             SET used_count = used_count + 1
             WHERE token_hash = ?
               AND used_count < max_uses
               AND expires_at_ms > ?",
        )
        .bind(&token_hash)
        .bind(now.as_millis())
        .execute(pool)
        .await
        .map_err(|err| AdminError::InviteStore(err.to_string()))?;

        Ok(res.rows_affected() == 1)
    }

    /// Fetches a persisted invite record by its SHA-256 hex `token_hash`.
    pub async fn get_invite_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PersistedSignupInvite>, AdminError> {
        let pool = self.pool().await?;
        let row = sqlx::query(
            "SELECT id, token_hash, max_uses, used_count, expires_at_ms, created_at_ms
             FROM admin_signup_invites
             WHERE token_hash = ?",
        )
        .bind(token_hash)
        .fetch_optional(pool)
        .await
        .map_err(|err| AdminError::InviteStore(err.to_string()))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let id_str: String = row.get("id");
        let id = Uuid::parse_str(&id_str)
            .map_err(|err| AdminError::InviteStore(format!("malformed invite id: {err}")))?;
        let max_uses: i64 = row.get("max_uses");
        let used_count: i64 = row.get("used_count");
        let expires_at_ms: i64 = row.get("expires_at_ms");
        let created_at_ms: i64 = row.get("created_at_ms");

        Ok(Some(PersistedSignupInvite {
            id,
            token_hash: row.get("token_hash"),
            max_uses: u32::try_from(max_uses.max(0)).unwrap_or(u32::MAX),
            used_count: u32::try_from(used_count.max(0)).unwrap_or(u32::MAX),
            expires_at: Timestamp::from_millis(expires_at_ms),
            created_at: Timestamp::from_millis(created_at_ms),
        }))
    }
}

fn derive_sibling_invites_path(main_db_path: &Path) -> PathBuf {
    let stem = main_db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("opending");
    let file_name = format!("{stem}-admin-invites.db");
    match main_db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Result of `admin user reset-password`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetPasswordResult {
    /// Target user ID.
    pub user_id: UserId,
    /// Normalized user email.
    pub email: String,
    /// Number of active sessions revoked.
    pub revoked_sessions: u64,
}

/// Result of `admin user disable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisableUserResult {
    /// Target user ID.
    pub user_id: UserId,
    /// Normalized user email.
    pub email: String,
    /// Timestamp when account disablement took effect.
    pub disabled_at: Timestamp,
    /// Number of active sessions revoked.
    pub revoked_sessions: u64,
    /// Number of active PATs revoked.
    pub revoked_pats: u64,
}

/// Embedded claims encoded inside a signup invite token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignupInviteClaims {
    /// Unique invite identifier (UUIDv7).
    pub id: Uuid,
    /// Maximum allowed redemptions.
    pub max_uses: u32,
    /// Issuance timestamp (UTC epoch ms).
    pub issued_at_ms: i64,
    /// Expiration timestamp (UTC epoch ms).
    pub expires_at_ms: i64,
    /// High-entropy CSPRNG nonce.
    pub nonce: String,
}

/// Result of `admin invite create` (plaintext token is redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct CreatedSignupInvite {
    /// Unique invite identifier.
    pub id: Uuid,
    /// Plaintext invite token (shown once to operator).
    pub token: String,
    /// SHA-256 hex digest of `token` safe for audit logs / storage.
    pub token_hash: String,
    /// Maximum allowed redemptions.
    pub max_uses: u32,
    /// Issuance timestamp (UTC epoch ms).
    pub issued_at: Timestamp,
    /// Expiration timestamp (UTC epoch ms).
    pub expires_at: Timestamp,
    /// Whether the token includes an HMAC-SHA256 signature from a configured signing secret.
    pub signed: bool,
}

impl fmt::Debug for CreatedSignupInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedSignupInvite")
            .field("id", &self.id)
            .field("token", &"[REDACTED]")
            .field("token_hash", &self.token_hash)
            .field("max_uses", &self.max_uses)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("signed", &self.signed)
            .finish()
    }
}

/// Result of `admin db status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DbStatusReport {
    /// Active database backend (`sqlite` or `postgres`).
    pub backend: DatabaseBackend,
    /// Total persisted users.
    pub user_count: usize,
    /// Total persisted tasks across all users (including trashed).
    pub task_count: usize,
    /// Highest committed `sync_ops.server_seq` (`0` if empty).
    pub latest_server_seq: i64,
}

/// Executes an [`AdminArgs`] command against the database configured by `server_config`,
/// reading passwords from `stdin` when `--password-stdin` is passed and writing human-readable
/// output to `stdout`.
pub async fn run_admin_command<R: BufRead, W: Write>(
    args: AdminArgs,
    server_config: &ServerConfig,
    stdin: &mut R,
    stdout: &mut W,
) -> Result<(), AdminError> {
    match args.command {
        AdminCommand::User(user_args) => {
            let repo = connect_repository(server_config).await?;
            match user_args.command {
                UserCommand::Create {
                    email,
                    name,
                    password,
                    password_stdin,
                    role,
                } => {
                    let pw = resolve_password_arg(password, password_stdin, stdin)?;
                    let parsed_role = parse_admin_role(&role)?;
                    let user =
                        admin_create_user(repo.as_ref(), &email, &name, &pw, parsed_role).await?;
                    writeln!(
                        stdout,
                        "Created user:\n  id: {}\n  email: {}\n  username: {}\n  name: {}\n  role: {}",
                        user.id,
                        user.email,
                        user.username,
                        user.display_name,
                        user.role.as_str()
                    )?;
                }
                UserCommand::ResetPassword {
                    email,
                    password,
                    password_stdin,
                } => {
                    let pw = resolve_password_arg(password, password_stdin, stdin)?;
                    let result = admin_reset_password(repo.as_ref(), &email, &pw).await?;
                    writeln!(
                        stdout,
                        "Reset password for {} (id: {}); revoked {} active session(s).",
                        result.email, result.user_id, result.revoked_sessions
                    )?;
                }
                UserCommand::Disable { email } => {
                    let result = admin_disable_user(repo.as_ref(), &email).await?;
                    writeln!(
                        stdout,
                        "Disabled user {} (id: {}); revoked {} session(s) and {} PAT(s).",
                        result.email, result.user_id, result.revoked_sessions, result.revoked_pats
                    )?;
                }
            }
        }
        AdminCommand::Invite(invite_args) => match invite_args.command {
            InviteCommand::Create { uses, expires } => {
                let duration = parse_duration_str(&expires)?;
                let signing_secret = load_invite_signing_secret_from_env();
                let invite_store = AdminInviteStore::from_server_config(server_config);
                let created = admin_create_and_persist_signup_invite(
                    &invite_store,
                    uses,
                    duration,
                    signing_secret.as_deref(),
                    now_timestamp(),
                )
                .await?;
                writeln!(
                    stdout,
                    "Created signup invite (save this token now — it will not be shown again):\n  token: {}\n  id: {}\n  token_hash: {}\n  max_uses: {}\n  expires_at_ms: {}\n  signed: {}",
                    created.token,
                    created.id,
                    created.token_hash,
                    created.max_uses,
                    created.expires_at.as_millis(),
                    created.signed,
                )?;
            }
        },
        AdminCommand::Db(db_args) => match db_args.command {
            DbCommand::Migrate => {
                let backend = admin_db_migrate(server_config).await?;
                writeln!(
                    stdout,
                    "Database migrations applied successfully (backend: {}).",
                    backend_name(backend)
                )?;
            }
            DbCommand::Status => {
                let repo = connect_repository(server_config).await?;
                let report = admin_db_status(repo.as_ref(), server_config.database_backend).await?;
                writeln!(
                    stdout,
                    "Database status: OK\n  backend: {}\n  users: {}\n  tasks: {}\n  latest_server_seq: {}",
                    backend_name(report.backend),
                    report.user_count,
                    report.task_count,
                    report.latest_server_seq
                )?;
            }
        },
    }

    Ok(())
}

/// Parses `--role <admin|user>` (also accepting `member` as an alias for `user`).
pub fn parse_admin_role(raw: &str) -> Result<UserRole, AdminError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" => Ok(UserRole::Admin),
        "user" | "member" => Ok(UserRole::Member),
        other => Err(AdminError::InvalidInput(format!(
            "invalid role '{other}'; expected 'admin' or 'user'"
        ))),
    }
}

/// Parses a human-readable positive duration such as `7d`, `24h`, `30m`, `3600s`, `2w`, or `1d12h`.
pub fn parse_duration_str(raw: &str) -> Result<Duration, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AdminError::InvalidInput(
            "duration must not be empty (expected e.g. '7d' or '24h')".to_string(),
        ));
    }

    let bytes = trimmed.as_bytes();
    let mut idx = 0usize;
    let mut total_secs: u64 = 0;

    while idx < bytes.len() {
        let num_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == num_start || idx >= bytes.len() {
            return Err(AdminError::InvalidInput(format!(
                "invalid duration '{raw}'; expected positive number with unit (s, m, h, d, w), e.g. '7d' or '24h'"
            )));
        }
        let value = u64::from_str(&trimmed[num_start..idx]).map_err(|_| {
            AdminError::InvalidInput(format!("duration '{raw}' overflows allowed range"))
        })?;
        let unit = bytes[idx].to_ascii_lowercase();
        idx += 1;

        let multiplier: u64 = match unit {
            b's' => 1,
            b'm' => 60,
            b'h' => 3_600,
            b'd' => 86_400,
            b'w' => 7 * 86_400,
            _ => {
                return Err(AdminError::InvalidInput(format!(
                    "unsupported duration unit '{}' in '{raw}'; expected s, m, h, d, or w",
                    unit as char
                )));
            }
        };

        let part = value.checked_mul(multiplier).ok_or_else(|| {
            AdminError::InvalidInput(format!("duration '{raw}' overflows allowed range"))
        })?;
        total_secs = total_secs.checked_add(part).ok_or_else(|| {
            AdminError::InvalidInput(format!("duration '{raw}' overflows allowed range"))
        })?;
    }

    if total_secs == 0 {
        return Err(AdminError::InvalidInput(
            "duration must be greater than zero".to_string(),
        ));
    }

    Ok(Duration::from_secs(total_secs))
}

/// Creates a new user account directly in `repo` with an Argon2id password hash.
///
/// Rejects invalid emails, weak passwords, empty display names, and duplicate emails cleanly.
pub async fn admin_create_user(
    repo: &dyn Repository,
    raw_email: &str,
    raw_name: &str,
    password: &str,
    role: UserRole,
) -> Result<User, AdminError> {
    let email = normalize_and_validate_email(raw_email)?;
    let display_name = raw_name.trim().to_string();
    if display_name.is_empty() {
        return Err(AdminError::InvalidInput(
            "display name (--name) must not be empty".to_string(),
        ));
    }
    validate_password_policy(password).map_err(|err| AdminError::InvalidInput(err.to_string()))?;

    if repo.get_user_by_email(&email).await?.is_some() {
        return Err(AdminError::DuplicateEmail(email));
    }

    let username = derive_unique_username(repo, &email).await?;
    let password_owned = password.to_string();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password_owned))
        .await
        .map_err(|err| AdminError::Auth(format!("password hashing task panicked: {err}")))?
        .map_err(|err| AdminError::Auth(err.to_string()))?;

    let now = now_timestamp();
    let user = User {
        id: UserId::new(),
        email: email.clone(),
        username,
        display_name,
        password_hash: Some(password_hash),
        role,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };

    match repo.create_user(&user).await {
        Ok(()) => Ok(user),
        Err(DbError::Conflict(_)) => Err(AdminError::DuplicateEmail(email)),
        Err(err) => Err(AdminError::Database(err)),
    }
}

/// Updates a user's Argon2id password hash and revokes all existing sessions for that user.
pub async fn admin_reset_password(
    repo: &dyn Repository,
    raw_email: &str,
    new_password: &str,
) -> Result<ResetPasswordResult, AdminError> {
    let email = normalize_and_validate_email(raw_email)?;
    validate_password_policy(new_password)
        .map_err(|err| AdminError::InvalidInput(err.to_string()))?;

    let Some(mut user) = repo.get_user_by_email(&email).await? else {
        return Err(AdminError::UserNotFound(email));
    };

    let password_owned = new_password.to_string();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password_owned))
        .await
        .map_err(|err| AdminError::Auth(format!("password hashing task panicked: {err}")))?
        .map_err(|err| AdminError::Auth(err.to_string()))?;

    let now = now_timestamp();
    user.password_hash = Some(password_hash);
    user.updated_at = now;
    repo.update_user(&user).await?;

    let revoked_sessions = repo.revoke_all_user_sessions(user.id, now).await?;

    Ok(ResetPasswordResult {
        user_id: user.id,
        email: user.email,
        revoked_sessions,
    })
}

/// Disables a user account (`disabled_at = Some(now)`) and revokes all active sessions and PATs.
pub async fn admin_disable_user(
    repo: &dyn Repository,
    raw_email: &str,
) -> Result<DisableUserResult, AdminError> {
    let email = normalize_and_validate_email(raw_email)?;
    let Some(mut user) = repo.get_user_by_email(&email).await? else {
        return Err(AdminError::UserNotFound(email));
    };

    let now = now_timestamp();
    let disabled_at = user.disabled_at.unwrap_or(now);
    user.disabled_at = Some(disabled_at);
    user.updated_at = now;
    repo.update_user(&user).await?;

    let revoked_sessions = repo.revoke_all_user_sessions(user.id, now).await?;

    let pats = repo.list_pats(user.id).await?;
    let mut revoked_pats = 0u64;
    for pat in pats {
        if pat.revoked_at.is_none() && repo.revoke_pat(pat.id, now).await? {
            revoked_pats = revoked_pats.saturating_add(1);
        }
    }

    Ok(DisableUserResult {
        user_id: user.id,
        email: user.email,
        disabled_at,
        revoked_sessions,
        revoked_pats,
    })
}

/// Creates a signed (when `signing_secret` is supplied) or high-entropy hashed signup invite
/// token with bounded `max_uses` and expiration duration.
pub fn admin_create_signup_invite(
    max_uses: u32,
    expires_in: Duration,
    signing_secret: Option<&[u8]>,
    now: Timestamp,
) -> Result<CreatedSignupInvite, AdminError> {
    if max_uses == 0 {
        return Err(AdminError::InvalidInput(
            "--uses must be at least 1".to_string(),
        ));
    }
    if expires_in.is_zero() {
        return Err(AdminError::InvalidInput(
            "--expires duration must be greater than zero".to_string(),
        ));
    }

    let expires_ms = i64::try_from(expires_in.as_millis())
        .map_err(|_| AdminError::InvalidInput("expiration duration is too large".to_string()))?;
    let expires_at = Timestamp::from_millis(now.as_millis().saturating_add(expires_ms));

    let id = Uuid::now_v7();
    let claims = SignupInviteClaims {
        id,
        max_uses,
        issued_at_ms: now.as_millis(),
        expires_at_ms: expires_at.as_millis(),
        nonce: generate_random_token(18),
    };
    let payload_json = serde_json::to_vec(&claims)
        .map_err(|err| AdminError::Auth(format!("failed to encode invite claims: {err}")))?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);

    let (tag_b64, signed) = match signing_secret.filter(|s| !s.is_empty()) {
        Some(secret) => (compute_invite_hmac_b64(secret, &payload_b64)?, true),
        None => (generate_random_token(32), false),
    };

    let token = format!("{SIGNUP_INVITE_PREFIX}{payload_b64}.{tag_b64}");
    let token_hash = sha256_hex(token.as_bytes());

    Ok(CreatedSignupInvite {
        id,
        token,
        token_hash,
        max_uses,
        issued_at: now,
        expires_at,
        signed,
    })
}

/// Generates a signup invite token and persists its SHA-256 hash, `max_uses`, and expiration
/// in `store` so `POST /api/v1/auth/register` can verify and atomically consume it.
pub async fn admin_create_and_persist_signup_invite(
    store: &AdminInviteStore,
    max_uses: u32,
    expires_in: Duration,
    signing_secret: Option<&[u8]>,
    now: Timestamp,
) -> Result<CreatedSignupInvite, AdminError> {
    let created = admin_create_signup_invite(max_uses, expires_in, signing_secret, now)?;
    store.insert_invite(&created).await?;
    Ok(created)
}

/// Verifies an HMAC-signed signup invite token's signature and expiration timestamp in constant time.
pub fn verify_signed_signup_invite(
    token: &str,
    signing_secret: &[u8],
    now: Timestamp,
) -> Result<SignupInviteClaims, AdminError> {
    let rest = token
        .trim()
        .strip_prefix(SIGNUP_INVITE_PREFIX)
        .ok_or_else(|| AdminError::InvalidInvite("missing 'od_inv_' prefix".to_string()))?;
    let Some((payload_b64, tag_b64)) = rest.split_once('.') else {
        return Err(AdminError::InvalidInvite(
            "malformed token format".to_string(),
        ));
    };

    let expected_tag = compute_invite_hmac_b64(signing_secret, payload_b64)?;
    let provided_bytes = tag_b64.as_bytes();
    let expected_bytes = expected_tag.as_bytes();
    if provided_bytes.len() != expected_bytes.len()
        || !bool::from(provided_bytes.ct_eq(expected_bytes))
    {
        return Err(AdminError::InvalidInvite(
            "signature verification failed".to_string(),
        ));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| AdminError::InvalidInvite("invalid base64 payload".to_string()))?;
    let claims: SignupInviteClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| AdminError::InvalidInvite("invalid claims payload".to_string()))?;

    if now.as_millis() >= claims.expires_at_ms {
        return Err(AdminError::InvalidInvite(
            "invite token has expired".to_string(),
        ));
    }

    Ok(claims)
}

/// Connects to the configured database, runs all embedded migrations idempotently, and verifies
/// connectivity with `Repository::health_check`.
pub async fn admin_db_migrate(config: &ServerConfig) -> Result<DatabaseBackend, AdminError> {
    let repo: Arc<dyn Repository> = connect_repository(config).await?;
    repo.health_check().await?;
    Ok(config.database_backend)
}

/// Pings the database and collects operational statistics (backend, user count, task count,
/// latest `server_seq`).
pub async fn admin_db_status(
    repo: &dyn Repository,
    backend: DatabaseBackend,
) -> Result<DbStatusReport, AdminError> {
    repo.health_check().await?;
    let users = repo.list_users().await?;
    let user_count = users.len();
    let mut task_count = 0usize;
    for user in &users {
        let tasks = repo.list_tasks_by_owner(user.id, true).await?;
        task_count = task_count.saturating_add(tasks.len());
    }
    let latest_server_seq = repo.latest_server_seq().await?;

    Ok(DbStatusReport {
        backend,
        user_count,
        task_count,
        latest_server_seq,
    })
}

fn compute_invite_hmac_b64(secret: &[u8], payload_b64: &str) -> Result<String, AdminError> {
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|err| AdminError::Auth(format!("invalid HMAC key: {err}")))?;
    mac.update(SIGNUP_INVITE_HMAC_DOMAIN);
    mac.update(payload_b64.as_bytes());
    let tag = mac.finalize().into_bytes();
    Ok(URL_SAFE_NO_PAD.encode(tag))
}

fn load_invite_signing_secret_from_env() -> Option<Vec<u8>> {
    std::env::var(INVITE_SIGNING_SECRET_ENV)
        .ok()
        .or_else(|| std::env::var(MASTER_KEY_ENV).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|v| v.into_bytes())
}

fn resolve_password_arg<R: BufRead>(
    password: Option<String>,
    password_stdin: bool,
    stdin: &mut R,
) -> Result<String, AdminError> {
    if password_stdin {
        let mut line = String::new();
        stdin.read_line(&mut line)?;
        while line.ends_with(['\n', '\r']) {
            line.pop();
        }
        if line.is_empty() {
            return Err(AdminError::InvalidInput(
                "no password received on stdin".to_string(),
            ));
        }
        return Ok(line);
    }

    password.ok_or_else(|| {
        AdminError::InvalidInput(
            "either --password <PW> or --password-stdin must be provided".to_string(),
        )
    })
}

fn normalize_and_validate_email(raw: &str) -> Result<String, AdminError> {
    let normalized = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = normalized.split_once('@') else {
        return Err(AdminError::InvalidInput(format!(
            "invalid email address '{raw}'"
        )));
    };
    if local.is_empty()
        || domain.len() < 3
        || !domain.contains('.')
        || normalized.len() > 254
        || normalized.chars().any(char::is_whitespace)
    {
        return Err(AdminError::InvalidInput(format!(
            "invalid email address '{raw}'"
        )));
    }
    Ok(normalized)
}

async fn derive_unique_username(repo: &dyn Repository, email: &str) -> Result<String, AdminError> {
    let local = email.split('@').next().unwrap_or("user");
    let mut base: String = local
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(28)
        .collect::<String>()
        .to_ascii_lowercase();
    if base.len() < 2 {
        base = "user".to_string();
    }
    if repo.get_user_by_username(&base).await?.is_none() {
        return Ok(base);
    }
    for suffix in 2..=10_000u32 {
        let candidate = format!("{base}_{suffix}");
        if repo.get_user_by_username(&candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    Ok(format!(
        "user_{}",
        &Uuid::now_v7().simple().to_string()[..8]
    ))
}

const fn backend_name(backend: DatabaseBackend) -> &'static str {
    match backend {
        DatabaseBackend::Sqlite => "sqlite",
        DatabaseBackend::Postgres => "postgres",
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use axum::body::Body;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN};
    use axum::http::{Method, Request, StatusCode};
    use opending_core::{LifecycleState, ProcessingState, Task, TaskId};
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;
    use crate::app::{AppState, build_app};
    use crate::auth::AuthConfig;
    use crate::auth::crypto::{generate_pat, generate_session_token, verify_password};
    use crate::db::{PersonalAccessToken, SqliteRepository, UserSession};
    use crate::realtime::RealtimeHub;

    async fn test_repo() -> Arc<dyn Repository> {
        let repo = SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite should connect");
        Arc::new(repo)
    }

    async fn build_test_app(repo: Arc<dyn Repository>) -> axum::Router {
        let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
        let auth_cfg = AuthConfig::from_server_config(&config);
        let state = AppState::new(config, repo, auth_cfg, RealtimeHub::default()).unwrap();
        build_app(state)
    }

    #[tokio::test]
    async fn user_create_hashes_argon2id_verifies_login_and_rejects_duplicate_email() {
        let repo = test_repo().await;

        let created = admin_create_user(
            repo.as_ref(),
            "Alice@Example.com",
            "Alice Admin",
            "SuperSecretPass123!",
            UserRole::Admin,
        )
        .await
        .expect("user creation should succeed");

        assert_eq!(created.email, "alice@example.com");
        assert_eq!(created.display_name, "Alice Admin");
        assert_eq!(created.role, UserRole::Admin);
        let stored_hash = created.password_hash.as_deref().expect("hash stored");
        assert!(stored_hash.starts_with("$argon2id$"));
        assert!(verify_password("SuperSecretPass123!", stored_hash).unwrap());

        // Verify login works end-to-end via HTTP /api/v1/auth/login.
        let app = build_test_app(Arc::clone(&repo)).await;
        let login_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/login")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "alice@example.com",
                    "password": "SuperSecretPass123!"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(login_req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Duplicate email rejected cleanly.
        let dup_err = admin_create_user(
            repo.as_ref(),
            "ALICE@example.com",
            "Duplicate Alice",
            "AnotherPassword123!",
            UserRole::Member,
        )
        .await
        .expect_err("duplicate email must fail");
        assert!(matches!(dup_err, AdminError::DuplicateEmail(_)));
    }

    #[tokio::test]
    async fn user_reset_password_updates_hash_and_revokes_existing_sessions() {
        let repo = test_repo().await;
        let user = admin_create_user(
            repo.as_ref(),
            "bob@example.com",
            "Bob",
            "InitialPassword123!",
            UserRole::Member,
        )
        .await
        .unwrap();

        // Seed two active sessions for Bob.
        let now = now_timestamp();
        let session_token = generate_session_token();
        let s1 = UserSession {
            id: Uuid::now_v7(),
            user_id: user.id,
            token_hash: session_token.hash.clone(),
            user_agent: Some("test-browser".to_string()),
            ip_address: Some("127.0.0.1".to_string()),
            expires_at: Timestamp::from_millis(now.as_millis() + 86_400_000),
            revoked_at: None,
            last_used_at: now,
            created_at: now,
        };
        let s2 = UserSession {
            id: Uuid::now_v7(),
            token_hash: generate_session_token().hash,
            ..s1.clone()
        };
        repo.create_session(&s1).await.unwrap();
        repo.create_session(&s2).await.unwrap();

        let reset = admin_reset_password(repo.as_ref(), "bob@example.com", "NewStrongPass456!")
            .await
            .expect("password reset should succeed");
        assert_eq!(reset.revoked_sessions, 2);

        // All sessions must now be revoked in DB.
        let sessions = repo.list_user_sessions(user.id).await.unwrap();
        assert!(sessions.iter().all(|s| s.revoked_at.is_some()));

        let app = build_test_app(Arc::clone(&repo)).await;

        // Old session cookie is rejected.
        let me_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/auth/me")
            .header(
                COOKIE,
                format!("opending_session={}", session_token.plaintext),
            )
            .body(Body::empty())
            .unwrap();
        let me_resp = app.clone().oneshot(me_req).await.unwrap();
        assert_eq!(me_resp.status(), StatusCode::UNAUTHORIZED);

        // Old password fails; new password logs in.
        let old_login = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/login")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "bob@example.com",
                    "password": "InitialPassword123!"
                })
                .to_string(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(old_login).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );

        let new_login = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/login")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "bob@example.com",
                    "password": "NewStrongPass456!"
                })
                .to_string(),
            ))
            .unwrap();
        assert_eq!(
            app.oneshot(new_login).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn user_disable_marks_disabled_and_revokes_all_sessions_and_pats() {
        let repo = test_repo().await;
        let user = admin_create_user(
            repo.as_ref(),
            "carol@example.com",
            "Carol",
            "CarolPassword123!",
            UserRole::Member,
        )
        .await
        .unwrap();

        let now = now_timestamp();
        let sess_tok = generate_session_token();
        let session = UserSession {
            id: Uuid::now_v7(),
            user_id: user.id,
            token_hash: sess_tok.hash,
            user_agent: None,
            ip_address: None,
            expires_at: Timestamp::from_millis(now.as_millis() + 86_400_000),
            revoked_at: None,
            last_used_at: now,
            created_at: now,
        };
        repo.create_session(&session).await.unwrap();

        let pat_gen = generate_pat();
        let pat = PersonalAccessToken {
            id: Uuid::now_v7(),
            user_id: user.id,
            name: "cli-token".to_string(),
            token_prefix: pat_gen.prefix,
            token_hash: pat_gen.hash,
            scopes: vec!["read".to_string(), "write:tasks".to_string()],
            expires_at: None,
            revoked_at: None,
            last_used_at: None,
            created_at: now,
        };
        repo.create_pat(&pat).await.unwrap();

        let disabled = admin_disable_user(repo.as_ref(), "carol@example.com")
            .await
            .expect("disable should succeed");
        assert_eq!(disabled.revoked_sessions, 1);
        assert_eq!(disabled.revoked_pats, 1);

        let updated = repo.get_user_by_id(user.id).await.unwrap().unwrap();
        assert!(updated.disabled_at.is_some());
        assert!(
            repo.list_user_sessions(user.id)
                .await
                .unwrap()
                .iter()
                .all(|s| s.revoked_at.is_some())
        );
        assert!(
            repo.list_pats(user.id)
                .await
                .unwrap()
                .iter()
                .all(|p| p.revoked_at.is_some())
        );

        // Disabled user's PAT must be rejected by the HTTP API.
        let app = build_test_app(Arc::clone(&repo)).await;
        let pat_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/auth/me")
            .header(AUTHORIZATION, format!("Bearer {}", pat_gen.plaintext))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(pat_req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn invite_create_parses_durations_generates_signed_tokens_and_verifies() {
        assert_eq!(
            parse_duration_str("7d").unwrap(),
            Duration::from_secs(7 * 86_400)
        );
        assert_eq!(
            parse_duration_str("24h").unwrap(),
            Duration::from_secs(24 * 3_600)
        );
        assert_eq!(
            parse_duration_str("30m").unwrap(),
            Duration::from_secs(1_800)
        );
        assert_eq!(
            parse_duration_str("1d12h").unwrap(),
            Duration::from_secs(36 * 3_600)
        );
        assert!(parse_duration_str("").is_err());
        assert!(parse_duration_str("0d").is_err());
        assert!(parse_duration_str("7x").is_err());
        assert!(parse_duration_str("abc").is_err());

        let now = Timestamp::from_millis(1_700_000_000_000);
        let secret = b"test-invite-hmac-secret-key";
        let invite =
            admin_create_signup_invite(5, parse_duration_str("7d").unwrap(), Some(secret), now)
                .expect("invite creation should succeed");

        assert!(invite.token.starts_with(SIGNUP_INVITE_PREFIX));
        assert_eq!(invite.token_hash, sha256_hex(invite.token.as_bytes()));
        assert_eq!(invite.max_uses, 5);
        assert!(invite.signed);
        assert_eq!(
            invite.expires_at.as_millis(),
            now.as_millis() + 7 * 86_400 * 1000
        );
        // Debug output must NEVER leak plaintext token.
        let dbg = format!("{invite:?}");
        assert!(!dbg.contains(&invite.token));
        assert!(dbg.contains("[REDACTED]"));

        // Verify valid token succeeds before expiry, fails with wrong key, and fails after expiry.
        let claims = verify_signed_signup_invite(&invite.token, secret, now).unwrap();
        assert_eq!(claims.id, invite.id);
        assert_eq!(claims.max_uses, 5);

        assert!(verify_signed_signup_invite(&invite.token, b"wrong-secret", now).is_err());
        let after_expiry = Timestamp::from_millis(invite.expires_at.as_millis() + 1);
        assert!(verify_signed_signup_invite(&invite.token, secret, after_expiry).is_err());

        // Unsigned invite creation works when no secret is configured and uses high entropy.
        let unsigned =
            admin_create_signup_invite(1, parse_duration_str("24h").unwrap(), None, now).unwrap();
        assert!(!unsigned.signed);
        assert!(unsigned.token.starts_with(SIGNUP_INVITE_PREFIX));
        assert_ne!(unsigned.token, invite.token);
    }

    #[tokio::test]
    async fn db_migrate_and_status_report_backend_counts_and_seq_and_cli_dispatch_works() {
        let temp_dir = std::env::temp_dir().join(format!("opending-admin-cli-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("admin.db");
        let db_url = format!("sqlite://{}?mode=rwc", db_path.display());
        let cfg = ServerConfig::with_database_url(&db_url).unwrap();

        // Run migrate twice to verify idempotency.
        assert_eq!(
            admin_db_migrate(&cfg).await.unwrap(),
            DatabaseBackend::Sqlite
        );
        assert_eq!(
            admin_db_migrate(&cfg).await.unwrap(),
            DatabaseBackend::Sqlite
        );

        // Exercise full CLI parser + `run_admin_command` with `--password-stdin`.
        let parsed = ServerCli::try_parse_from([
            "opending-server",
            "admin",
            "user",
            "create",
            "--email",
            "admin@example.com",
            "--name",
            "Instance Admin",
            "--password-stdin",
            "--role",
            "admin",
        ])
        .expect("CLI args should parse");
        let TopLevelCommand::Admin(admin_args) = parsed.command.expect("admin subcommand");
        let mut stdin = Cursor::new(b"AdminPassFromStdin123!\n".to_vec());
        let mut stdout = Vec::new();
        run_admin_command(admin_args, &cfg, &mut stdin, &mut stdout)
            .await
            .expect("admin user create via CLI should succeed");
        let output = String::from_utf8(stdout).unwrap();
        assert!(output.contains("admin@example.com"));
        assert!(!output.contains("AdminPassFromStdin123!"));

        // Insert a task for the created user and verify `admin db status`.
        let repo = connect_repository(&cfg).await.unwrap();
        let user = repo
            .get_user_by_email("admin@example.com")
            .await
            .unwrap()
            .unwrap();
        let now = now_timestamp();
        let task = Task {
            id: TaskId::new(),
            title: "Verify admin db status".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: user.id,
            updated_by: user.id,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        repo.upsert_task(user.id, &task).await.unwrap();

        let status = admin_db_status(repo.as_ref(), DatabaseBackend::Sqlite)
            .await
            .expect("db status should succeed");
        assert_eq!(status.backend, DatabaseBackend::Sqlite);
        assert_eq!(status.user_count, 1);
        assert_eq!(status.task_count, 1);
        assert_eq!(status.latest_server_seq, 0);

        // Also test CLI `admin db status` and `admin invite create`.
        let status_cli =
            ServerCli::try_parse_from(["opending-server", "admin", "db", "status"]).unwrap();
        let TopLevelCommand::Admin(status_args) = status_cli.command.unwrap();
        let mut out = Vec::new();
        run_admin_command(status_args, &cfg, &mut Cursor::new(Vec::new()), &mut out)
            .await
            .unwrap();
        let out_str = String::from_utf8(out).unwrap();
        assert!(out_str.contains("backend: sqlite"));
        assert!(out_str.contains("users: 1"));
        assert!(out_str.contains("tasks: 1"));
        assert!(out_str.contains("latest_server_seq: 0"));

        let invite_cli = ServerCli::try_parse_from([
            "opending-server",
            "admin",
            "invite",
            "create",
            "--uses",
            "3",
            "--expires",
            "24h",
        ])
        .unwrap();
        let TopLevelCommand::Admin(invite_args) = invite_cli.command.unwrap();
        let mut inv_out = Vec::new();
        run_admin_command(
            invite_args,
            &cfg,
            &mut Cursor::new(Vec::new()),
            &mut inv_out,
        )
        .await
        .unwrap();
        let inv_str = String::from_utf8(inv_out).unwrap();
        assert!(inv_str.contains("token: od_inv_"));
        assert!(inv_str.contains("max_uses: 3"));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn admin_invite_create_succeeds_once_on_register_and_rejects_second_use_and_expired() {
        let temp_dir =
            std::env::temp_dir().join(format!("opending-admin-invite-e2e-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("server.db");
        let db_url = format!("sqlite://{}?mode=rwc", db_path.display());

        let mut cfg = ServerConfig::with_database_url(&db_url).unwrap();
        cfg.signup_policy = crate::config::SignupPolicy::InviteOnly;

        // Bootstrap first admin user so subsequent registrations enforce InviteOnly.
        let repo = connect_repository(&cfg).await.unwrap();
        admin_create_user(
            repo.as_ref(),
            "owner@example.com",
            "Owner Admin",
            "OwnerStrongPass123!",
            UserRole::Admin,
        )
        .await
        .unwrap();

        // Run `admin invite create --uses 1 --expires 7d` via CLI dispatch (persists sibling SQLite store).
        let invite_cli = ServerCli::try_parse_from([
            "opending-server",
            "admin",
            "invite",
            "create",
            "--uses",
            "1",
            "--expires",
            "7d",
        ])
        .unwrap();
        let TopLevelCommand::Admin(invite_args) = invite_cli.command.unwrap();
        let mut inv_out = Vec::new();
        run_admin_command(
            invite_args,
            &cfg,
            &mut Cursor::new(Vec::new()),
            &mut inv_out,
        )
        .await
        .unwrap();
        let inv_str = String::from_utf8(inv_out).unwrap();
        let plaintext_token = inv_str
            .lines()
            .find_map(|line| line.trim().strip_prefix("token: "))
            .expect("CLI output must print plaintext invite token")
            .trim()
            .to_string();
        assert!(plaintext_token.starts_with(SIGNUP_INVITE_PREFIX));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sibling_path = temp_dir.join("server-admin-invites.db");
            assert!(sibling_path.exists());
            let mode = std::fs::metadata(&sibling_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Build HTTP app from the exact same ServerConfig (automatically discovers sibling invite store).
        let auth_cfg = AuthConfig::from_server_config(&cfg);
        let state = AppState::new(cfg.clone(), repo, auth_cfg, RealtimeHub::default()).unwrap();
        let app = build_app(state);

        // 1st registration with the CLI-created 1-use invite MUST succeed (201 Created).
        let first_reg = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/register")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "invitee1@example.com",
                    "password": "Invitee1Password123!",
                    "invite_token": plaintext_token
                })
                .to_string(),
            ))
            .unwrap();
        let first_resp = app.clone().oneshot(first_reg).await.unwrap();
        assert_eq!(first_resp.status(), StatusCode::CREATED);

        // 2nd registration reusing the exhausted 1-use invite MUST fail (403 Forbidden).
        let second_reg = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/register")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "invitee2@example.com",
                    "password": "Invitee2Password123!",
                    "invite_token": plaintext_token
                })
                .to_string(),
            ))
            .unwrap();
        let second_resp = app.clone().oneshot(second_reg).await.unwrap();
        assert_eq!(second_resp.status(), StatusCode::FORBIDDEN);

        // Expired invite persisted in the same store MUST also fail (403 Forbidden).
        let store = AdminInviteStore::from_server_config(&cfg);
        let past = Timestamp::from_millis(now_timestamp().as_millis() - 10_000);
        let expired =
            admin_create_and_persist_signup_invite(&store, 5, Duration::from_secs(1), None, past)
                .await
                .unwrap();
        let expired_reg = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/register")
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://localhost:8080")
            .body(Body::from(
                json!({
                    "email": "invitee3@example.com",
                    "password": "Invitee3Password123!",
                    "invite_token": expired.token
                })
                .to_string(),
            ))
            .unwrap();
        let expired_resp = app.oneshot(expired_reg).await.unwrap();
        assert_eq!(expired_resp.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
