//! Heading domain entity.

use serde::{Deserialize, Serialize};

use crate::model::ids::{HeadingId, ProjectId, Timestamp};

/// A named section within a [`crate::model::Project`] that groups its tasks.
///
/// Headings do not nest and are not independent tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heading {
    /// Unique heading identifier.
    pub id: HeadingId,
    /// Owning project identifier.
    pub project_id: ProjectId,
    /// Section title.
    pub title: String,
    /// Optional archive timestamp when the heading has been archived.
    pub archived_at: Option<Timestamp>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
