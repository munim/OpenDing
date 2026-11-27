//! Shared pure-Rust domain and sync core for OpenDing.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned by `opending-core` operations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Placeholder error variant for invalid input during bootstrap.
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

/// Basic runtime metadata exposed by `opending-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreInfo {
    /// Crate version string.
    pub version: String,
}

/// Returns the crate version of `opending-core`.
#[must_use]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns structured crate metadata for `opending-core`.
#[must_use]
pub fn info() -> CoreInfo {
    CoreInfo {
        version: version().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{CoreError, info, version};

    #[test]
    fn version_is_non_empty() {
        assert!(!version().is_empty());
        assert_eq!(info().version, version());
    }

    #[test]
    fn error_displays_message() {
        let err = CoreError::InvalidInput("empty title".to_string());
        assert_eq!(err.to_string(), "invalid input: empty title");
    }
}
