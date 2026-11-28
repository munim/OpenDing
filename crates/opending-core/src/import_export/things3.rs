//! Pure-Rust Things 3 importer accepting either normalized SQLite rows
//! ([`Things3RawDump`]) or Things 3 JSON exports (structured or URL-scheme JSON).
//!
//! Maps Areas, Projects, Headings, Tasks, Checklist Items, hierarchical Tags,
//! Start dates (Things 3 bit-packed ints, Core Data timestamps, Unix timestamps,
//! and ISO strings), Deadlines, Evening intent, Someday, Completed/Canceled/Logbook,
//! and Notes into dependency-ordered [`DomainAction`] batches.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::action::{DomainAction, FieldPatch};
use crate::calendar::CalendarDate;
use crate::import_export::{
    ImportContext, ImportError, ImportMode, ImportPlan, ImportPreview, calendar_date_from_unix_secs,
};
use crate::model::{
    AreaId, ChecklistItemId, HeadingId, PlanningBucket, ProcessingState, ProjectId, TagId, TaskId,
    TaskParent,
};

/// Fixed UUIDv5 namespace for mapping Things 3 string UUIDs to OpenDing UUIDs.
const THINGS3_UUID_NAMESPACE: Uuid = Uuid::from_bytes([
    0x73, 0x33, 0x10, 0x20, 0x30, 0x40, 0x45, 0x60, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67,
]);

/// Seconds between Unix epoch (`1970-01-01T00:00:00Z`) and Apple Core Data / NSDate epoch
/// (`2001-01-01T00:00:00Z`).
const CORE_DATA_EPOCH_OFFSET_SECS: i64 = 978_307_200;

/// Flexible Things 3 date representation supporting Things 3.12+ bit-packed ints,
/// Apple Core Data epoch timestamps, Unix epoch timestamps, and ISO `YYYY-MM-DD` strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Things3DateValue {
    /// Things 3 bit-packed calendar date int or integer Core Data/Unix timestamp.
    Int(i64),
    /// Floating-point Apple Core Data timestamp (seconds since 2001-01-01).
    Float(f64),
    /// ISO 8601 date or timestamp string (`YYYY-MM-DD` or `YYYY-MM-DDT...`).
    Iso(String),
}

/// Decodes a Things 3 date value into a Gregorian [`CalendarDate`].
///
/// Supports:
/// - ISO strings (`"2026-11-27"` or `"2026-11-27T00:00:00Z"`)
/// - Things 3 bit-packed integer (`(year << 16) | (month << 12) | (day << 7)`)
/// - Core Data epoch seconds (`seconds since 2001-01-01`)
/// - Unix epoch seconds or milliseconds
#[must_use]
pub fn parse_things3_date_value(value: &Things3DateValue) -> Option<CalendarDate> {
    match value {
        Things3DateValue::Iso(raw) => parse_iso_date_prefix(raw),
        Things3DateValue::Int(v) => decode_things3_int_date(*v),
        Things3DateValue::Float(f) => {
            if !f.is_finite() || *f == 0.0 {
                return None;
            }
            let as_int = f.trunc() as i64;
            if (f.fract().abs() < f64::EPSILON)
                && let Some(packed) = decode_things3_packed_int(as_int)
            {
                return Some(packed);
            }
            decode_core_data_or_unix_secs(as_int)
        }
    }
}

fn parse_iso_date_prefix(raw: &str) -> Option<CalendarDate> {
    let trimmed = raw.trim();
    if trimmed.len() >= 10 {
        CalendarDate::from_str(&trimmed[..10]).ok()
    } else {
        None
    }
}

fn decode_things3_packed_int(v: i64) -> Option<CalendarDate> {
    if v <= 0 || (v & 0x7F) != 0 {
        return None;
    }
    let year = ((v >> 16) & 0x7FF) as i32;
    let month = ((v >> 12) & 0xF) as u8;
    let day = ((v >> 7) & 0x1F) as u8;
    if !(1970..=2200).contains(&year) {
        return None;
    }
    CalendarDate::new(year, month, day).ok()
}

fn decode_core_data_or_unix_secs(secs: i64) -> Option<CalendarDate> {
    if secs == 0 {
        return None;
    }
    let unix_secs = if secs.abs() >= 1_000_000_000_000 {
        // Epoch milliseconds.
        secs.div_euclid(1_000)
    } else if secs >= 1_262_304_000 {
        // Unix seconds (>= 2010-01-01).
        secs
    } else {
        // Apple Core Data seconds since 2001-01-01.
        secs.saturating_add(CORE_DATA_EPOCH_OFFSET_SECS)
    };
    calendar_date_from_unix_secs(unix_secs)
}

fn decode_things3_int_date(v: i64) -> Option<CalendarDate> {
    if v == 0 {
        return None;
    }
    if let Some(packed) = decode_things3_packed_int(v) {
        return Some(packed);
    }
    decode_core_data_or_unix_secs(v)
}

/// Normalized row from Things 3 `TMArea` table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TMAreaRow {
    /// Things 3 area UUID.
    pub uuid: String,
    /// Area display title.
    pub title: String,
    /// Optional visibility flag (`0` = hidden).
    #[serde(default)]
    pub visible: Option<i64>,
    /// Optional sort index.
    #[serde(default)]
    pub index: Option<i64>,
}

