//! Pure-Rust Todoist JSON and RFC-4180 CSV importer.
//!
//! Handles quoted CSV fields, embedded commas, escaped quotes (`""`), embedded
//! newlines, `TYPE=task`/`section`/`note`/`project`, `CONTENT`, `DESCRIPTION`,
//! `DATE`, `DEADLINE`, `PRIORITY`, `@labels`, and indentation -> checklists.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use serde::Deserialize;
use uuid::Uuid;

use crate::action::{DomainAction, FieldPatch};
use crate::calendar::CalendarDate;
use crate::import_export::{ImportContext, ImportError, ImportMode, ImportPlan, ImportPreview};
use crate::model::{
    ChecklistItemId, HeadingId, PlanningBucket, ProcessingState, ProjectId, TagId, TaskId,
    TaskParent,
};

/// Fixed UUIDv5 namespace for Todoist imports.
const TODOIST_UUID_NAMESPACE: Uuid = Uuid::from_bytes([
    0x70, 0x0d, 0x01, 0x57, 0x42, 0x19, 0x4b, 0x8e, 0xa1, 0xc2, 0xd3, 0xe4, 0xf5, 0x06, 0x17, 0x28,
]);

/// Parses an RFC-4180 compliant CSV document into rows of string fields.
///
/// Supports UTF-8 BOM stripping, quoted fields, doubled-quote escaping (`""`),
/// embedded commas, and embedded `\n` / `\r\n` newlines inside quoted fields.
pub fn parse_rfc4180_csv(input: &str) -> Result<Vec<Vec<String>>, ImportError> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    if text.trim().is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(ch);
            }
            continue;
        }

        match ch {
            '"' if !field_started && current_field.is_empty() => {
                in_quotes = true;
                field_started = true;
            }
            ',' => {
                current_row.push(std::mem::take(&mut current_field));
                field_started = false;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                current_row.push(std::mem::take(&mut current_field));
                rows.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            '\n' => {
                current_row.push(std::mem::take(&mut current_field));
                rows.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            other => {
                current_field.push(other);
                field_started = true;
            }
        }
    }

    if in_quotes {
        return Err(ImportError::InvalidCsv(
            "unterminated quoted field in CSV payload".to_string(),
        ));
    }

    if field_started || !current_row.is_empty() || !current_field.is_empty() {
        current_row.push(current_field);
        rows.push(current_row);
    }

    Ok(rows)
}

fn map_todoist_id(ctx: &ImportContext, kind: &str, raw: &str) -> Uuid {
    let key = match ctx.mode {
        ImportMode::Merge => format!("{}:{kind}:{raw}", ctx.merge_seed),
        ImportMode::Replace => format!("replace:{kind}:{raw}"),
    };
    Uuid::new_v5(&TODOIST_UUID_NAMESPACE, key.as_bytes())
}

/// Extracts `@label` tokens from a Todoist content string, returning `(clean_title, labels)`.
fn extract_inline_labels(content: &str) -> (String, Vec<String>) {
    let mut kept = Vec::new();
    let mut labels = Vec::new();

    for token in content.split_whitespace() {
        if let Some(rest) = token.strip_prefix('@') {
            let clean = rest.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | ':' | '!' | '?'));
            if !clean.is_empty() && !clean.contains('@') && !clean.contains('.') {
                labels.push(clean.to_string());
                continue;
            }
        }
        kept.push(token);
    }

    let cleaned = kept.join(" ");
    let title = if cleaned.trim().is_empty() {
        content.trim().to_string()
    } else {
        cleaned
    };
    (title, labels)
}

