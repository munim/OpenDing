//! Portable backup format (`opending-backup-v1`), multi-source importers
//! (Things 3 JSON/SQLite rows, Todoist JSON/CSV, Markdown), and clean Markdown
//! tree exporter.
//!
//! Pure Rust with zero native dependencies so `opending-wasm` stays compact.

pub mod markdown;
pub mod portable;
pub mod things3;
pub mod todoist;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::action::DomainAction;
use crate::calendar::CalendarDate;
use crate::model::{Snapshot, Timestamp, UserId};

pub use markdown::{export_markdown_tree, parse_markdown};
pub use portable::{
    OPENDING_IMPORT_REMAP_NAMESPACE, PORTABLE_BACKUP_FORMAT, PORTABLE_BACKUP_SCHEMA_VERSION,
    PortableBackupV1,
};
pub use things3::{
    TMAreaRow, TMAreaTagRow, TMChecklistItemRow, TMTagRow, TMTaskRow, TMTaskTagRow,
    Things3DateValue, Things3RawDump, import_things3_dump, import_things3_json,
    parse_things3_date_value,
};
pub use todoist::{import_todoist_csv, import_todoist_json, parse_rfc4180_csv};

/// Supported import payload formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    /// Lossless OpenDing portable backup (`opending-backup-v1`).
    OpendingJson,
    /// Things 3 JSON export or serialized `Things3RawDump`.
    Things3Json,
    /// Todoist JSON export (Sync API or REST API shape).
    TodoistJson,
    /// Todoist RFC-4180 CSV export.
    TodoistCsv,
    /// Indented Markdown checklist / heading tree.
    Markdown,
}

/// Conflict-handling strategy when importing data into a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    /// Deterministically remap entity UUIDs so imported items never collide with existing data.
    #[default]
    Merge,
    /// Preserve source UUIDs (for clean restores or atomic replacement of existing IDs).
    Replace,
}

/// Dry-run summary returned by all importers prior to committing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    /// Number of Areas to import.
    pub areas: usize,
    /// Number of Projects to import.
    pub projects: usize,
    /// Number of Project Headings to import.
    pub headings: usize,
    /// Number of Tasks to import.
    pub tasks: usize,
    /// Number of Checklist Items to import.
    pub checklist_items: usize,
    /// Number of Tags to import.
    pub tags: usize,
    /// Number of Reminders to import.
    #[serde(default)]
    pub reminders: usize,
    /// Number of Repeat Templates to import.
    #[serde(default)]
    pub repeat_templates: usize,
    /// Number of source records intentionally skipped (e.g., trashed or unsupported rows).
    pub skipped: usize,
    /// Non-fatal human-readable warnings surfaced during dry-run preview.
    pub warnings: Vec<String>,
}

/// Complete dry-run preview plus ordered [`DomainAction`] batch ready for execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPlan {
    /// Dry-run counts and warnings.
    pub preview: ImportPreview,
    /// Dependency-ordered domain mutations to apply atomically.
    pub actions: Vec<DomainAction>,
}

/// Execution context for deterministic import planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportContext {
    /// Authenticated importing user ID (owns personal plans & created entities).
    pub user_id: UserId,
    /// Reference timestamp in UTC epoch milliseconds.
    pub now: Timestamp,
    /// Reference local/UTC calendar date used for relative dates & Today evening intent.
    pub today: CalendarDate,
    /// Merge (UUID remapping) vs Replace mode.
    pub mode: ImportMode,
    /// Seed mixed into UUIDv5 generation for deterministic conflict-safe remapping.
    pub merge_seed: Uuid,
}

impl ImportContext {
    /// Constructs a new [`ImportContext`] with a fresh UUIDv7 merge seed.
    #[must_use]
    pub fn new(user_id: UserId, now: Timestamp, today: CalendarDate, mode: ImportMode) -> Self {
        Self {
            user_id,
            now,
            today,
            mode,
            merge_seed: Uuid::now_v7(),
        }
    }

    /// Overrides the merge seed for deterministic, reproducible UUID remapping.
    #[must_use]
    pub const fn with_merge_seed(mut self, merge_seed: Uuid) -> Self {
        self.merge_seed = merge_seed;
        self
    }
}

/// Structured errors returned when validating or parsing an import payload.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Input payload was empty or whitespace-only.
    #[error("import payload is empty")]
    EmptyInput,
    /// Input JSON could not be parsed.
    #[error("invalid JSON payload: {0}")]
    InvalidJson(String),
    /// Input format header did not match the expected format tag.
    #[error("unsupported format '{actual}', expected '{expected}'")]
    InvalidFormat {
        /// Expected format identifier.
        expected: &'static str,
        /// Actual format identifier found in the payload.
        actual: String,
    },
    /// Backup `schema_version` is not supported by this build.
    #[error("unsupported schema_version {0}, expected {PORTABLE_BACKUP_SCHEMA_VERSION}")]
    UnsupportedSchemaVersion(u32),
    /// Semantic or referential integrity violation inside the payload.
    #[error("validation error: {0}")]
    Validation(String),
    /// Malformed RFC-4180 CSV payload or missing required headers.
    #[error("invalid CSV payload: {0}")]
    InvalidCsv(String),
    /// Malformed or empty Markdown payload.
    #[error("invalid Markdown payload: {0}")]
    InvalidMarkdown(String),
}