/// Normalized row from Things 3 `TMTag` table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TMTagRow {
    /// Things 3 tag UUID.
    pub uuid: String,
    /// Tag display title.
    pub title: String,
    /// Optional parent tag UUID (hierarchical tags).
    #[serde(default)]
    pub parent: Option<String>,
    /// Optional single-digit keyboard shortcut string.
    #[serde(default)]
    pub shortcut: Option<String>,
    /// Optional sort index.
    #[serde(default)]
    pub index: Option<i64>,
}

/// Normalized row from Things 3 `TMTask` table (represents tasks, projects, and headings).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TMTaskRow {
    /// Things 3 item UUID.
    pub uuid: String,
    /// Item kind: `0` = task, `1` = project, `2` = heading.
    #[serde(rename = "type", default)]
    pub task_type: i64,
    /// Item title.
    #[serde(default)]
    pub title: String,
    /// Optional Markdown/plain notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Lifecycle status: `0` = open, `2` = canceled, `3` = completed.
    #[serde(default)]
    pub status: i64,
    /// Soft-delete flag (`1` = in Trash).
    #[serde(default)]
    pub trashed: i64,
    /// Start bucket: `0` = Inbox, `1` = Anytime/Today, `2` = Someday.
    #[serde(default)]
    pub start: i64,
    /// Optional scheduled start date (packed int, Core Data timestamp, or ISO string).
    #[serde(rename = "startDate", alias = "start_date", default)]
    pub start_date: Option<Things3DateValue>,
    /// Optional "This Evening" bucket (`1` = evening).
    #[serde(rename = "startBucket", alias = "start_bucket", default)]
    pub start_bucket: Option<i64>,
    /// Optional hard deadline (`deadline` or legacy `dueDate`).
    #[serde(alias = "dueDate", alias = "due_date", default)]
    pub deadline: Option<Things3DateValue>,
    /// Optional parent Area UUID.
    #[serde(default)]
    pub area: Option<String>,
    /// Optional parent Project UUID.
    #[serde(default)]
    pub project: Option<String>,
    /// Optional parent Heading UUID (for tasks inside a project heading).
    #[serde(default)]
    pub heading: Option<String>,
    /// Optional completion/cancellation Core Data timestamp.
    #[serde(rename = "stopDate", alias = "stop_date", default)]
    pub stop_date: Option<f64>,
    /// Optional sort index.
    #[serde(default)]
    pub index: Option<i64>,
    /// Optional Today manual sort index.
    #[serde(rename = "todayIndex", alias = "today_index", default)]
    pub today_index: Option<i64>,
    /// Non-empty when this row is a repeating template prototype rather than a concrete task.
    #[serde(rename = "rt1_recurrenceRule", alias = "recurrence_rule", default)]
    pub recurrence_rule: Option<String>,
}

/// Normalized row from Things 3 `TMChecklistItem` table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TMChecklistItemRow {
    /// Checklist item UUID.
    pub uuid: String,
    /// Owning `TMTask` UUID.
    pub task: String,
    /// Step text.
    pub title: String,
    /// Status: `0` = open, `3` = completed, `2` = canceled.
    #[serde(default)]
    pub status: i64,
    /// Optional sort index.
    #[serde(default)]
    pub index: Option<i64>,
}

/// Normalized row from Things 3 `TMTaskTag` join table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TMTaskTagRow {
    /// Owning `TMTask` UUID (task or project).
    #[serde(alias = "task")]
    pub tasks: String,
    /// Referenced `TMTag` UUID.
    #[serde(alias = "tag")]
    pub tags: String,
}

/// Normalized row from Things 3 `TMAreaTag` join table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TMAreaTagRow {
    /// Owning `TMArea` UUID.
    #[serde(alias = "area")]
    pub areas: String,
    /// Referenced `TMTag` UUID.
    #[serde(alias = "tag")]
    pub tags: String,
}

/// Normalized Things 3 SQLite dump container.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Things3RawDump {
    /// `TMArea` rows.
    #[serde(alias = "TMArea", default)]
    pub tm_areas: Vec<TMAreaRow>,
    /// `TMTag` rows.
    #[serde(alias = "TMTag", default)]
    pub tm_tags: Vec<TMTagRow>,
    /// `TMTask` rows (tasks, projects, and headings).
    #[serde(alias = "TMTask", default)]
    pub tm_tasks: Vec<TMTaskRow>,
    /// `TMChecklistItem` rows.
    #[serde(alias = "TMChecklistItem", default)]
    pub tm_checklist_items: Vec<TMChecklistItemRow>,
    /// `TMTaskTag` join rows.
    #[serde(alias = "TMTaskTag", default)]
    pub tm_task_tags: Vec<TMTaskTagRow>,
    /// Optional `TMAreaTag` join rows.
    #[serde(alias = "TMAreaTag", default)]
    pub tm_area_tags: Vec<TMAreaTagRow>,
}

/// High-level Things 3 JSON export (friendly export format with nested projects/tasks).
#[derive(Debug, Clone, Default, Deserialize)]
struct Things3StructuredExport {
    #[serde(default)]
    areas: Vec<StructuredArea>,
    #[serde(default)]
    tags: Vec<StructuredTag>,
    #[serde(default)]
    projects: Vec<StructuredProject>,
    #[serde(default)]
    tasks: Vec<StructuredTask>,
}