/// Parses common Todoist date strings (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `today`,
/// `tomorrow`, `DD MMM YYYY`, `MMM DD YYYY`, `MMM DD`) into a [`CalendarDate`].
fn parse_todoist_date(raw: &str, today: CalendarDate) -> Option<CalendarDate> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // ISO date prefix (`2026-11-27` or `2026-11-27T09:00:00` or `2026-11-27 09:00`).
    if trimmed.len() >= 10
        && let Ok(date) = CalendarDate::from_str(&trimmed[..10])
    {
        return Some(date);
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "today" || lower.starts_with("today ") {
        return Some(today);
    }
    if lower == "tomorrow" || lower.starts_with("tomorrow ") {
        return today.add_days(1).ok();
    }
    if lower == "yesterday" {
        return today.add_days(-1).ok();
    }

    // Try `"27 Nov 2026"` or `"Nov 27 2026"` or `"Nov 27"`.
    let cleaned = trimmed.replace(',', "");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() >= 2 {
        // Case 1: "Nov 27 [2026]"
        if let Some(month) = parse_month_name(parts[0])
            && let Ok(day) = parts[1].parse::<u8>()
        {
            let year = parts
                .get(2)
                .and_then(|y| y.parse::<i32>().ok())
                .unwrap_or_else(|| today.year());
            if let Ok(date) = CalendarDate::new(year, month, day) {
                return Some(date);
            }
        }
        // Case 2: "27 Nov [2026]"
        if let Ok(day) = parts[0].parse::<u8>()
            && let Some(month) = parse_month_name(parts[1])
        {
            let year = parts
                .get(2)
                .and_then(|y| y.parse::<i32>().ok())
                .unwrap_or_else(|| today.year());
            if let Ok(date) = CalendarDate::new(year, month, day) {
                return Some(date);
            }
        }
    }

    None
}

