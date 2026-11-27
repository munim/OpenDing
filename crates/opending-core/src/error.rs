//! Error types for `opending-core`.

use thiserror::Error;

/// Domain, validation, authorization, and storage errors in `opending-core`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    /// Invalid Gregorian calendar date.
    #[error("invalid calendar date: {year:04}-{month:02}-{day:02}")]
    InvalidDate {
        /// Calendar year.
        year: i32,
        /// Calendar month (`1..=12`).
        month: u8,
        /// Calendar day of month (`1..=31`).
        day: u8,
    },

    /// Malformed ISO `YYYY-MM-DD` date string.
    #[error("invalid ISO date format (expected YYYY-MM-DD): {0}")]
    InvalidDateFormat(String),

    /// Invalid local wall-clock time.
    #[error("invalid local wall time: {hour:02}:{minute:02}")]
    InvalidTime {
        /// Hour (`0..=23`).
        hour: u8,
        /// Minute (`0..=59`).
        minute: u8,
    },

    /// Malformed `HH:MM` wall-clock time string.
    #[error("invalid wall time format (expected HH:MM): {0}")]
    InvalidTimeFormat(String),

    /// Invalid IANA timezone identifier.
    #[error("invalid IANA timezone: {0}")]
    InvalidTimezone(String),

    /// Invalid UUID identifier string.
    #[error("invalid identifier: {0}")]
    InvalidId(String),

    /// Generic invalid domain input.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Disallowed state transition (for example, purging an item that is not trashed).
    #[error("invalid state transition: {0}")]
    InvalidTransition(String),

    /// Actor lacks permission or capability to execute an action.
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// Referenced domain entity was not found.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity type label.
        entity: &'static str,
        /// Stringified entity identifier.
        id: String,
    },

    /// Persistence layer failure.
    #[error("storage error: {0}")]
    Storage(String),

    /// Serialization or deserialization failure.
    #[error("serialization error: {0}")]
    Serialization(String),
}

impl From<serde_json::Error> for DomainError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err.to_string())
    }
}