#[derive(Debug, Clone, Deserialize)]
struct StructuredArea {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(alias = "name")]
    title: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct StructuredTag {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(alias = "name")]
    title: String,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    shortcut: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct StructuredProject {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    id: Option<String>,
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    area: Option<String>,
    #[serde(default)]
    when: Option<String>,
    #[serde(rename = "startDate", alias = "start_date", default)]
    start_date: Option<Things3DateValue>,
    #[serde(default)]
    deadline: Option<Things3DateValue>,
    #[serde(default)]
    completed: Option<bool>,
    #[serde(default)]
    canceled: Option<bool>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    headings: Vec<StructuredHeading>,
    #[serde(default)]
    items: Vec<StructuredTask>,
    #[serde(default)]
    tasks: Vec<StructuredTask>,
}

#[derive(Debug, Clone, Deserialize)]
struct StructuredHeading {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    id: Option<String>,
    title: String,
    #[serde(default)]
    items: Vec<StructuredTask>,
    #[serde(default)]
    tasks: Vec<StructuredTask>,
}

#[derive(Debug, Clone, Deserialize)]
struct StructuredTask {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    id: Option<String>,
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    area: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    heading: Option<String>,
    #[serde(default)]
    when: Option<String>,
    #[serde(rename = "startDate", alias = "start_date", default)]
    start_date: Option<Things3DateValue>,
    #[serde(default)]
    evening: Option<bool>,
    #[serde(default)]
    deadline: Option<Things3DateValue>,
    #[serde(default)]
    completed: Option<bool>,
    #[serde(default)]
    canceled: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(
        rename = "checklist-items",
        alias = "checklist_items",
        alias = "checklist",
        default
    )]
    checklist: Vec<StructuredChecklistItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum StructuredChecklistItem {
    Plain(String),
    Obj {
        #[serde(default)]
        uuid: Option<String>,
        #[serde(alias = "text")]
        title: String,
        #[serde(default)]
        completed: bool,
    },
}

/// Things URL-scheme JSON item (`[{ "type": "project"|"to-do"|"heading", "attributes": { ... } }]`).
#[derive(Debug, Clone, Deserialize)]
struct Things3UrlSchemeItem {
    #[serde(rename = "type")]
    kind: String,
    attributes: Things3UrlSchemeAttrs,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Things3UrlSchemeAttrs {
    #[serde(default)]
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    when: Option<String>,
    #[serde(default)]
    deadline: Option<Things3DateValue>,
    #[serde(default)]
    completed: Option<bool>,
    #[serde(default)]
    canceled: Option<bool>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    area: Option<String>,
    #[serde(rename = "checklist-items", default)]
    checklist_items: Vec<Things3UrlSchemeChecklistItem>,
    #[serde(default)]
    items: Vec<Things3UrlSchemeItem>,
}

#[derive(Debug, Clone, Deserialize)]
struct Things3UrlSchemeChecklistItem {
    #[serde(rename = "type")]
    _kind: Option<String>,
    attributes: Things3UrlSchemeChecklistAttrs,
}

#[derive(Debug, Clone, Deserialize)]
struct Things3UrlSchemeChecklistAttrs {
    title: String,
    #[serde(default)]
    completed: bool,
}

/// Parses a Things 3 JSON export (raw dump, structured export, or URL-scheme array)
/// and produces an [`ImportPlan`].
pub fn import_things3_json(content: &str, ctx: &ImportContext) -> Result<ImportPlan, ImportError> {
    if content.trim().is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|err| ImportError::InvalidJson(err.to_string()))?;

    if let Some(obj) = value.as_object() {
        if obj.contains_key("tm_tasks")
            || obj.contains_key("TMTask")
            || obj.contains_key("tm_areas")
            || obj.contains_key("TMArea")
        {
            let dump: Things3RawDump = serde_json::from_value(value)
                .map_err(|err| ImportError::InvalidJson(err.to_string()))?;
            return import_things3_dump(&dump, ctx);
        }
        if obj.contains_key("areas")
            || obj.contains_key("projects")
            || obj.contains_key("tasks")
            || obj.contains_key("tags")
        {
            let structured: Things3StructuredExport = serde_json::from_value(value)
                .map_err(|err| ImportError::InvalidJson(err.to_string()))?;
            let dump = structured_to_raw_dump(structured, ctx.today);
            return import_things3_dump(&dump, ctx);
        }
        return Err(ImportError::Validation(
            "JSON object does not match Things 3 raw dump or structured export schema".to_string(),
        ));
    }

    if value.is_array() {
        let items: Vec<Things3UrlSchemeItem> = serde_json::from_value(value)
            .map_err(|err| ImportError::InvalidJson(err.to_string()))?;
        let dump = url_scheme_to_raw_dump(items, ctx.today);
        return import_things3_dump(&dump, ctx);
    }

    Err(ImportError::Validation(
        "Things 3 JSON root must be an object or array".to_string(),
    ))
}

fn map_things_id(ctx: &ImportContext, kind: &str, raw_id: &str) -> Uuid {
    let key = match ctx.mode {
        ImportMode::Merge => format!("{}:{kind}:{raw_id}", ctx.merge_seed),
        ImportMode::Replace => format!("replace:{kind}:{raw_id}"),
    };
    Uuid::new_v5(&THINGS3_UUID_NAMESPACE, key.as_bytes())
}