fn parse_month_name(raw: &str) -> Option<u8> {
    match raw.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn ensure_tag(
    ctx: &ImportContext,
    name: &str,
    tag_ids_by_lower: &mut HashMap<String, TagId>,
    tag_actions: &mut Vec<DomainAction>,
) -> Option<TagId> {
    let clean = name.trim().trim_start_matches('@').trim_start_matches('#');
    if clean.is_empty() {
        return None;
    }
    let key = clean.to_ascii_lowercase();
    if let Some(&id) = tag_ids_by_lower.get(&key) {
        return Some(id);
    }
    let tag_id = TagId::from_uuid(map_todoist_id(ctx, "tag", &key));
    tag_ids_by_lower.insert(key, tag_id);
    tag_actions.push(DomainAction::UpsertTag {
        tag_id,
        name: clean.to_string(),
        parent_id: None,
        shortcut_slot: None,
    });
    Some(tag_id)
}

#[derive(Debug, Clone)]
struct PendingCsvTask {
    task_id: TaskId,
    title: String,
    notes: String,
    parent: Option<TaskParent>,
    deadline: Option<CalendarDate>,
    effort_minutes: Option<u16>,
    tag_ids: Vec<TagId>,
    scheduled: Option<CalendarDate>,
}

/// Imports a Todoist RFC-4180 CSV export into an [`ImportPlan`].
pub fn import_todoist_csv(content: &str, ctx: &ImportContext) -> Result<ImportPlan, ImportError> {
    let rows = parse_rfc4180_csv(content)?;
    if rows.is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let header = &rows[0];
    let mut col_idx: HashMap<String, usize> = HashMap::new();
    for (idx, col) in header.iter().enumerate() {
        let key = col.trim().to_ascii_uppercase();
        if !key.is_empty() {
            col_idx.insert(key, idx);
        }
    }

    if !col_idx.contains_key("TYPE") || !col_idx.contains_key("CONTENT") {
        return Err(ImportError::InvalidCsv(
            "Todoist CSV header must include TYPE and CONTENT columns".to_string(),
        ));
    }

    let get_col = |row: &[String], name: &str| -> String {
        col_idx
            .get(name)
            .and_then(|&i| row.get(i))
            .map(|s| s.as_str())
            .unwrap_or("")
            .to_string()
    };

    let mut tag_ids_by_lower: HashMap<String, TagId> = HashMap::new();
    let mut tag_actions: Vec<DomainAction> = Vec::new();
    let mut project_actions: Vec<DomainAction> = Vec::new();
    let mut heading_actions: Vec<DomainAction> = Vec::new();
    let mut checklist_actions: Vec<DomainAction> = Vec::new();
    let mut tasks: Vec<PendingCsvTask> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut skipped = 0usize;

    let mut current_project: Option<ProjectId> = None;
    let mut current_heading: Option<HeadingId> = None;
    let mut project_ids_by_name: HashMap<String, ProjectId> = HashMap::new();
    let mut section_counter = 0usize;
    let mut task_counter = 0usize;
    let mut checklist_counter = 0usize;

    let ensure_project = |name: &str,
                          project_ids_by_name: &mut HashMap<String, ProjectId>,
                          project_actions: &mut Vec<DomainAction>|
     -> ProjectId {
        let key = name.trim().to_ascii_lowercase();
        if let Some(&pid) = project_ids_by_name.get(&key) {
            return pid;
        }
        let pid = ProjectId::from_uuid(map_todoist_id(ctx, "project", &key));
        project_ids_by_name.insert(key, pid);
        project_actions.push(DomainAction::CreateProject {
            project_id: pid,
            title: name.trim().to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: Vec::new(),
        });
        pid
    };

    for (row_num, row) in rows.iter().enumerate().skip(1) {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }

        let row_type = get_col(row, "TYPE").trim().to_ascii_lowercase();
        let raw_content = get_col(row, "CONTENT");
        let content_trimmed = raw_content.trim();

        match row_type.as_str() {
            "project" => {
                if content_trimmed.is_empty() {
                    skipped += 1;
                    continue;
                }
                let pid = ensure_project(
                    content_trimmed,
                    &mut project_ids_by_name,
                    &mut project_actions,
                );
                current_project = Some(pid);
                current_heading = None;
            }
            "section" => {
                if content_trimmed.is_empty() {
                    skipped += 1;
                    continue;
                }
                let proj_name = get_col(row, "PROJECT");
                let pid = if !proj_name.trim().is_empty() {
                    ensure_project(
                        proj_name.trim(),
                        &mut project_ids_by_name,
                        &mut project_actions,
                    )
                } else if let Some(pid) = current_project {
                    pid
                } else {
                    ensure_project(
                        "Todoist Import",
                        &mut project_ids_by_name,
                        &mut project_actions,
                    )
                };
                section_counter += 1;
                let hid = HeadingId::from_uuid(map_todoist_id(
                    ctx,
                    "heading",
                    &format!("{section_counter}:{content_trimmed}"),
                ));
                heading_actions.push(DomainAction::CreateHeading {
                    heading_id: hid,
                    project_id: pid,
                    title: content_trimmed.to_string(),
                });
                current_project = Some(pid);
                current_heading = Some(hid);
            }
            "note" => {
                if !content_trimmed.is_empty() {
                    if let Some(last) = tasks.last_mut() {
                        if !last.notes.is_empty() {
                            last.notes.push('\n');
                        }
                        last.notes.push_str(content_trimmed);
                    } else {
                        skipped += 1;
                        warnings.push(format!(
                            "Row {}: skipped orphan Todoist note without preceding task",
                            row_num + 1
                        ));
                    }
                }
            }
            "task" => {
                if content_trimmed.is_empty() {
                    skipped += 1;
                    continue;
                }
                let indent = get_col(row, "INDENT").trim().parse::<u32>().unwrap_or(1);

                // Indented Todoist subtasks (>= 2) become ChecklistItems on the preceding top-level task.
                if indent >= 2
                    && let Some(parent_task) = tasks.last()
                {
                    let (clean_step, _) = extract_inline_labels(content_trimmed);
                    checklist_counter += 1;
                    let item_id = ChecklistItemId::from_uuid(map_todoist_id(
                        ctx,
                        "checklist",
                        &format!("{checklist_counter}:{clean_step}"),
                    ));
                    checklist_actions.push(DomainAction::UpsertChecklistItem {
                        item_id,
                        task_id: parent_task.task_id,
                        text: clean_step,
                        completed: false,
                    });
                    continue;
                }

                let proj_col = get_col(row, "PROJECT");
                let active_project = if !proj_col.trim().is_empty() {
                    let pid = ensure_project(
                        proj_col.trim(),
                        &mut project_ids_by_name,
                        &mut project_actions,
                    );
                    if current_project != Some(pid) {
                        current_project = Some(pid);
                        current_heading = None;
                    }
                    Some(pid)
                } else {
                    current_project
                };

                let (title, inline_labels) = extract_inline_labels(content_trimmed);
                let mut tag_ids = Vec::new();
                for label in inline_labels {
                    if let Some(tid) =
                        ensure_tag(ctx, &label, &mut tag_ids_by_lower, &mut tag_actions)
                    {
                        tag_ids.push(tid);
                    }
                }

                // Optional LABELS column (comma or semicolon separated).
                let labels_col = get_col(row, "LABELS");
                for label in labels_col.split([',', ';']) {
                    if let Some(tid) =
                        ensure_tag(ctx, label, &mut tag_ids_by_lower, &mut tag_actions)
                    {
                        tag_ids.push(tid);
                    }
                }

                // Todoist CSV priority: 1 = highest (p1), 2 = p2, 3 = p3, 4 = normal.
                let priority_raw = get_col(row, "PRIORITY");
                if let Some(p_tag) = map_todoist_csv_priority(priority_raw.trim())
                    && let Some(tid) =
                        ensure_tag(ctx, p_tag, &mut tag_ids_by_lower, &mut tag_actions)
                {
                    tag_ids.push(tid);
                }

                let mut notes = get_col(row, "DESCRIPTION").trim().to_string();

                let date_raw = get_col(row, "DATE");
                let scheduled = if date_raw.trim().is_empty() {
                    None
                } else if let Some(date) = parse_todoist_date(&date_raw, ctx.today) {
                    Some(date)
                } else {
                    warnings.push(format!(
                        "Row {}: could not parse Todoist DATE '{}'; preserved in notes",
                        row_num + 1,
                        date_raw.trim()
                    ));
                    if !notes.is_empty() {
                        notes.push('\n');
                    }
                    notes.push_str(&format!("Todoist date: {}", date_raw.trim()));
                    None
                };

                let deadline_raw = get_col(row, "DEADLINE");
                let deadline = parse_todoist_date(&deadline_raw, ctx.today);

                let effort_minutes = parse_todoist_duration(
                    get_col(row, "DURATION").trim(),
                    get_col(row, "DURATION_UNIT").trim(),
                );

                let parent = active_project.map(|project_id| TaskParent::Project {
                    project_id,
                    heading_id: current_heading,
                });

                task_counter += 1;
                let task_id = TaskId::from_uuid(map_todoist_id(
                    ctx,
                    "task",
                    &format!("{task_counter}:{title}"),
                ));

                tasks.push(PendingCsvTask {
                    task_id,
                    title,
                    notes,
                    parent,
                    deadline,
                    effort_minutes,
                    tag_ids,
                    scheduled,
                });
            }
            "meta" | "" => {
                skipped += 1;
            }
            other => {
                skipped += 1;
                warnings.push(format!(
                    "Row {}: skipped unsupported Todoist CSV TYPE '{other}'",
                    row_num + 1
                ));
            }
        }
    }

    let mut actions = Vec::new();
    let tags_count = tag_actions.len();
    let projects_count = project_actions.len();
    let headings_count = heading_actions.len();
    let checklist_count = checklist_actions.len();
    let tasks_count = tasks.len();

    actions.extend(tag_actions);
    actions.extend(project_actions);
    actions.extend(heading_actions);

    let mut plans = Vec::new();
    for task in tasks {
        let processing = if task.parent.is_some() || task.scheduled.is_some() {
            ProcessingState::Processed
        } else {
            ProcessingState::Inbox
        };
        actions.push(DomainAction::CreateTask {
            task_id: task.task_id,
            title: task.title,
            notes: task.notes,
            processing,
            parent: task.parent,
            deadline: task.deadline,
            effort_minutes: task.effort_minutes,
            assignee_id: None,
            source_url: None,
            tag_ids: task.tag_ids,
        });
        if let Some(date) = task.scheduled {
            plans.push((task.task_id, date));
        }
    }

    actions.extend(checklist_actions);

    for (task_id, date) in plans {
        actions.push(DomainAction::AssignPersonalPlan {
            user_id: ctx.user_id,
            task_id,
            planning: PlanningBucket::Scheduled(date),
            evening_intent: false,
            today_order: FieldPatch::Unchanged,
        });
    }

    Ok(ImportPlan {
        preview: ImportPreview {
            areas: 0,
            projects: projects_count,
            headings: headings_count,
            tasks: tasks_count,
            checklist_items: checklist_count,
            tags: tags_count,
            reminders: 0,
            repeat_templates: 0,
            skipped,
            warnings,
        },
        actions,
    })
}

