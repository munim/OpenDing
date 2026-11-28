//! CLI subcommands for `opending-server backup now|verify|restore`.

use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use crate::backup::BackupError;
use crate::backup::config::{BACKUP_ENCRYPTION_KEY_ENV, BackupConfig};
use crate::backup::crypto::BackupCipher;
use crate::backup::scheduler::{BackupMetrics, BackupService};
use crate::backup::sqlite_hot::{restore_backup_file, verify_backup_file};
use crate::config::{DatabaseBackend, ServerConfig, sqlite_file_path};

/// Usage text displayed for `opending-server backup --help` or invalid invocations.
pub const BACKUP_CLI_USAGE: &str = "\
Usage:
  opending-server backup now
  opending-server backup verify <file>
  opending-server backup restore <file> --target <db_path>";

/// Errors returned while parsing or executing backup CLI subcommands.
#[derive(Debug, Error)]
pub enum BackupCliError {
    /// Invalid CLI arguments.
    #[error("{0}\n\n{BACKUP_CLI_USAGE}")]
    InvalidArgs(String),
    /// Server configuration error.
    #[error("server configuration error: {0}")]
    ServerConfig(#[from] crate::config::ConfigError),
    /// Backup engine error.
    #[error("{0}")]
    Backup(#[from] BackupError),
}

/// Parsed `opending-server backup ...` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupCliCommand {
    /// Display usage help.
    Help,
    /// Run an immediate hot backup + verify + upload + retention prune.
    Now,
    /// Decrypt (if encrypted), decompress, and run `PRAGMA integrity_check` on a backup file.
    Verify {
        /// Path to the backup artifact to verify.
        file: PathBuf,
    },
    /// Verify a backup artifact and atomically restore it to `target`.
    Restore {
        /// Path to the backup artifact to restore from.
        file: PathBuf,
        /// Target SQLite database file path.
        target: PathBuf,
    },
}

/// Parses arguments following the `backup` subcommand token.
pub fn parse_backup_args(args: &[String]) -> Result<BackupCliCommand, BackupCliError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(BackupCliError::InvalidArgs(
            "missing backup subcommand (expected: now, verify, restore)".to_string(),
        ));
    };

    match sub {
        "-h" | "--help" | "help" => Ok(BackupCliCommand::Help),
        "now" => {
            if args.len() > 1 {
                return Err(BackupCliError::InvalidArgs(format!(
                    "unexpected extra argument '{}' for 'backup now'",
                    args[1]
                )));
            }
            Ok(BackupCliCommand::Now)
        }
        "verify" => {
            if args.len() != 2 {
                return Err(BackupCliError::InvalidArgs(
                    "'backup verify' requires exactly one <file> argument".to_string(),
                ));
            }
            Ok(BackupCliCommand::Verify {
                file: PathBuf::from(&args[1]),
            })
        }
        "restore" => {
            let mut file: Option<PathBuf> = None;
            let mut target: Option<PathBuf> = None;
            let mut idx = 1;
            while idx < args.len() {
                let arg = args[idx].as_str();
                if arg == "--target" || arg == "-t" {
                    let Some(val) = args.get(idx + 1) else {
                        return Err(BackupCliError::InvalidArgs(format!(
                            "missing value for {arg}"
                        )));
                    };
                    target = Some(PathBuf::from(val));
                    idx += 2;
                } else if let Some(val) = arg.strip_prefix("--target=") {
                    if val.is_empty() {
                        return Err(BackupCliError::InvalidArgs(
                            "--target= value must not be empty".to_string(),
                        ));
                    }
                    target = Some(PathBuf::from(val));
                    idx += 1;
                } else if arg.starts_with('-') {
                    return Err(BackupCliError::InvalidArgs(format!(
                        "unknown flag '{arg}' for 'backup restore'"
                    )));
                } else if file.is_none() {
                    file = Some(PathBuf::from(arg));
                    idx += 1;
                } else {
                    return Err(BackupCliError::InvalidArgs(format!(
                        "unexpected positional argument '{arg}' for 'backup restore'"
                    )));
                }
            }

            let file = file.ok_or_else(|| {
                BackupCliError::InvalidArgs(
                    "'backup restore' requires a <file> argument".to_string(),
                )
            })?;
            let target = target.ok_or_else(|| {
                BackupCliError::InvalidArgs(
                    "'backup restore' requires --target <db_path>".to_string(),
                )
            })?;

            Ok(BackupCliCommand::Restore { file, target })
        }
        other => Err(BackupCliError::InvalidArgs(format!(
            "unknown backup subcommand '{other}'"
        ))),
    }
}