/// Maps a normalized [`Things3RawDump`] into dependency-ordered [`DomainAction`]s
/// and an [`ImportPreview`].
pub fn import_things3_dump(
    dump: &Things3RawDump,
    ctx: &ImportContext,
) -> Result<ImportPlan, ImportError> {
    let mut actions = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped: usize = 0;

    // 1. Tags (preserving hierarchy via topological ordering).
    let mut valid_tags: Vec<&TMTagRow> = Vec::new();
    let mut tag_id_map: HashMap<String, TagId> = HashMap::new();
    for tag in &dump.tm_tags {
        if tag.title.trim().is_empty() {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 tag '{}' with empty title",
                tag.uuid
            ));
            continue;
        }
        let tid = TagId::from_uuid(map_things_id(ctx, "tag", &tag.uuid));
        if tag_id_map.insert(tag.uuid.clone(), tid).is_none() {
            valid_tags.push(tag);
        }
    }
    valid_tags.sort_by_key(|t| (t.index.unwrap_or(i64::MAX), t.uuid.as_str()));

    let ordered_tags = topo_sort_tm_tags(&valid_tags);
    let mut emitted_tags = HashSet::new();
    for tag in &ordered_tags {
        let tag_id = tag_id_map[&tag.uuid];
        let parent_id = tag
            .parent
            .as_deref()
            .and_then(|p| tag_id_map.get(p).copied())
            .filter(|pid| emitted_tags.contains(pid) && *pid != tag_id);
        let shortcut_slot = tag
            .shortcut
            .as_deref()
            .and_then(|s| s.trim().parse::<u8>().ok())
            .filter(|slot| (1..=9).contains(slot));
        actions.push(DomainAction::UpsertTag {
            tag_id,
            name: tag.title.trim().to_string(),
            parent_id,
            shortcut_slot,
        });
        emitted_tags.insert(tag_id);
    }

    // Index task/area tag relations.
    let mut task_tags: HashMap<&str, Vec<TagId>> = HashMap::new();
    for rel in &dump.tm_task_tags {
        if let Some(&tid) = tag_id_map.get(&rel.tags) {
            task_tags.entry(rel.tasks.as_str()).or_default().push(tid);
        }
    }
    let mut area_tags: HashMap<&str, Vec<TagId>> = HashMap::new();
    for rel in &dump.tm_area_tags {
        if let Some(&tid) = tag_id_map.get(&rel.tags) {
            area_tags.entry(rel.areas.as_str()).or_default().push(tid);
        }
    }

    // 2. Areas.
    let mut sorted_areas: Vec<&TMAreaRow> = dump.tm_areas.iter().collect();
    sorted_areas.sort_by_key(|a| (a.index.unwrap_or(i64::MAX), a.uuid.as_str()));
    let mut area_id_map: HashMap<String, AreaId> = HashMap::new();
    let mut areas_count = 0usize;
    for area in sorted_areas {
        if area.visible == Some(0) {
            skipped += 1;
            continue;
        }
        let title = area.title.trim();
        if title.is_empty() {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 area '{}' with empty title",
                area.uuid
            ));
            continue;
        }
        let area_id = AreaId::from_uuid(map_things_id(ctx, "area", &area.uuid));
        if area_id_map.insert(area.uuid.clone(), area_id).is_none() {
            actions.push(DomainAction::CreateArea {
                area_id,
                name: title.to_string(),
                tag_ids: area_tags.remove(area.uuid.as_str()).unwrap_or_default(),
            });
            areas_count += 1;
        }
    }

    // Partition TMTask rows into Projects (type=1), Headings (type=2), Tasks (type=0).
    let mut project_rows = Vec::new();
    let mut heading_rows = Vec::new();
    let mut task_rows = Vec::new();

    for row in &dump.tm_tasks {
        if row.trashed != 0 {
            skipped += 1;
            continue;
        }
        if row
            .recurrence_rule
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
        {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 repeating rule template '{}'; concrete occurrences are preserved",
                row.title.trim()
            ));
            continue;
        }
        match row.task_type {
            1 => project_rows.push(row),
            2 => heading_rows.push(row),
            0 => task_rows.push(row),
            other => {
                skipped += 1;
                warnings.push(format!(
                    "Skipped Things 3 row '{}' with unsupported TMTask.type={other}",
                    row.uuid
                ));
            }
        }
    }

    project_rows.sort_by_key(|r| (r.index.unwrap_or(i64::MAX), r.uuid.as_str()));
    heading_rows.sort_by_key(|r| (r.index.unwrap_or(i64::MAX), r.uuid.as_str()));
    task_rows.sort_by_key(|r| (r.index.unwrap_or(i64::MAX), r.uuid.as_str()));

    // 3. Projects.
    let mut project_id_map: HashMap<String, ProjectId> = HashMap::new();
    let mut completed_projects: Vec<(ProjectId, bool)> = Vec::new();
    let mut projects_count = 0usize;

    for row in project_rows {
        let title = row.title.trim();
        if title.is_empty() {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 project '{}' with empty title",
                row.uuid
            ));
            continue;
        }
        let project_id = ProjectId::from_uuid(map_things_id(ctx, "project", &row.uuid));
        if project_id_map
            .insert(row.uuid.clone(), project_id)
            .is_some()
        {
            continue;
        }

        let area_id = row
            .area
            .as_deref()
            .and_then(|aid| area_id_map.get(aid).copied());
        let (planning, evening_intent) = resolve_things3_planning(row, ctx.today);
        let deadline = row.deadline.as_ref().and_then(parse_things3_date_value);
        let tag_ids = task_tags.remove(row.uuid.as_str()).unwrap_or_default();

        actions.push(DomainAction::CreateProject {
            project_id,
            title: title.to_string(),
            notes: row.notes.clone().unwrap_or_default(),
            area_id,
            planning,
            deadline,
            tag_ids,
        });
        if evening_intent && matches!(planning, PlanningBucket::Scheduled(_)) {
            actions.push(DomainAction::UpdateProject {
                project_id,
                title: None,
                notes: None,
                area_id: FieldPatch::Unchanged,
                planning: None,
                deadline: FieldPatch::Unchanged,
                evening_intent: Some(true),
            });
        }
        if row.status == 3 || row.status == 2 {
            completed_projects.push((project_id, true));
        }
        projects_count += 1;
    }

    // 4. Headings.
    let mut heading_map: HashMap<String, (HeadingId, ProjectId)> = HashMap::new();
    let mut headings_count = 0usize;

    for row in heading_rows {
        let title = row.title.trim();
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        let Some(project_id) = row
            .project
            .as_deref()
            .and_then(|pid| project_id_map.get(pid).copied())
        else {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 heading '{title}' with missing parent project"
            ));
            continue;
        };
        let heading_id = HeadingId::from_uuid(map_things_id(ctx, "heading", &row.uuid));
        if heading_map
            .insert(row.uuid.clone(), (heading_id, project_id))
            .is_none()
        {
            actions.push(DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: title.to_string(),
            });
            headings_count += 1;
        }
    }

    // 5. Tasks.
    let mut task_id_map: HashMap<String, TaskId> = HashMap::new();
    let mut task_plans: Vec<(TaskId, PlanningBucket, bool)> = Vec::new();
    let mut terminal_tasks: Vec<(TaskId, i64, bool)> = Vec::new();
    let mut tasks_count = 0usize;

    for row in task_rows {
        let title = row.title.trim();
        if title.is_empty() {
            skipped += 1;
            warnings.push(format!(
                "Skipped Things 3 task '{}' with empty title",
                row.uuid
            ));
            continue;
        }
        let task_id = TaskId::from_uuid(map_things_id(ctx, "task", &row.uuid));
        if task_id_map.insert(row.uuid.clone(), task_id).is_some() {
            continue;
        }

        // Resolve structural parent: Heading (implies Project) -> Project -> Area -> None.
        let parent = if let Some((heading_id, project_id)) = row
            .heading
            .as_deref()
            .and_then(|hid| heading_map.get(hid).copied())
        {
            Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            })
        } else if let Some(project_id) = row
            .project
            .as_deref()
            .and_then(|pid| project_id_map.get(pid).copied())
        {
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            })
        } else {
            row.area
                .as_deref()
                .and_then(|aid| area_id_map.get(aid).copied())
                .map(TaskParent::Area)
        };

        let (planning, evening_intent) = resolve_things3_planning(row, ctx.today);
        let processing = if row.start == 0
            && parent.is_none()
            && planning == PlanningBucket::Active
            && row.status == 0
        {
            ProcessingState::Inbox
        } else {
            ProcessingState::Processed
        };

        let deadline = row.deadline.as_ref().and_then(parse_things3_date_value);
        let tag_ids = task_tags.remove(row.uuid.as_str()).unwrap_or_default();

        actions.push(DomainAction::CreateTask {
            task_id,
            title: title.to_string(),
            notes: row.notes.clone().unwrap_or_default(),
            processing,
            parent,
            deadline,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids,
        });

        if planning != PlanningBucket::Active || evening_intent {
            task_plans.push((task_id, planning, evening_intent));
        }

        if row.status == 3 || row.status == 2 {
            // Completed/Canceled items in Things 3 live in the Logbook once stopped.
            let is_logged = row.stop_date.is_some() || row.status == 3 || row.status == 2;
            terminal_tasks.push((task_id, row.status, is_logged));
        }

        tasks_count += 1;
    }

    // 6. Checklist items.
    let mut sorted_checklist: Vec<&TMChecklistItemRow> = dump.tm_checklist_items.iter().collect();
    sorted_checklist.sort_by_key(|c| (c.index.unwrap_or(i64::MAX), c.uuid.as_str()));
    let mut checklist_count = 0usize;

    for item in sorted_checklist {
        let text = item.title.trim();
        if text.is_empty() {
            skipped += 1;
            continue;
        }
        let Some(&task_id) = task_id_map.get(&item.task) else {
            skipped += 1;
            continue;
        };
        let item_id = ChecklistItemId::from_uuid(map_things_id(ctx, "checklist", &item.uuid));
        actions.push(DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text: text.to_string(),
            completed: item.status == 3,
        });
        checklist_count += 1;
    }

    // 7. Personal plans.
    for (task_id, planning, evening_intent) in task_plans {
        actions.push(DomainAction::AssignPersonalPlan {
            user_id: ctx.user_id,
            task_id,
            planning,
            evening_intent: evening_intent && matches!(planning, PlanningBucket::Scheduled(_)),
            today_order: FieldPatch::Unchanged,
        });
    }

    // 8. Completed / Canceled tasks (before CompleteProject so Canceled children stay Canceled).
    let mut logged_task_ids = Vec::new();
    for (task_id, status, is_logged) in terminal_tasks {
        if status == 3 {
            actions.push(DomainAction::CompleteTask {
                task_id,
                completed_by: ctx.user_id,
            });
        } else if status == 2 {
            actions.push(DomainAction::CancelTask { task_id });
        }
        if is_logged {
            logged_task_ids.push(task_id);
        }
    }

    // 9. Completed projects.
    let mut logged_project_ids = Vec::new();
    for (project_id, is_logged) in completed_projects {
        actions.push(DomainAction::CompleteProject { project_id });
        if is_logged {
            logged_project_ids.push(project_id);
        }
    }

    // 10. Archive completed/canceled items into Logbook.
    if !logged_task_ids.is_empty() || !logged_project_ids.is_empty() {
        actions.push(DomainAction::LogCompleted {
            task_ids: logged_task_ids,
            project_ids: logged_project_ids,
        });
    }

    let preview = ImportPreview {
        areas: areas_count,
        projects: projects_count,
        headings: headings_count,
        tasks: tasks_count,
        checklist_items: checklist_count,
        tags: emitted_tags.len(),
        reminders: 0,
        repeat_templates: 0,
        skipped,
        warnings,
    };

    Ok(ImportPlan { preview, actions })
}

