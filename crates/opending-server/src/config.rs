//! Server configuration and database driver selection.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default zero-config SQLite database URL.
pub const DEFAULT_DATABASE_URL: &str = "sqlite://./data/opending.db?mode=rwc";
/// Default HTTP bind address.
pub const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8080";
/// Default externally visible base URL.
pub const DEFAULT_PUBLIC_URL: &str = "http://localhost:8080";
/// Default number of concurrent SQLite reader connections.
pub const DEFAULT_SQLITE_READER_CONNECTIONS: u32 = 4;
/// Default maximum PostgreSQL pool connections.
pub const DEFAULT_POSTGRES_MAX_CONNECTIONS: u32 = 16;

/// Configuration parsing or filesystem initialization error.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Unsupported database URL scheme.
    #[error("unsupported database URL scheme in '{0}'; expected sqlite:// or postgres://")]
    UnsupportedDatabaseScheme(String),
    /// Invalid environment variable value.
    #[error("invalid value for {key}: {message}")]
    InvalidValue {
        /// Environment variable name.
        key: &'static str,
        /// Human-readable validation message.
        message: String,
    },
    /// Failed to create SQLite parent directory.
    #[error("failed to create SQLite data directory '{}': {source}", path.display())]
    CreateDataDir {
        /// Directory path that could not be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

/// Supported database engines selected automatically from `OPENDING_DATABASE_URL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseBackend {
    /// Embedded SQLite with WAL mode (zero-config default).
    Sqlite,
    /// Optional PostgreSQL backend.
    Postgres,
}

impl DatabaseBackend {
    /// Detects the storage backend from a database URL scheme.
    pub fn from_url(url: &str) -> Result<Self, ConfigError> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("sqlite://") || lower.starts_with("sqlite:") {
            Ok(Self::Sqlite)
        } else if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
            Ok(Self::Postgres)
        } else {
            Err(ConfigError::UnsupportedDatabaseScheme(trimmed.to_string()))
        }
    }
}

/// Self-hosted account registration policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignupPolicy {
    /// Anyone can register a new account.
    #[default]
    Open,
    /// Only users with a valid invite can register.
    InviteOnly,
    /// Public self-registration is disabled.
    Closed,
}

impl FromStr for SignupPolicy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Ok(Self::Open),
            "invite_only" | "invite-only" | "invite" => Ok(Self::InviteOnly),
            "closed" | "disabled" => Ok(Self::Closed),
            other => Err(format!(
                "expected 'open', 'invite_only', or 'closed', got '{other}'"
            )),
        }
    }
}

/// Runtime configuration for `opending-server`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Database connection URL (`sqlite://...` or `postgres://...`).
    pub database_url: String,
    /// Automatically detected database backend.
    pub database_backend: DatabaseBackend,
    /// Socket address to bind the HTTP server to.
    pub bind_addr: SocketAddr,
    /// Publicly reachable base URL used in invites, feeds, and OIDC callbacks.
    pub public_url: String,
    /// Account signup policy.
    pub signup_policy: SignupPolicy,
    /// Optional explicit CORS allowed origins (empty = same-origin / server default).
    pub cors_allowed_origins: Vec<String>,
    /// Concurrent reader pool size for file-backed SQLite (clamped `1..=16`).
    pub sqlite_reader_connections: u32,
    /// Maximum connection pool size for PostgreSQL (clamped `1..=128`).
    pub postgres_max_connections: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            database_url: DEFAULT_DATABASE_URL.to_string(),
            database_backend: DatabaseBackend::Sqlite,
            bind_addr: DEFAULT_BIND_ADDR
                .parse()
                .expect("DEFAULT_BIND_ADDR must be a valid SocketAddr"),
            public_url: DEFAULT_PUBLIC_URL.to_string(),
            signup_policy: SignupPolicy::Open,
            cors_allowed_origins: Vec::new(),
            sqlite_reader_connections: DEFAULT_SQLITE_READER_CONNECTIONS,
            postgres_max_connections: DEFAULT_POSTGRES_MAX_CONNECTIONS,
        }
    }
}

impl ServerConfig {
    /// Loads server configuration from process environment variables with self-hosted defaults.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Loads server configuration using a custom key lookup closure (useful for deterministic tests).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let database_url = lookup("OPENDING_DATABASE_URL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DATABASE_URL.to_string());
        let database_backend = DatabaseBackend::from_url(&database_url)?;