/// Parses and executes `opending-server backup <args...>` using process environment configuration,
/// printing human-readable results to stdout.
pub async fn run_from_args(args: &[String]) -> Result<(), BackupCliError> {
    let command = parse_backup_args(args)?;
    let output = execute_backup_command(command).await?;
    println!("{output}");
    Ok(())
}

/// Executes a parsed [`BackupCliCommand`] and returns its formatted human-readable output line(s).
pub async fn execute_backup_command(command: BackupCliCommand) -> Result<String, BackupCliError> {
    match command {
        BackupCliCommand::Help => Ok(BACKUP_CLI_USAGE.to_string()),
        BackupCliCommand::Now => {
            let server_config = ServerConfig::from_env()?;
            let backup_config = BackupConfig::from_env().map_err(BackupError::from)?;
            let source_db_path = resolve_sqlite_source_path(&server_config)?;

            let service = BackupService::from_config(
                source_db_path,
                backup_config,
                Arc::new(BackupMetrics::new()),
            )?;
            let report = service.run_backup_once().await?;
            let total_pruned: usize = report
                .retention_reports
                .iter()
                .map(|(_, r)| r.deleted.len())
                .sum();
            Ok(format!(
                "OK backup={} size={} uncompressed={} encrypted={} sha256={} sinks={} pruned={}",
                report.filename,
                report.size_bytes,
                report.uncompressed_size_bytes,
                report.encrypted,
                report.sha256,
                report.uploaded_sinks.join(","),
                total_pruned,
            ))
        }
        BackupCliCommand::Verify { file } => {
            let cipher = load_optional_cipher_from_env()?;
            let info = verify_backup_file(&file, cipher.as_ref()).await?;
            Ok(format!(
                "OK file={} size={} uncompressed={} encrypted={} sha256={}",
                file.display(),
                info.artifact_size_bytes,
                info.uncompressed_size_bytes,
                info.encrypted,
                info.sha256,
            ))
        }
        BackupCliCommand::Restore { file, target } => {
            let cipher = load_optional_cipher_from_env()?;
            let info = restore_backup_file(&file, &target, cipher.as_ref()).await?;
            Ok(format!(
                "RESTORED file={} target={} size={} uncompressed={} encrypted={} sha256={}",
                file.display(),
                target.display(),
                info.artifact_size_bytes,
                info.uncompressed_size_bytes,
                info.encrypted,
                info.sha256,
            ))
        }
    }
}

/// Resolves a file-backed SQLite database path from [`ServerConfig`], rejecting Postgres or `:memory:`.
pub fn resolve_sqlite_source_path(server_config: &ServerConfig) -> Result<PathBuf, BackupError> {
    if server_config.database_backend != DatabaseBackend::Sqlite {
        return Err(BackupError::UnsupportedDatabase(format!(
            "database backend {:?} is not SQLite (use pg_dump for PostgreSQL)",
            server_config.database_backend
        )));
    }
    sqlite_file_path(&server_config.database_url).ok_or_else(|| {
        BackupError::UnsupportedDatabase(
            "in-memory SQLite databases cannot be backed up via VACUUM INTO".to_string(),
        )
    })
}

fn load_optional_cipher_from_env() -> Result<Option<BackupCipher>, BackupError> {
    use zeroize::Zeroize;

    match std::env::var(BACKUP_ENCRYPTION_KEY_ENV) {
        Ok(mut raw) => {
            let trimmed = raw.trim();
            let res = if trimmed.is_empty() {
                Ok(None)
            } else {
                BackupCipher::from_secret_key(trimmed.as_bytes())
                    .map(Some)
                    .map_err(BackupError::from)
            };
            raw.zeroize();
            res
        }
        Err(_) => Ok(None),
    }
}
