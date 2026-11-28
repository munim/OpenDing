//! Indented Markdown importer (`- [ ]` / `- [x]` / `- [-]` / `* [ ]` + `# Area` /
//! `## Project` / `### Heading`) and clean symmetrical Markdown tree exporter
//! (`Area -> Project -> Heading -> Task -> Checklist -> Notes`).

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use uuid::Uuid;

use crate::action::{DomainAction, FieldPatch};
use crate::calendar::CalendarDate;
use crate::import_export::{ImportContext, ImportError, ImportMode, ImportPlan, ImportPreview};
use crate::model::{
    AreaId, ChecklistItem, ChecklistItemId, Heading, HeadingId, LifecycleState, OrderContext,
    PlanningBucket, ProcessingState, Project, ProjectId, Snapshot, TagId, Task, TaskId, TaskParent,
    UserId, UserTaskPlan,
};

/// Fixed UUIDv5 namespace for Markdown imports.
const MARKDOWN_UUID_NAMESPACE: Uuid = Uuid::from_bytes([
    0x6d, 0x64, 0x2d, 0x69, 0x6d, 0x70, 0x4f, 0x72, 0x94, 0x54, 0x2d, 0x6f, 0x70, 0x65, 0x6e, 0x64,
]);

fn map_md_id(ctx: &ImportContext, kind: &str, key: &str) -> Uuid {
    let full = match ctx.mode {
        ImportMode::Merge => format!("{}:{kind}:{key}", ctx.merge_seed),
        ImportMode::Replace => format!("replace:{kind}:{key}"),
    };
    Uuid::new_v5(&MARKDOWN_UUID_NAMESPACE, full.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckboxState {
    Open,
    Completed,
    Canceled,
}

#[derive(Debug, Clone)]
struct ParsedTask {
    task_id: TaskId,
    title: String,
    notes: Vec<String>,
    parent: Option<TaskParent>,
    deadline: Option<CalendarDate>,
    scheduled: Option<CalendarDate>,
    effort_minutes: Option<u16>,
    tag_ids: Vec<TagId>,
    state: CheckboxState,
    indent: usize,
    checklist: Vec<(ChecklistItemId, String, bool)>,
}

#[derive(Debug, Clone)]
struct ParsedProject {
    project_id: ProjectId,
    title: String,
    notes: Vec<String>,
    area_id: Option<AreaId>,
}

/// Parses an indented Markdown task document into dependency-ordered [`DomainAction`]s
/// and an [`ImportPreview`].
///
/// Supported syntax:
/// - `# Area Name` -> Area
/// - `## Project Name` -> Project (under current Area if any, otherwise standalone)
/// - `### Heading Name` -> Heading (under current Project)
/// - `- [ ] Task`, `- [x] Completed`, `- [-] Canceled`, `* [ ] Task` -> Task
/// - Indented `- [ ]` / `- [x]` / `* [ ]` beneath a task -> Checklist Item
/// - Indented `> note` beneath a task -> Task note line
/// - Inline tokens: `#tag`, `due:YYYY-MM-DD`, `when:YYYY-MM-DD`, `~30m`, `~2h`
pub fn parse_markdown(input: &str, ctx: &ImportContext) -> Result<ImportPlan, ImportError> {
    if input.trim().is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let mut areas: Vec<(AreaId, String)> = Vec::new();
    let mut area_by_lower: HashMap<String, AreaId> = HashMap::new();
    let mut projects: Vec<ParsedProject> = Vec::new();
    let mut project_idx_by_key: HashMap<(Option<AreaId>, String), usize> = HashMap::new();
    let mut headings: Vec<(HeadingId, ProjectId, String)> = Vec::new();
    let mut tasks: Vec<ParsedTask> = Vec::new();
    let mut tags: Vec<(TagId, String)> = Vec::new();
    let mut tag_by_lower: HashMap<String, TagId> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut skipped = 0usize;

    let mut current_area: Option<AreaId> = None;
    let mut current_project_idx: Option<usize> = None;
    let mut current_heading: Option<HeadingId> = None;
    let mut in_task_block = false;
    let mut seen_code_fence = false;

    let mut heading_counter = 0usize;
    let mut task_counter = 0usize;
    let mut checklist_counter = 0usize;

    let ensure_tag = |raw: &str,
                      tag_by_lower: &mut HashMap<String, TagId>,
                      tags: &mut Vec<(TagId, String)>|
     -> Option<TagId> {
        let clean = raw.trim().trim_start_matches('#');
        if clean.is_empty() {
            return None;
        }
        let lower = clean.to_ascii_lowercase();
        if let Some(&id) = tag_by_lower.get(&lower) {
            return Some(id);
        }
        let id = TagId::from_uuid(map_md_id(ctx, "tag", &lower));
        tag_by_lower.insert(lower, id);
        tags.push((id, clean.to_string()));
        Some(id)
    };

    for (line_idx, raw_line) in input.lines().enumerate() {
        let line_no = line_idx + 1;
        let trimmed = raw_line.trim();

        if trimmed.starts_with("```") {
            seen_code_fence = !seen_code_fence;
            if in_task_block && let Some(task) = tasks.last_mut() {
                task.notes.push(trimmed.to_string());
            }
            continue;
        }

        if seen_code_fence {
            if in_task_block && let Some(task) = tasks.last_mut() {
                task.notes.push(raw_line.trim_end().to_string());
            } else if let Some(pidx) = current_project_idx {
                projects[pidx].notes.push(raw_line.trim_end().to_string());
            }
            continue;
        }

        if trimmed.is_empty() {
            continue;
        }

        // Heading detection (`# Area`, `## Project`, `### Heading`).
        if let Some(title) = trimmed.strip_prefix("### ") {
            let title = title.trim();
            if title.is_empty() {
                skipped += 1;
                continue;
            }
            let pid = if let Some(pidx) = current_project_idx {
                projects[pidx].project_id
            } else {
                warnings.push(format!(
                    "Line {line_no}: heading '{title}' had no parent ## Project; created 'Imported Project'"
                ));
                let fallback_key = (current_area, "imported project".to_string());
                let pidx = if let Some(&idx) = project_idx_by_key.get(&fallback_key) {
                    idx
                } else {
                    let pid = ProjectId::from_uuid(map_md_id(
                        ctx,
                        "project",
                        &format!("{:?}:imported project", current_area),
                    ));
                    let idx = projects.len();
                    projects.push(ParsedProject {
                        project_id: pid,
                        title: "Imported Project".to_string(),
                        notes: Vec::new(),
                        area_id: current_area,
                    });
                    project_idx_by_key.insert(fallback_key, idx);
                    idx
                };
                current_project_idx = Some(pidx);
                projects[pidx].project_id
            };
            heading_counter += 1;
            let hid = HeadingId::from_uuid(map_md_id(
                ctx,
                "heading",
                &format!("{heading_counter}:{pid}:{title}"),
            ));
            headings.push((hid, pid, title.to_string()));
            current_heading = Some(hid);
            in_task_block = false;
            continue;
        }

        if let Some(title) = trimmed.strip_prefix("## ") {
            let title = title.trim();
            if title.is_empty() {
                skipped += 1;
                continue;
            }
            let key = (current_area, title.to_ascii_lowercase());
            let pidx = if let Some(&existing_idx) = project_idx_by_key.get(&key) {
                existing_idx
            } else {
                let pid = ProjectId::from_uuid(map_md_id(
                    ctx,
                    "project",
                    &format!("{:?}:{}", current_area, title.to_ascii_lowercase()),
                ));
                let idx = projects.len();
                projects.push(ParsedProject {
                    project_id: pid,
                    title: title.to_string(),
                    notes: Vec::new(),
                    area_id: current_area,
                });
                project_idx_by_key.insert(key, idx);
                idx
            };
            current_project_idx = Some(pidx);
            current_heading = None;
            in_task_block = false;
            continue;
        }

        if let Some(title) = trimmed.strip_prefix("# ") {
            let title = title.trim();
            if title.is_empty() {
                skipped += 1;
                continue;
            }
            let lower = title.to_ascii_lowercase();
            let aid = if let Some(&existing_id) = area_by_lower.get(&lower) {
                existing_id
            } else {
                let id = AreaId::from_uuid(map_md_id(ctx, "area", &lower));
                area_by_lower.insert(lower, id);
                areas.push((id, title.to_string()));
                id
            };
            current_area = Some(aid);
            current_project_idx = None;
            current_heading = None;
            in_task_block = false;
            continue;
        }

        // Checkbox item (`- [ ]`, `- [x]`, `- [X]`, `- [-]`, `* [ ]`, `* [x]`, `* [-]`).
        let indent = leading_indent(raw_line);
        if let Some((state, body)) = parse_checkbox_line(trimmed) {
            if body.is_empty() {
                skipped += 1;
                continue;
            }

            // Indented checkbox beneath an active task becomes a checklist item.
            if in_task_block
                && let Some(parent_task) = tasks.last_mut()
                && indent > parent_task.indent
            {
                checklist_counter += 1;
                let item_id = ChecklistItemId::from_uuid(map_md_id(
                    ctx,
                    "checklist",
                    &format!("{checklist_counter}:{body}"),
                ));
                parent_task.checklist.push((
                    item_id,
                    body.to_string(),
                    state == CheckboxState::Completed,
                ));
                continue;
            }

            let (clean_title, meta) = parse_inline_task_meta(body);
            if clean_title.is_empty() {
                skipped += 1;
                continue;
            }
            let mut tag_ids = Vec::new();
            for raw_tag in meta.tags {
                if let Some(tid) = ensure_tag(&raw_tag, &mut tag_by_lower, &mut tags) {
                    tag_ids.push(tid);
                }
            }

            let parent = if let Some(pidx) = current_project_idx {
                Some(TaskParent::Project {
                    project_id: projects[pidx].project_id,
                    heading_id: current_heading,
                })
            } else {
                current_area.map(TaskParent::Area)
            };

            task_counter += 1;
            let task_id = TaskId::from_uuid(map_md_id(
                ctx,
                "task",
                &format!("{task_counter}:{clean_title}"),
            ));

            tasks.push(ParsedTask {
                task_id,
                title: clean_title,
                notes: Vec::new(),
                parent,
                deadline: meta.deadline,
                scheduled: meta.scheduled,
                effort_minutes: meta.effort_minutes,
                tag_ids,
                state,
                indent,
                checklist: Vec::new(),
            });
            in_task_block = true;
            continue;
        }

        // Indented blockquote note (`> ...`) or indented text under current task.
        if in_task_block && let Some(task) = tasks.last_mut() {
            if let Some(quoted) = trimmed.strip_prefix('>') {
                task.notes.push(quoted.trim_start().to_string());
                continue;
            }
            if indent > task.indent {
                task.notes.push(trimmed.to_string());
                continue;
            }
        }

        // Notes under a Project header before tasks begin.
        if !in_task_block && let Some(pidx) = current_project_idx {
            let note_line = trimmed
                .strip_prefix('>')
                .map(str::trim_start)
                .unwrap_or(trimmed);
            projects[pidx].notes.push(note_line.to_string());
            continue;
        }

        skipped += 1;
    }

    if areas.is_empty() && projects.is_empty() && headings.is_empty() && tasks.is_empty() {
        return Err(ImportError::InvalidMarkdown(
            "no Markdown headings or task items (- [ ] / - [x] / * [ ]) found".to_string(),
        ));
    }

    let mut actions = Vec::new();
    let tags_count = tags.len();
    let areas_count = areas.len();
    let projects_count = projects.len();
    let headings_count = headings.len();
    let tasks_count = tasks.len();
    let mut checklist_count = 0usize;

    for (tag_id, name) in tags {
        actions.push(DomainAction::UpsertTag {
            tag_id,
            name,
            parent_id: None,
            shortcut_slot: None,
        });
    }

    for (area_id, name) in areas {
        actions.push(DomainAction::CreateArea {
            area_id,
            name,
            tag_ids: Vec::new(),
        });
    }

    for proj in projects {
        actions.push(DomainAction::CreateProject {
            project_id: proj.project_id,
            title: proj.title,
            notes: proj.notes.join("\n"),
            area_id: proj.area_id,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: Vec::new(),
        });
    }

    for (heading_id, project_id, title) in headings {
        actions.push(DomainAction::CreateHeading {
            heading_id,
            project_id,
            title,
        });
    }

    let mut checklist_actions = Vec::new();
    let mut plan_actions = Vec::new();
    let mut lifecycle_actions = Vec::new();

    for task in tasks {
        let processing = if task.parent.is_some()
            || task.scheduled.is_some()
            || task.state != CheckboxState::Open
        {
            ProcessingState::Processed
        } else {
            ProcessingState::Inbox
        };

        actions.push(DomainAction::CreateTask {
            task_id: task.task_id,
            title: task.title,
            notes: task.notes.join("\n"),
            processing,
            parent: task.parent,
            deadline: task.deadline,
            effort_minutes: task.effort_minutes,
            assignee_id: None,
            source_url: None,
            tag_ids: task.tag_ids,
        });

        for (item_id, text, completed) in task.checklist {
            checklist_count += 1;
            checklist_actions.push(DomainAction::UpsertChecklistItem {
                item_id,
                task_id: task.task_id,
                text,
                completed,
            });
        }

        if let Some(date) = task.scheduled {
            plan_actions.push(DomainAction::AssignPersonalPlan {
                user_id: ctx.user_id,
                task_id: task.task_id,
                planning: PlanningBucket::Scheduled(date),
                evening_intent: false,
                today_order: FieldPatch::Unchanged,
            });
        }

        match task.state {
            CheckboxState::Open => {}
            CheckboxState::Completed => {
                lifecycle_actions.push(DomainAction::CompleteTask {
                    task_id: task.task_id,
                    completed_by: ctx.user_id,
                });
            }
            CheckboxState::Canceled => {
                lifecycle_actions.push(DomainAction::CancelTask {
                    task_id: task.task_id,
                });
            }
        }
    }

    actions.extend(checklist_actions);
    actions.extend(plan_actions);
    actions.extend(lifecycle_actions);

    Ok(ImportPlan {
        preview: ImportPreview {
            areas: areas_count,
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

fn leading_indent(line: &str) -> usize {
    let mut width = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => width += 1,
            '\t' => width += 4,
            _ => break,
        }
    }
    width
}

fn parse_checkbox_line(trimmed: &str) -> Option<(CheckboxState, &str)> {
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?;
    if let Some(body) = rest.strip_prefix("[ ] ") {
        return Some((CheckboxState::Open, body.trim()));
    }
    if let Some(body) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        return Some((CheckboxState::Completed, body.trim()));
    }
    if let Some(body) = rest.strip_prefix("[-] ") {
        return Some((CheckboxState::Canceled, body.trim()));
    }
    None
}

#[derive(Debug, Default)]
struct InlineTaskMeta {
    tags: Vec<String>,
    deadline: Option<CalendarDate>,
    scheduled: Option<CalendarDate>,
    effort_minutes: Option<u16>,
}

fn parse_inline_task_meta(raw: &str) -> (String, InlineTaskMeta) {
    let mut meta = InlineTaskMeta::default();
    let mut kept: Vec<&str> = Vec::new();
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let mut idx = 0;

    while idx < tokens.len() {
        let tok = tokens[idx];
        if let Some(rest) = tok.strip_prefix('#')
            && !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/'))
        {
            meta.tags.push(rest.to_string());
            idx += 1;
            continue;
        }
        if let Some(date_str) = tok.strip_prefix("due:")
            && let Ok(date) = CalendarDate::from_str(date_str)
        {
            meta.deadline = Some(date);
            idx += 1;
            continue;
        }
        if let Some(date_str) = tok.strip_prefix("when:")
            && let Ok(date) = CalendarDate::from_str(date_str)
        {
            meta.scheduled = Some(date);
            idx += 1;
            continue;
        }
        if let Some(effort_str) = tok.strip_prefix('~')
            && let Some(mins) = parse_effort_token(effort_str)
        {
            meta.effort_minutes = Some(mins);
            idx += 1;
            continue;
        }
        kept.push(tok);
        idx += 1;
    }

    (kept.join(" "), meta)
}

fn parse_effort_token(raw: &str) -> Option<u16> {
    if let Some(num) = raw.strip_suffix('m') {
        return num.parse::<u16>().ok().filter(|&v| v > 0);
    }
    if let Some(num) = raw.strip_suffix('h') {
        return num
            .parse::<u16>()
            .ok()
            .filter(|&v| v > 0)
            .and_then(|h| h.checked_mul(60));
    }
    None
}

// ============================================================================
// Clean Markdown Tree Exporter (Area -> Project -> Heading -> Task -> Checklist -> Notes)
// ============================================================================

/// Exports a [`Snapshot`] as a clean, deterministic Markdown tree organized by
/// `Area -> Project -> Heading -> Task -> Checklist -> Notes`.
///
/// Output is round-trip compatible with [`parse_markdown`].
#[must_use]
pub fn export_markdown_tree(snapshot: &Snapshot, user_id: Option<UserId>) -> String {
    let tag_names: HashMap<TagId, &str> = snapshot
        .tags
        .iter()
        .map(|t| (t.id, t.name.as_str()))
        .collect();

    let plan_by_task: HashMap<TaskId, &UserTaskPlan> = snapshot
        .user_task_plans
        .iter()
        .filter(|p| user_id.is_none_or(|uid| p.user_id == uid))
        .map(|p| (p.task_id, p))
        .collect();

    let checklist_order: HashMap<(TaskId, Uuid), &str> = snapshot
        .order_entries
        .iter()
        .filter_map(|o| match o.context {
            OrderContext::Checklist(tid) => Some(((tid, o.item_id), o.position.as_str())),
            _ => None,
        })
        .collect();

    let mut checklist_by_task: HashMap<TaskId, Vec<&ChecklistItem>> = HashMap::new();
    for item in &snapshot.checklist_items {
        checklist_by_task
            .entry(item.task_id)
            .or_default()
            .push(item);
    }
    for (tid, items) in &mut checklist_by_task {
        items.sort_by(|a, b| {
            let ka = checklist_order.get(&(*tid, a.id.as_uuid())).copied();
            let kb = checklist_order.get(&(*tid, b.id.as_uuid())).copied();
            ka.cmp(&kb)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    let active_tasks: Vec<&Task> = snapshot.tasks.iter().filter(|t| !t.is_trashed()).collect();
    let active_projects: Vec<&Project> = snapshot
        .projects
        .iter()
        .filter(|p| p.trashed_at.is_none())
        .collect();

    let mut headings_by_project: HashMap<ProjectId, Vec<&Heading>> = HashMap::new();
    for h in &snapshot.headings {
        if h.archived_at.is_none() {
            headings_by_project.entry(h.project_id).or_default().push(h);
        }
    }
    for list in headings_by_project.values_mut() {
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    let mut lines: Vec<String> = Vec::new();

    // 1. Top-level Inbox / unparented tasks.
    let mut unparented: Vec<&Task> = active_tasks
        .iter()
        .copied()
        .filter(|t| t.parent.is_none())
        .collect();
    unparented.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    if !unparented.is_empty() {
        for task in unparented {
            render_task(
                task,
                &plan_by_task,
                &tag_names,
                &checklist_by_task,
                &mut lines,
            );
        }
        lines.push(String::new());
    }

    // 2. Standalone Projects (no parent Area).
    let mut standalone_projects: Vec<&Project> = active_projects
        .iter()
        .copied()
        .filter(|p| p.area_id.is_none())
        .collect();
    standalone_projects.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
    for project in standalone_projects {
        render_project(
            project,
            &active_tasks,
            &headings_by_project,
            &plan_by_task,
            &tag_names,
            &checklist_by_task,
            &mut lines,
        );
    }

    // 3. Areas -> Direct Area Tasks -> Area Projects -> Headings -> Tasks -> Checklists -> Notes.
    let mut sorted_areas: BTreeMap<(&str, AreaId), &crate::model::Area> = BTreeMap::new();
    for area in &snapshot.areas {
        sorted_areas.insert((area.name.as_str(), area.id), area);
    }

    for area in sorted_areas.into_values() {
        lines.push(format!("# {}", area.name));
        lines.push(String::new());

        let mut area_tasks: Vec<&Task> = active_tasks
            .iter()
            .copied()
            .filter(|t| matches!(t.parent, Some(TaskParent::Area(aid)) if aid == area.id))
            .collect();
        area_tasks.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        if !area_tasks.is_empty() {
            for task in area_tasks {
                render_task(
                    task,
                    &plan_by_task,
                    &tag_names,
                    &checklist_by_task,
                    &mut lines,
                );
            }
            lines.push(String::new());
        }

        let mut area_projects: Vec<&Project> = active_projects
            .iter()
            .copied()
            .filter(|p| p.area_id == Some(area.id))
            .collect();
        area_projects.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
        for project in area_projects {
            render_project(
                project,
                &active_tasks,
                &headings_by_project,
                &plan_by_task,
                &tag_names,
                &checklist_by_task,
                &mut lines,
            );
        }
    }

    let mut rendered = lines.join("\n").trim_end().to_string();
    if !rendered.is_empty() {
        rendered.push('\n');
    }
    rendered
}

fn render_project(
    project: &Project,
    active_tasks: &[&Task],
    headings_by_project: &HashMap<ProjectId, Vec<&Heading>>,
    plan_by_task: &HashMap<TaskId, &UserTaskPlan>,
    tag_names: &HashMap<TagId, &str>,
    checklist_by_task: &HashMap<TaskId, Vec<&ChecklistItem>>,
    lines: &mut Vec<String>,
) {
    lines.push(format!("## {}", project.title));
    lines.push(String::new());

    if !project.notes.trim().is_empty() {
        for note_line in project.notes.trim().lines() {
            lines.push(note_line.to_string());
        }
        lines.push(String::new());
    }

    let mut direct_tasks: Vec<&Task> = active_tasks
        .iter()
        .copied()
        .filter(|t| {
            matches!(
                t.parent,
                Some(TaskParent::Project {
                    project_id,
                    heading_id: None
                }) if project_id == project.id
            )
        })
        .collect();
    direct_tasks.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    if !direct_tasks.is_empty() {
        for task in direct_tasks {
            render_task(task, plan_by_task, tag_names, checklist_by_task, lines);
        }
        lines.push(String::new());
    }

    if let Some(proj_headings) = headings_by_project.get(&project.id) {
        for heading in proj_headings {
            lines.push(format!("### {}", heading.title));
            lines.push(String::new());

            let mut heading_tasks: Vec<&Task> = active_tasks
                .iter()
                .copied()
                .filter(|t| {
                    matches!(
                        t.parent,
                        Some(TaskParent::Project {
                            project_id,
                            heading_id: Some(hid)
                        }) if project_id == project.id && hid == heading.id
                    )
                })
                .collect();
            heading_tasks.sort_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            if !heading_tasks.is_empty() {
                for task in heading_tasks {
                    render_task(task, plan_by_task, tag_names, checklist_by_task, lines);
                }
                lines.push(String::new());
            }
        }
    }
}

fn render_task(
    task: &Task,
    plan_by_task: &HashMap<TaskId, &UserTaskPlan>,
    tag_names: &HashMap<TagId, &str>,
    checklist_by_task: &HashMap<TaskId, Vec<&ChecklistItem>>,
    lines: &mut Vec<String>,
) {
    let checkbox = match task.lifecycle {
        LifecycleState::Open => "[ ]",
        LifecycleState::Completed { .. } => "[x]",
        LifecycleState::Canceled { .. } => "[-]",
    };

    let mut suffix = String::new();
    if let Some(plan) = plan_by_task.get(&task.id)
        && let PlanningBucket::Scheduled(date) = plan.planning
    {
        suffix.push_str(&format!(" when:{date}"));
    }
    if let Some(deadline) = task.deadline {
        suffix.push_str(&format!(" due:{deadline}"));
    }
    if let Some(mins) = task.effort_minutes
        && mins > 0
    {
        if mins >= 60 && mins % 60 == 0 {
            suffix.push_str(&format!(" ~{}h", mins / 60));
        } else {
            suffix.push_str(&format!(" ~{mins}m"));
        }
    }
    for tid in &task.tag_ids {
        if let Some(name) = tag_names.get(tid) {
            let clean = name.trim_start_matches('#');
            if !clean.is_empty() && !clean.contains(char::is_whitespace) {
                suffix.push_str(&format!(" #{clean}"));
            }
        }
    }

    lines.push(format!("- {checkbox} {}{suffix}", task.title));

    if !task.notes.trim().is_empty() {
        for note_line in task.notes.trim().lines() {
            if note_line.is_empty() {
                lines.push("  >".to_string());
            } else {
                lines.push(format!("  > {note_line}"));
            }
        }
    }

    if let Some(items) = checklist_by_task.get(&task.id) {
        for item in items {
            let mark = if item.completed { "x" } else { " " };
            lines.push(format!("  - [{mark}] {}", item.text));
        }
    }
}
