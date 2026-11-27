//! External reference boundary decoupling core tasks from third-party integrations.

use serde::{Deserialize, Serialize};

use crate::model::ids::{ExternalRefId, TaskId, Timestamp};

/// Synchronization boundary for an [`ExternalRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalSyncMode {
    /// Link-only reference (default); no remote mutation.
    #[default]
    LinkOnly,
    /// Opt-in bidirectional completion synchronization.
    TwoWayComplete,
}

/// Typed link connecting an OpenDing [`crate::model::Task`] to an external system
/// (issue tracker, email thread, etc.) without embedding third-party schemas in core tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalRef {
    /// Unique external reference identifier.
    pub id: ExternalRefId,
    /// Linked OpenDing task identifier.
    pub task_id: TaskId,
    /// Provider identifier (e.g., `"github"`, `"jira"`, `"linear"`, `"email"`).
    pub provider: String,
    /// Provider-specific external entity identifier.
    pub external_id: String,
    /// Canonical web URL for the external artifact.
    pub external_url: String,
    /// Last observed remote status label, if known.
    pub remote_status: Option<String>,
    /// Sync mode (`LinkOnly` or `TwoWayComplete`).
    pub sync_mode: ExternalSyncMode,
    /// Timestamp of last successful sync with the remote provider.
    pub last_synced_at: Option<Timestamp>,
}