fn map_todoist_csv_priority(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "p1" => Some("p1"),
        "2" | "p2" => Some("p2"),
        "3" | "p3" => Some("p3"),
        _ => None,
    }
}

fn map_todoist_json_priority(priority: Option<u8>) -> Option<&'static str> {
    // Todoist REST/Sync JSON API: 4 = highest (p1), 3 = p2, 2 = p3, 1 = normal.
    match priority {
        Some(4) => Some("p1"),
        Some(3) => Some("p2"),
        Some(2) => Some("p3"),
        _ => None,
    }
}

fn parse_todoist_duration(amount_str: &str, unit_str: &str) -> Option<u16> {
    let amount = amount_str.parse::<u32>().ok()?;
    if amount == 0 {
        return None;
    }
    let minutes = match unit_str.to_ascii_lowercase().as_str() {
        "day" | "days" => amount.saturating_mul(480),
        "hour" | "hours" | "hr" | "h" => amount.saturating_mul(60),
        _ => amount,
    };
    u16::try_from(minutes.min(u32::from(u16::MAX))).ok()
}

// ============================================================================
// Todoist JSON Import
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum StringOrInt {
    Str(String),
    Int(i64),
}

impl StringOrInt {
    fn as_key(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(n) => n.to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TodoistJsonExport {
    #[serde(default)]
    projects: Vec<TodoistJsonProject>,
    #[serde(default)]
    sections: Vec<TodoistJsonSection>,
    #[serde(default)]
    labels: Vec<TodoistJsonLabel>,
    #[serde(default)]
    items: Vec<TodoistJsonTask>,
    #[serde(default)]
    tasks: Vec<TodoistJsonTask>,
    #[serde(default)]
    notes: Vec<TodoistJsonNote>,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonProject {
    id: StringOrInt,
    name: String,
    #[serde(default)]
    is_inbox_project: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonSection {
    id: StringOrInt,
    project_id: StringOrInt,
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonLabel {
    #[serde(default)]
    id: Option<StringOrInt>,
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonDue {
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    string: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonDuration {
    amount: u32,
    #[serde(default)]
    unit: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonTask {
    #[serde(default)]
    id: Option<StringOrInt>,
    #[serde(alias = "title")]
    content: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    project_id: Option<StringOrInt>,
    #[serde(default)]
    section_id: Option<StringOrInt>,
    #[serde(default)]
    parent_id: Option<StringOrInt>,
    #[serde(default)]
    labels: Vec<StringOrInt>,
    #[serde(default)]
    priority: Option<u8>,
    #[serde(default)]
    due: Option<TodoistJsonDue>,
    #[serde(default)]
    deadline: Option<TodoistJsonDue>,
    #[serde(default)]
    duration: Option<TodoistJsonDuration>,
    #[serde(default, alias = "is_completed")]
    checked: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct TodoistJsonNote {
    item_id: StringOrInt,
    content: String,
}

/// Imports a Todoist JSON export (Sync API object, REST API object, or array of tasks)
/// into an [`ImportPlan`].
pub fn import_todoist_json(content: &str, ctx: &ImportContext) -> Result<ImportPlan, ImportError> {
    if content.trim().is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|err| ImportError::InvalidJson(err.to_string()))?;

    let export: TodoistJsonExport = if value.is_array() {
        let tasks: Vec<TodoistJsonTask> = serde_json::from_value(value)
            .map_err(|err| ImportError::InvalidJson(err.to_string()))?;
        TodoistJsonExport {
            tasks,
            ..Default::default()
        }
    } else if value.is_object() {
        let obj = value.as_object().expect("checked is_object");
        if !obj.contains_key("items")
            && !obj.contains_key("tasks")
            && !obj.contains_key("projects")
            && !obj.contains_key("sections")
            && !obj.contains_key("labels")
        {
            return Err(ImportError::Validation(
                "JSON object does not match Todoist export schema".to_string(),
            ));
        }
        serde_json::from_value(value).map_err(|err| ImportError::InvalidJson(err.to_string()))?
    } else {
        return Err(ImportError::Validation(
            "Todoist JSON root must be an object or array".to_string(),
        ));
    };

    let mut tag_ids_by_lower: HashMap<String, TagId> = HashMap::new();
    let mut label_id_to_tag: HashMap<String, TagId> = HashMap::new();
    let mut tag_actions: Vec<DomainAction> = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped = 0usize;

    // 1. Explicit labels.
    for label in &export.labels {
        if let Some(tid) = ensure_tag(ctx, &label.name, &mut tag_ids_by_lower, &mut tag_actions)
            && let Some(ref lid) = label.id
        {
            label_id_to_tag.insert(lid.as_key(), tid);
        }
    }

    // 2. Projects (skip Todoist synthetic Inbox project so inbox tasks stay in OpenDing Inbox).
    let mut project_id_map: HashMap<String, ProjectId> = HashMap::new();
    let mut inbox_project_keys: HashSet<String> = HashSet::new();
    let mut project_actions = Vec::new();

    for proj in &export.projects {
        let key = proj.id.as_key();
        if proj.is_inbox_project || proj.name.trim().eq_ignore_ascii_case("inbox") {
            inbox_project_keys.insert(key);
            continue;
        }
        let title = proj.name.trim();
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        let pid = ProjectId::from_uuid(map_todoist_id(ctx, "project", &key));
        if project_id_map.insert(key, pid).is_none() {
            project_actions.push(DomainAction::CreateProject {
                project_id: pid,
                title: title.to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: Vec::new(),
            });
        }
    }

    // 3. Sections -> Headings.
    let mut heading_map: HashMap<String, (HeadingId, ProjectId)> = HashMap::new();
    let mut heading_actions = Vec::new();

    for sec in &export.sections {
        let title = sec.name.trim();
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        let proj_key = sec.project_id.as_key();
        let Some(&project_id) = project_id_map.get(&proj_key) else {
            skipped += 1;
            warnings.push(format!(
                "Skipped Todoist section '{title}' referencing missing project '{proj_key}'"
            ));
            continue;
        };
        let sec_key = sec.id.as_key();
        let hid = HeadingId::from_uuid(map_todoist_id(ctx, "heading", &sec_key));
        if heading_map.insert(sec_key, (hid, project_id)).is_none() {
            heading_actions.push(DomainAction::CreateHeading {
                heading_id: hid,
                project_id,
                title: title.to_string(),
            });
        }
    }

    // Gather item notes.
    let mut notes_by_item: HashMap<String, Vec<String>> = HashMap::new();
    for note in &export.notes {
        if !note.content.trim().is_empty() {
            notes_by_item
                .entry(note.item_id.as_key())
                .or_default()
                .push(note.content.trim().to_string());
        }
    }

    // Partition top-level tasks vs subtasks.
    let all_items: Vec<TodoistJsonTask> = export.items.into_iter().chain(export.tasks).collect();

    let mut top_level = Vec::new();
    let mut subtasks = Vec::new();
    for item in all_items {
        if item.parent_id.is_some() {
            subtasks.push(item);
        } else {
            top_level.push(item);
        }
    }

    let mut task_id_map: HashMap<String, TaskId> = HashMap::new();
    let mut task_actions = Vec::new();
    let mut plan_actions = Vec::new();
    let mut complete_actions = Vec::new();
    let mut tasks_count = 0usize;

    for (idx, item) in top_level.into_iter().enumerate() {
        let raw_content = item.content.trim();
        if raw_content.is_empty() {
            skipped += 1;
            continue;
        }
        let raw_key = item
            .id
            .as_ref()
            .map(StringOrInt::as_key)
            .unwrap_or_else(|| format!("task-{idx}"));
        let task_id = TaskId::from_uuid(map_todoist_id(ctx, "task", &raw_key));
        task_id_map.insert(raw_key.clone(), task_id);

        let (title, inline_labels) = extract_inline_labels(raw_content);
        let mut tag_ids = Vec::new();
        for lbl in inline_labels {
            if let Some(tid) = ensure_tag(ctx, &lbl, &mut tag_ids_by_lower, &mut tag_actions) {
                tag_ids.push(tid);
            }
        }
        for lbl in &item.labels {
            let lkey = lbl.as_key();
            if let Some(&tid) = label_id_to_tag.get(&lkey) {
                tag_ids.push(tid);
            } else if let Some(tid) =
                ensure_tag(ctx, &lkey, &mut tag_ids_by_lower, &mut tag_actions)
            {
                tag_ids.push(tid);
            }
        }
        if let Some(p_tag) = map_todoist_json_priority(item.priority)
            && let Some(tid) = ensure_tag(ctx, p_tag, &mut tag_ids_by_lower, &mut tag_actions)
        {
            tag_ids.push(tid);
        }

        let parent = if let Some(ref sec_id) = item.section_id
            && let Some(&(heading_id, project_id)) = heading_map.get(&sec_id.as_key())
        {
            Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            })
        } else if let Some(ref proj_id) = item.project_id {
            let pkey = proj_id.as_key();
            if inbox_project_keys.contains(&pkey) {
                None
            } else {
                project_id_map
                    .get(&pkey)
                    .copied()
                    .map(|project_id| TaskParent::Project {
                        project_id,
                        heading_id: None,
                    })
            }
        } else {
            None
        };

        let scheduled = item.due.as_ref().and_then(|d| {
            d.date
                .as_deref()
                .and_then(|s| parse_todoist_date(s, ctx.today))
                .or_else(|| {
                    d.string
                        .as_deref()
                        .and_then(|s| parse_todoist_date(s, ctx.today))
                })
        });
        let deadline = item
            .deadline
            .as_ref()
            .and_then(|d| d.date.as_deref())
            .and_then(|s| parse_todoist_date(s, ctx.today));
        let effort_minutes = item
            .duration
            .as_ref()
            .and_then(|d| parse_todoist_duration(&d.amount.to_string(), &d.unit));

        let mut notes = item.description.unwrap_or_default().trim().to_string();
        if let Some(extra) = notes_by_item.remove(&raw_key) {
            for chunk in extra {
                if !notes.is_empty() {
                    notes.push_str("\n\n");
                }
                notes.push_str(&chunk);
            }
        }

        let processing = if parent.is_some() || scheduled.is_some() || item.checked {
            ProcessingState::Processed
        } else {
            ProcessingState::Inbox
        };

        task_actions.push(DomainAction::CreateTask {
            task_id,
            title,
            notes,
            processing,
            parent,
            deadline,
            effort_minutes,
            assignee_id: None,
            source_url: None,
            tag_ids,
        });

        if let Some(date) = scheduled {
            plan_actions.push(DomainAction::AssignPersonalPlan {
                user_id: ctx.user_id,
                task_id,
                planning: PlanningBucket::Scheduled(date),
                evening_intent: false,
                today_order: FieldPatch::Unchanged,
            });
        }
        if item.checked {
            complete_actions.push(DomainAction::CompleteTask {
                task_id,
                completed_by: ctx.user_id,
            });
        }
        tasks_count += 1;
    }

    // Map subtasks to ChecklistItems (or top-level tasks with warning if parent is nested/missing).
    let mut checklist_actions = Vec::new();
    for (idx, sub) in subtasks.into_iter().enumerate() {
        let text = sub.content.trim();
        if text.is_empty() {
            skipped += 1;
            continue;
        }
        let parent_key = sub
            .parent_id
            .as_ref()
            .map(StringOrInt::as_key)
            .unwrap_or_default();
        if let Some(&parent_task_id) = task_id_map.get(&parent_key) {
            let sub_key = sub
                .id
                .as_ref()
                .map(StringOrInt::as_key)
                .unwrap_or_else(|| format!("sub-{idx}"));
            let item_id = ChecklistItemId::from_uuid(map_todoist_id(ctx, "checklist", &sub_key));
            let (clean_text, _) = extract_inline_labels(text);
            checklist_actions.push(DomainAction::UpsertChecklistItem {
                item_id,
                task_id: parent_task_id,
                text: clean_text,
                completed: sub.checked,
            });
        } else {
            // Deeply nested subtask or missing parent: flatten to task with warning.
            let sub_key = sub
                .id
                .as_ref()
                .map(StringOrInt::as_key)
                .unwrap_or_else(|| format!("sub-flat-{idx}"));
            let task_id = TaskId::from_uuid(map_todoist_id(ctx, "task", &sub_key));
            let (title, _) = extract_inline_labels(text);
            warnings.push(format!(
                "Flattened nested Todoist subtask '{title}' into top-level task"
            ));
            task_actions.push(DomainAction::CreateTask {
                task_id,
                title,
                notes: sub.description.unwrap_or_default(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: Vec::new(),
            });
            if sub.checked {
                complete_actions.push(DomainAction::CompleteTask {
                    task_id,
                    completed_by: ctx.user_id,
                });
            }
            tasks_count += 1;
        }
    }

    let tags_count = tag_actions.len();
    let projects_count = project_actions.len();
    let headings_count = heading_actions.len();
    let checklist_count = checklist_actions.len();

    let mut actions = Vec::new();
    actions.extend(tag_actions);
    actions.extend(project_actions);
    actions.extend(heading_actions);
    actions.extend(task_actions);
    actions.extend(checklist_actions);
    actions.extend(plan_actions);
    actions.extend(complete_actions);

    Ok(ImportPlan {
        preview: ImportPreview {
            areas: 0,
            projects: projects_count,
            headings: headings_count,
            tasks: tasks_count,
            checklist_items: checklist_count,
            tags: tags_count,
            reminders: 0,
            repeat_templates: 0,
            skipped,
            warnings,
        },
        actions,
    })
}