fn resolve_things3_planning(row: &TMTaskRow, today: CalendarDate) -> (PlanningBucket, bool) {
    let evening = row.start_bucket == Some(1);
    let parsed_start = row.start_date.as_ref().and_then(parse_things3_date_value);

    if let Some(date) = parsed_start {
        if row.start == 2 && !evening {
            // Things 3 can keep a startDate on a Someday item for Upcoming; if start == 2
            // with a startDate, Things 3 treats it as Upcoming (Scheduled in the future).
            return (PlanningBucket::Scheduled(date), false);
        }
        return (PlanningBucket::Scheduled(date), evening);
    }

    if evening {
        // Evening without explicit startDate implies Today + This Evening.
        return (PlanningBucket::Scheduled(today), true);
    }

    match row.start {
        2 => (PlanningBucket::Someday, false),
        _ => (PlanningBucket::Active, false),
    }
}

fn topo_sort_tm_tags<'a>(tags: &[&'a TMTagRow]) -> Vec<&'a TMTagRow> {
    let by_uuid: HashMap<&str, &'a TMTagRow> = tags.iter().map(|t| (t.uuid.as_str(), *t)).collect();
    let mut visited: HashSet<&str> = HashSet::with_capacity(tags.len());
    let mut visiting: HashSet<&str> = HashSet::with_capacity(tags.len());
    let mut out = Vec::with_capacity(tags.len());

    fn visit<'a>(
        uuid: &'a str,
        by_uuid: &HashMap<&'a str, &'a TMTagRow>,
        visited: &mut HashSet<&'a str>,
        visiting: &mut HashSet<&'a str>,
        out: &mut Vec<&'a TMTagRow>,
    ) {
        if visited.contains(uuid) || !visiting.insert(uuid) {
            return;
        }
        if let Some(&tag) = by_uuid.get(uuid) {
            if let Some(ref pid) = tag.parent
                && let Some(&parent_tag) = by_uuid.get(pid.as_str())
            {
                visit(parent_tag.uuid.as_str(), by_uuid, visited, visiting, out);
            }
            out.push(tag);
        }
        visiting.remove(uuid);
        visited.insert(uuid);
    }

    for tag in tags {
        visit(
            tag.uuid.as_str(),
            &by_uuid,
            &mut visited,
            &mut visiting,
            &mut out,
        );
    }
    out
}

