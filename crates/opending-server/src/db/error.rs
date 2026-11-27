//! Database error types and SQLx error normalization.

use thiserror::Error;

/// Unified storage layer error returned across SQLite and PostgreSQL adapters.
#[derive(Debug, Error)]
pub enum DbError {
    /// Requested record was not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Uniqueness or state conflict (e.g. duplicate email, username, or token hash).
    #[error("conflict: {0}")]
    Conflict(String),
    /// Invalid caller input or foreign-key / check constraint violation.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Embedded schema migration failure.
    #[error("migration failed: {0}")]
    Migration(String),
    /// General query execution or row decoding error.
    #[error("query failed: {0}")]
    Query(String),
    /// Connection establishment or pool error.
    #[error("connection failed: {0}")]
    Connection(String),
}

/// Convenience result alias for repository operations.
pub type DbResult<T> = Result<T, DbError>;

impl From<sqlx::migrate::MigrateError> for DbError {
    fn from(err: sqlx::migrate::MigrateError) -> Self {
        Self::Migration(err.to_string())
    }
}

impl From<sqlx::Error> for DbError {
    fn from(err: sqlx::Error) -> Self {
        match err {
            sqlx::Error::RowNotFound => Self::NotFound("record not found".to_string()),
            sqlx::Error::Database(db_err) => {
                if db_err.is_unique_violation() {
                    return Self::Conflict(db_err.message().to_string());
                }
                if db_err.is_foreign_key_violation() || db_err.is_check_violation() {
                    return Self::InvalidInput(db_err.message().to_string());
                }
                Self::Query(db_err.message().to_string())
            }
            sqlx::Error::Configuration(msg) => Self::Connection(msg.to_string()),
            sqlx::Error::Io(io_err) => Self::Connection(io_err.to_string()),
            sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => {
                Self::Connection(err.to_string())
            }
            other => Self::Query(other.to_string()),
        }
    }
}