/// Converts Unix epoch seconds (UTC) into a Gregorian [`CalendarDate`].
#[must_use]
pub fn calendar_date_from_unix_secs(unix_secs: i64) -> Option<CalendarDate> {
    let days = i32::try_from(unix_secs.div_euclid(86_400)).ok()?;
    CalendarDate::new(1970, 1, 1).ok()?.add_days(days).ok()
}

/// Converts a UTC epoch-millisecond [`Timestamp`] into its UTC [`CalendarDate`].
#[must_use]
pub fn utc_date_from_timestamp(ts: Timestamp) -> CalendarDate {
    let secs = ts.as_millis().div_euclid(1_000);
    calendar_date_from_unix_secs(secs)
        .unwrap_or_else(|| CalendarDate::new(1970, 1, 1).expect("epoch date is valid"))
}

/// Parses and validates `content` in `format`, producing both an [`ImportPreview`]
/// and a dependency-ordered batch of [`DomainAction`]s.
pub fn plan_import(
    format: ImportFormat,
    content: &str,
    ctx: &ImportContext,
) -> Result<ImportPlan, ImportError> {
    plan_import_with_existing(format, content, ctx, None)
}

/// Same as [`plan_import`], optionally inspecting `existing` workspace state so
/// `ImportMode::Replace` can emit updates for already-existing entity IDs and
/// soft-trash removed tasks cleanly through [`DomainAction`]s.
pub fn plan_import_with_existing(
    format: ImportFormat,
    content: &str,
    ctx: &ImportContext,
    existing: Option<&Snapshot>,
) -> Result<ImportPlan, ImportError> {
    if content.trim().is_empty() {
        return Err(ImportError::EmptyInput);
    }

    match format {
        ImportFormat::OpendingJson => {
            let backup = PortableBackupV1::from_json_str(content)?;
            backup.to_import_plan(ctx, existing)
        }
        ImportFormat::Things3Json => import_things3_json(content, ctx),
        ImportFormat::TodoistJson => import_todoist_json(content, ctx),
        ImportFormat::TodoistCsv => import_todoist_csv(content, ctx),
        ImportFormat::Markdown => parse_markdown(content, ctx),
    }
}

/// Computes a dry-run [`ImportPreview`] without mutating any state.
pub fn preview_import(
    format: ImportFormat,
    content: &str,
    ctx: &ImportContext,
) -> Result<ImportPreview, ImportError> {
    Ok(plan_import(format, content, ctx)?.preview)
}

/// Best-effort format detection from an optional filename and payload text.
#[must_use]
pub fn detect_format(filename: Option<&str>, content: &str) -> ImportFormat {
    let ext = filename
        .and_then(|name| name.rsplit('.').next())
        .map(str::to_ascii_lowercase);
    let trimmed = content.trim_start_matches('\u{feff}').trim_start();

    if ext.as_deref() == Some("csv") {
        return ImportFormat::TodoistCsv;
    }
    if matches!(ext.as_deref(), Some("md" | "markdown" | "txt")) {
        return ImportFormat::Markdown;
    }

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(obj) = value.as_object() {
                if obj.get("format").and_then(serde_json::Value::as_str)
                    == Some(PORTABLE_BACKUP_FORMAT)
                    || (obj.contains_key("user_task_plans") && obj.contains_key("tasks"))
                {
                    return ImportFormat::OpendingJson;
                }
                if obj.contains_key("tm_tasks")
                    || obj.contains_key("TMTask")
                    || obj.contains_key("tm_areas")
                {
                    return ImportFormat::Things3Json;
                }
                if obj.contains_key("items")
                    || obj.contains_key("sections")
                    || obj.contains_key("labels")
                {
                    return ImportFormat::TodoistJson;
                }
                if obj.contains_key("areas") || obj.contains_key("projects") {
                    // Distinguish Things 3 JSON export from Todoist JSON export.
                    if obj.contains_key("areas") {
                        return ImportFormat::Things3Json;
                    }
                    return ImportFormat::TodoistJson;
                }
            } else if let Some(arr) = value.as_array()
                && let Some(first) = arr.first().and_then(serde_json::Value::as_object)
            {
                if first.contains_key("attributes") && first.contains_key("type") {
                    return ImportFormat::Things3Json;
                }
                if first.contains_key("content") || first.contains_key("project_id") {
                    return ImportFormat::TodoistJson;
                }
            }
        }
        return ImportFormat::OpendingJson;
    }

    let first_line = trimmed.lines().next().unwrap_or_default();
    if first_line.to_ascii_uppercase().starts_with("TYPE,CONTENT") {
        return ImportFormat::TodoistCsv;
    }

    ImportFormat::Markdown
}