fn parse_when_keyword(
    when: Option<&str>,
    explicit_start: Option<Things3DateValue>,
    evening_flag: Option<bool>,
    today: CalendarDate,
) -> (i64, Option<Things3DateValue>, Option<i64>) {
    let mut start = 1;
    let mut start_date = explicit_start;
    let mut start_bucket = if evening_flag == Some(true) {
        Some(1)
    } else {
        None
    };

    if let Some(raw) = when.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "inbox" => {
                start = 0;
            }
            "today" => {
                start = 1;
                start_date = Some(Things3DateValue::Iso(today.to_string()));
            }
            "evening" | "this evening" => {
                start = 1;
                start_date = Some(Things3DateValue::Iso(today.to_string()));
                start_bucket = Some(1);
            }
            "tomorrow" => {
                start = 1;
                if let Ok(d) = today.add_days(1) {
                    start_date = Some(Things3DateValue::Iso(d.to_string()));
                }
            }
            "someday" => {
                start = 2;
            }
            "anytime" => {
                start = 1;
            }
            _ => {
                if let Some(d) = parse_iso_date_prefix(raw) {
                    start = 1;
                    start_date = Some(Things3DateValue::Iso(d.to_string()));
                }
            }
        }
    }

    (start, start_date, start_bucket)
}

fn ensure_named_tag(
    dump: &mut Things3RawDump,
    tag_name_to_uuid: &mut HashMap<String, String>,
    raw_name: &str,
) -> Option<String> {
    let clean = raw_name.trim();
    if clean.is_empty() {
        return None;
    }
    let key = clean.to_ascii_lowercase();
    if let Some(existing) = tag_name_to_uuid.get(&key) {
        return Some(existing.clone());
    }
    let uuid = format!("tag:{key}");
    tag_name_to_uuid.insert(key, uuid.clone());
    dump.tm_tags.push(TMTagRow {
        uuid: uuid.clone(),
        title: clean.to_string(),
        parent: None,
        shortcut: None,
        index: Some(dump.tm_tags.len() as i64),
    });
    Some(uuid)
}