        let bind_addr = if let Some(raw) =
            lookup("OPENDING_BIND_ADDR").filter(|v| !v.trim().is_empty())
        {
            raw.trim()
                .parse::<SocketAddr>()
                .map_err(|err| ConfigError::InvalidValue {
                    key: "OPENDING_BIND_ADDR",
                    message: err.to_string(),
                })?
        } else {
            let host = lookup("OPENDING_HOST")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "0.0.0.0".to_string());
            let port_str = lookup("OPENDING_PORT")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "8080".to_string());
            let port = port_str
                .trim()
                .parse::<u16>()
                .map_err(|err| ConfigError::InvalidValue {
                    key: "OPENDING_PORT",
                    message: err.to_string(),
                })?;
            format!("{host}:{port}")
                .parse::<SocketAddr>()
                .map_err(|err| ConfigError::InvalidValue {
                    key: "OPENDING_HOST",
                    message: err.to_string(),
                })?
        };

        let public_url = lookup("OPENDING_PUBLIC_URL")
            .filter(|v| !v.trim().is_empty())
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .unwrap_or_else(|| DEFAULT_PUBLIC_URL.to_string());

        let signup_policy = match lookup("OPENDING_SIGNUP_POLICY").filter(|v| !v.trim().is_empty())
        {
            Some(raw) => {
                raw.parse::<SignupPolicy>()
                    .map_err(|message| ConfigError::InvalidValue {
                        key: "OPENDING_SIGNUP_POLICY",
                        message,
                    })?
            }
            None => SignupPolicy::default(),
        };

        let cors_allowed_origins = lookup("OPENDING_CORS_ORIGINS")
            .map(|raw| {
                raw.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let sqlite_reader_connections =
            match lookup("OPENDING_SQLITE_READER_CONNECTIONS").filter(|v| !v.trim().is_empty()) {
                Some(raw) => {
                    let parsed =
                        raw.trim()
                            .parse::<u32>()
                            .map_err(|err| ConfigError::InvalidValue {
                                key: "OPENDING_SQLITE_READER_CONNECTIONS",
                                message: err.to_string(),
                            })?;
                    if parsed == 0 {
                        return Err(ConfigError::InvalidValue {
                            key: "OPENDING_SQLITE_READER_CONNECTIONS",
                            message: "must be >= 1".to_string(),
                        });
                    }
                    parsed.clamp(1, 16)
                }
                None => DEFAULT_SQLITE_READER_CONNECTIONS,
            };

        let postgres_max_connections =
            match lookup("OPENDING_PG_MAX_CONNECTIONS").filter(|v| !v.trim().is_empty()) {
                Some(raw) => {
                    let parsed =
                        raw.trim()
                            .parse::<u32>()
                            .map_err(|err| ConfigError::InvalidValue {
                                key: "OPENDING_PG_MAX_CONNECTIONS",
                                message: err.to_string(),
                            })?;
                    if parsed == 0 {
                        return Err(ConfigError::InvalidValue {
                            key: "OPENDING_PG_MAX_CONNECTIONS",
                            message: "must be >= 1".to_string(),
                        });
                    }
                    parsed.clamp(1, 128)
                }
                None => DEFAULT_POSTGRES_MAX_CONNECTIONS,
            };

        Ok(Self {
            database_url,
            database_backend,
            bind_addr,
            public_url,
            signup_policy,
            cors_allowed_origins,
            sqlite_reader_connections,
            postgres_max_connections,
        })
    }

    /// Creates a config targeting a specific database URL with default server settings.
    pub fn with_database_url(database_url: impl Into<String>) -> Result<Self, ConfigError> {
        let database_url = database_url.into();
        let database_backend = DatabaseBackend::from_url(&database_url)?;
        Ok(Self {
            database_url,
            database_backend,
            ..Self::default()
        })
    }
}

/// Returns `true` when a SQLite URL targets an in-memory database.
#[must_use]
pub fn is_sqlite_in_memory(url: &str) -> bool {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("sqlite://")
        .or_else(|| trimmed.strip_prefix("sqlite:"))
        .unwrap_or(trimmed);

    let (path_part, query_part) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };

    if path_part.is_empty() || path_part == ":memory:" || path_part.starts_with("file::memory:") {
        return true;
    }

    query_part.is_some_and(|q| {
        q.split('&')
            .any(|pair| pair.eq_ignore_ascii_case("mode=memory"))
    })
}

/// Extracts the filesystem path from a file-backed SQLite URL, or `None` for in-memory URLs.
#[must_use]
pub fn sqlite_file_path(url: &str) -> Option<PathBuf> {
    if is_sqlite_in_memory(url) {
        return None;
    }
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("sqlite://")
        .or_else(|| trimmed.strip_prefix("sqlite:"))?;
    let path_without_query = rest.split('?').next().unwrap_or(rest);
    let path_without_fragment = path_without_query
        .split('#')
        .next()
        .unwrap_or(path_without_query);
    if path_without_fragment.is_empty() {
        return None;
    }
    Some(PathBuf::from(path_without_fragment))
}

/// Ensures the parent directory of a file-backed SQLite database URL exists on disk.
///
/// Returns the created/verified parent directory path, or `None` for in-memory or bare-filename URLs.
pub fn ensure_sqlite_parent_dir(url: &str) -> Result<Option<PathBuf>, ConfigError> {
    let Some(file_path) = sqlite_file_path(url) else {
        return Ok(None);
    };
    let Some(parent) = file_path.parent() else {
        return Ok(None);
    };
    if parent.as_os_str().is_empty() || parent == Path::new(".") {
        return Ok(None);
    }
    if !parent.exists() {
        std::fs::create_dir_all(parent).map_err(|source| ConfigError::CreateDataDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    Ok(Some(parent.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_select_sqlite_and_sensible_settings() {
        let cfg = ServerConfig::from_lookup(|_| None).expect("default config should succeed");
        assert_eq!(cfg.database_url, DEFAULT_DATABASE_URL);
        assert_eq!(cfg.database_backend, DatabaseBackend::Sqlite);
        assert_eq!(cfg.bind_addr, "0.0.0.0:8080".parse::<SocketAddr>().unwrap());
        assert_eq!(cfg.signup_policy, SignupPolicy::Open);
        assert_eq!(cfg.public_url, DEFAULT_PUBLIC_URL);
        assert_eq!(cfg.sqlite_reader_connections, 4);
    }

    #[test]
    fn detects_sqlite_and_postgres_schemes() {
        assert_eq!(
            DatabaseBackend::from_url("sqlite://./data/opending.db?mode=rwc").unwrap(),
            DatabaseBackend::Sqlite
        );
        assert_eq!(
            DatabaseBackend::from_url("sqlite::memory:").unwrap(),
            DatabaseBackend::Sqlite
        );
        assert_eq!(
            DatabaseBackend::from_url("postgres://user:pass@localhost/opending").unwrap(),
            DatabaseBackend::Postgres
        );
        assert_eq!(
            DatabaseBackend::from_url("postgresql://localhost:5432/opending").unwrap(),
            DatabaseBackend::Postgres
        );
        assert!(DatabaseBackend::from_url("mysql://localhost/opending").is_err());
    }

    #[test]
    fn extracts_sqlite_paths_and_memory_flags() {
        assert!(is_sqlite_in_memory("sqlite::memory:"));
        assert!(is_sqlite_in_memory("sqlite://:memory:"));
        assert!(is_sqlite_in_memory(
            "sqlite://file:memdb?mode=memory&cache=shared"
        ));
        assert!(!is_sqlite_in_memory("sqlite://./data/opending.db?mode=rwc"));
        assert_eq!(
            sqlite_file_path("sqlite://./data/opending.db?mode=rwc"),
            Some(PathBuf::from("./data/opending.db"))
        );
        assert_eq!(
            sqlite_file_path("sqlite:///var/lib/opending/db.sqlite"),
            Some(PathBuf::from("/var/lib/opending/db.sqlite"))
        );
        assert_eq!(sqlite_file_path("sqlite::memory:"), None);
    }

    #[test]
    fn parses_custom_env_values() {
        let cfg = ServerConfig::from_lookup(|key| match key {
            "OPENDING_DATABASE_URL" => Some("postgres://localhost/opending".to_string()),
            "OPENDING_HOST" => Some("127.0.0.1".to_string()),
            "OPENDING_PORT" => Some("9090".to_string()),
            "OPENDING_SIGNUP_POLICY" => Some("invite_only".to_string()),
            "OPENDING_PUBLIC_URL" => Some("https://tasks.example.com/".to_string()),
            "OPENDING_CORS_ORIGINS" => {
                Some("https://app.example.com, https://mobile.example.com".to_string())
            }
            "OPENDING_SQLITE_READER_CONNECTIONS" => Some("8".to_string()),
            _ => None,
        })
        .expect("custom config should parse");

        assert_eq!(cfg.database_backend, DatabaseBackend::Postgres);
        assert_eq!(
            cfg.bind_addr,
            "127.0.0.1:9090".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(cfg.signup_policy, SignupPolicy::InviteOnly);
        assert_eq!(cfg.public_url, "https://tasks.example.com");
        assert_eq!(
            cfg.cors_allowed_origins,
            vec![
                "https://app.example.com".to_string(),
                "https://mobile.example.com".to_string()
            ]
        );
        assert_eq!(cfg.sqlite_reader_connections, 8);
    }
}