fn structured_to_raw_dump(export: Things3StructuredExport, today: CalendarDate) -> Things3RawDump {
    let mut dump = Things3RawDump::default();
    let mut tag_name_to_uuid: HashMap<String, String> = HashMap::new();
    let mut area_name_to_uuid: HashMap<String, String> = HashMap::new();
    let mut project_name_to_uuid: HashMap<String, String> = HashMap::new();
    let mut counter: usize = 0;

    let mut next_id = |prefix: &str| {
        counter += 1;
        format!("{prefix}-{counter}")
    };

    for tag in export.tags {
        let uuid = tag
            .uuid
            .or(tag.id)
            .unwrap_or_else(|| format!("tag:{}", tag.title.trim().to_ascii_lowercase()));
        tag_name_to_uuid.insert(tag.title.trim().to_ascii_lowercase(), uuid.clone());
        tag_name_to_uuid.insert(uuid.clone(), uuid.clone());
        dump.tm_tags.push(TMTagRow {
            uuid,
            title: tag.title,
            parent: tag.parent,
            shortcut: tag.shortcut,
            index: Some(dump.tm_tags.len() as i64),
        });
    }

    for area in export.areas {
        let uuid = area.uuid.or(area.id).unwrap_or_else(|| next_id("area"));
        area_name_to_uuid.insert(area.title.trim().to_ascii_lowercase(), uuid.clone());
        area_name_to_uuid.insert(uuid.clone(), uuid.clone());
        for tag_ref in area.tags {
            if let Some(tag_uuid) = ensure_named_tag(&mut dump, &mut tag_name_to_uuid, &tag_ref) {
                dump.tm_area_tags.push(TMAreaTagRow {
                    areas: uuid.clone(),
                    tags: tag_uuid,
                });
            }
        }
        dump.tm_areas.push(TMAreaRow {
            uuid,
            title: area.title,
            visible: Some(1),
            index: Some(dump.tm_areas.len() as i64),
        });
    }

    let push_task = |dump: &mut Things3RawDump,
                     tag_name_to_uuid: &mut HashMap<String, String>,
                     area_name_to_uuid: &HashMap<String, String>,
                     project_name_to_uuid: &HashMap<String, String>,
                     task: StructuredTask,
                     default_project: Option<String>,
                     default_heading: Option<String>,
                     task_uuid: String| {
        let (start, start_date, start_bucket) =
            parse_when_keyword(task.when.as_deref(), task.start_date, task.evening, today);
        let status = if task.canceled == Some(true) || task.status.as_deref() == Some("canceled") {
            2
        } else if task.completed == Some(true) || task.status.as_deref() == Some("completed") {
            3
        } else {
            0
        };
        let area = task
            .area
            .as_deref()
            .and_then(|a| {
                area_name_to_uuid
                    .get(a)
                    .or_else(|| area_name_to_uuid.get(&a.to_ascii_lowercase()))
            })
            .cloned();
        let project = default_project.or_else(|| {
            task.project
                .as_deref()
                .and_then(|p| {
                    project_name_to_uuid
                        .get(p)
                        .or_else(|| project_name_to_uuid.get(&p.to_ascii_lowercase()))
                })
                .cloned()
        });
        let heading = default_heading.or(task.heading);

        for tag_ref in task.tags {
            if let Some(tag_uuid) = ensure_named_tag(dump, tag_name_to_uuid, &tag_ref) {
                dump.tm_task_tags.push(TMTaskTagRow {
                    tasks: task_uuid.clone(),
                    tags: tag_uuid,
                });
            }
        }

        for (idx, item) in task.checklist.into_iter().enumerate() {
            let (cid, title, completed) = match item {
                StructuredChecklistItem::Plain(t) => (format!("{task_uuid}:chk:{idx}"), t, false),
                StructuredChecklistItem::Obj {
                    uuid,
                    title,
                    completed,
                } => (
                    uuid.unwrap_or_else(|| format!("{task_uuid}:chk:{idx}")),
                    title,
                    completed,
                ),
            };
            dump.tm_checklist_items.push(TMChecklistItemRow {
                uuid: cid,
                task: task_uuid.clone(),
                title,
                status: if completed { 3 } else { 0 },
                index: Some(idx as i64),
            });
        }

        dump.tm_tasks.push(TMTaskRow {
            uuid: task_uuid,
            task_type: 0,
            title: task.title,
            notes: task.notes,
            status,
            trashed: 0,
            start,
            start_date,
            start_bucket,
            deadline: task.deadline,
            area,
            project,
            heading,
            stop_date: if status != 0 { Some(1.0) } else { None },
            index: Some(dump.tm_tasks.len() as i64),
            today_index: None,
            recurrence_rule: None,
        });
    };

    for project in export.projects {
        let proj_uuid = project
            .uuid
            .or(project.id)
            .unwrap_or_else(|| next_id("project"));
        project_name_to_uuid.insert(project.title.trim().to_ascii_lowercase(), proj_uuid.clone());
        project_name_to_uuid.insert(proj_uuid.clone(), proj_uuid.clone());

        let area = project
            .area
            .as_deref()
            .and_then(|a| {
                area_name_to_uuid
                    .get(a)
                    .or_else(|| area_name_to_uuid.get(&a.to_ascii_lowercase()))
            })
            .cloned();
        let (start, start_date, start_bucket) =
            parse_when_keyword(project.when.as_deref(), project.start_date, None, today);
        let status = if project.canceled == Some(true) {
            2
        } else if project.completed == Some(true) {
            3
        } else {
            0
        };

        for tag_ref in project.tags {
            if let Some(tag_uuid) = ensure_named_tag(&mut dump, &mut tag_name_to_uuid, &tag_ref) {
                dump.tm_task_tags.push(TMTaskTagRow {
                    tasks: proj_uuid.clone(),
                    tags: tag_uuid,
                });
            }
        }

        dump.tm_tasks.push(TMTaskRow {
            uuid: proj_uuid.clone(),
            task_type: 1,
            title: project.title,
            notes: project.notes,
            status,
            trashed: 0,
            start,
            start_date,
            start_bucket,
            deadline: project.deadline,
            area,
            project: None,
            heading: None,
            stop_date: if status != 0 { Some(1.0) } else { None },
            index: Some(dump.tm_tasks.len() as i64),
            today_index: None,
            recurrence_rule: None,
        });

        for heading in project.headings {
            let head_uuid = heading
                .uuid
                .or(heading.id)
                .unwrap_or_else(|| next_id("heading"));
            dump.tm_tasks.push(TMTaskRow {
                uuid: head_uuid.clone(),
                task_type: 2,
                title: heading.title,
                notes: None,
                status: 0,
                trashed: 0,
                start: 1,
                start_date: None,
                start_bucket: None,
                deadline: None,
                area: None,
                project: Some(proj_uuid.clone()),
                heading: None,
                stop_date: None,
                index: Some(dump.tm_tasks.len() as i64),
                today_index: None,
                recurrence_rule: None,
            });
            for task in heading.items.into_iter().chain(heading.tasks) {
                let task_uuid = task
                    .uuid
                    .clone()
                    .or_else(|| task.id.clone())
                    .unwrap_or_else(|| next_id("task"));
                push_task(
                    &mut dump,
                    &mut tag_name_to_uuid,
                    &area_name_to_uuid,
                    &project_name_to_uuid,
                    task,
                    Some(proj_uuid.clone()),
                    Some(head_uuid.clone()),
                    task_uuid,
                );
            }
        }

        for task in project.items.into_iter().chain(project.tasks) {
            let task_uuid = task
                .uuid
                .clone()
                .or_else(|| task.id.clone())
                .unwrap_or_else(|| next_id("task"));
            push_task(
                &mut dump,
                &mut tag_name_to_uuid,
                &area_name_to_uuid,
                &project_name_to_uuid,
                task,
                Some(proj_uuid.clone()),
                None,
                task_uuid,
            );
        }
    }

    for task in export.tasks {
        let task_uuid = task
            .uuid
            .clone()
            .or_else(|| task.id.clone())
            .unwrap_or_else(|| next_id("task"));
        push_task(
            &mut dump,
            &mut tag_name_to_uuid,
            &area_name_to_uuid,
            &project_name_to_uuid,
            task,
            None,
            None,
            task_uuid,
        );
    }

    dump
}

fn url_scheme_to_raw_dump(items: Vec<Things3UrlSchemeItem>, today: CalendarDate) -> Things3RawDump {
    let mut export = Things3StructuredExport::default();
    let mut seen_areas = HashSet::new();

    for item in items {
        let attrs = item.attributes;
        if let Some(ref area_name) = attrs.area
            && seen_areas.insert(area_name.to_ascii_lowercase())
        {
            export.areas.push(StructuredArea {
                uuid: None,
                id: None,
                title: area_name.clone(),
                tags: Vec::new(),
            });
        }

        match item.kind.to_ascii_lowercase().as_str() {
            "project" => {
                let mut headings = Vec::new();
                let mut direct_tasks = Vec::new();
                let mut active_heading: Option<StructuredHeading> = None;

                for child in attrs.items {
                    if child.kind.eq_ignore_ascii_case("heading") {
                        if let Some(prev) = active_heading.take() {
                            headings.push(prev);
                        }
                        active_heading = Some(StructuredHeading {
                            uuid: None,
                            id: None,
                            title: child.attributes.title,
                            items: Vec::new(),
                            tasks: Vec::new(),
                        });
                    } else {
                        let task = url_scheme_attrs_to_task(child.attributes);
                        if let Some(ref mut heading) = active_heading {
                            heading.tasks.push(task);
                        } else {
                            direct_tasks.push(task);
                        }
                    }
                }
                if let Some(last) = active_heading {
                    headings.push(last);
                }

                export.projects.push(StructuredProject {
                    uuid: None,
                    id: None,
                    title: attrs.title,
                    notes: attrs.notes,
                    area: attrs.area,
                    when: attrs.when,
                    start_date: None,
                    deadline: attrs.deadline,
                    completed: attrs.completed,
                    canceled: attrs.canceled,
                    tags: attrs.tags,
                    headings,
                    items: direct_tasks,
                    tasks: Vec::new(),
                });
            }
            _ => {
                export.tasks.push(url_scheme_attrs_to_task(attrs));
            }
        }
    }

    structured_to_raw_dump(export, today)
}

fn url_scheme_attrs_to_task(attrs: Things3UrlSchemeAttrs) -> StructuredTask {
    StructuredTask {
        uuid: None,
        id: None,
        title: attrs.title,
        notes: attrs.notes,
        area: attrs.area,
        project: None,
        heading: None,
        when: attrs.when,
        start_date: None,
        evening: None,
        deadline: attrs.deadline,
        completed: attrs.completed,
        canceled: attrs.canceled,
        status: None,
        tags: attrs.tags,
        checklist: attrs
            .checklist_items
            .into_iter()
            .map(|c| StructuredChecklistItem::Obj {
                uuid: None,
                title: c.attributes.title,
                completed: c.attributes.completed,
            })
            .collect(),
    }
}
