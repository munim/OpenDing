//! Lossless portable backup format (`opending-backup-v1`), strict schema and
//! referential-integrity validation, conflict-safe deterministic UUID remapping,
//! and dependency-ordered [`DomainAction`] batch generation.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::action::{DomainAction, FieldPatch, TagTarget};
use crate::import_export::{ImportContext, ImportError, ImportMode, ImportPlan, ImportPreview};
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId, Heading, HeadingId,
    LifecycleState, MonthlyDayRule, OccurrenceMeta, OrderContext, OrderEntry, PlanningBucket,
    Project, ProjectId, Reminder, ReminderId, ReminderState, RepeatCadence, RepeatTemplate,
    RepeatTemplateId, ShareRole, ShareScope, Snapshot, Tag, TagId, Task, TaskId, TaskParent,
    Timestamp, UserId, UserTaskPlan,
};

/// Canonical format tag for OpenDing portable JSON backups.
pub const PORTABLE_BACKUP_FORMAT: &str = "opending-backup-v1";

/// Current schema version for [`PortableBackupV1`].
pub const PORTABLE_BACKUP_SCHEMA_VERSION: u32 = 1;

/// Fixed UUIDv5 namespace used for deterministic ID remapping during Merge imports.
pub const OPENDING_IMPORT_REMAP_NAMESPACE: Uuid = Uuid::from_bytes([
    0x4d, 0x34, 0x07, 0x9b, 0x1e, 0x62, 0x4a, 0x81, 0x9f, 0x0c, 0x33, 0x55, 0x77, 0x99, 0xbb, 0xdd,
]);

/// Lossless, portable OpenDing workspace backup (`opending-backup-v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBackupV1 {
    /// Format identifier (`"opending-backup-v1"`).
    pub format: String,
    /// Schema version (`1`).
    pub schema_version: u32,
    /// Export timestamp in UTC epoch milliseconds.
    pub exported_at: Timestamp,
    /// All Areas of responsibility.
    #[serde(default)]
    pub areas: Vec<Area>,
    /// All Projects.
    #[serde(default)]
    pub projects: Vec<Project>,
    /// All Project section Headings.
    #[serde(default)]
    pub headings: Vec<Heading>,
    /// All Tasks.
    #[serde(default)]
    pub tasks: Vec<Task>,
    /// All Checklist items.
    #[serde(default)]
    pub checklist_items: Vec<ChecklistItem>,
    /// All hierarchical Tags.
    #[serde(default)]
    pub tags: Vec<Tag>,
    /// All Reminders.
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    /// All Repeat Templates.
    #[serde(default)]
    pub repeat_templates: Vec<RepeatTemplate>,
    /// Per-user Personal Today Overlay records.
    #[serde(default)]
    pub user_task_plans: Vec<UserTaskPlan>,
    /// Manual ordering entries.
    #[serde(default)]
    pub order_entries: Vec<OrderEntry>,
    /// External system links.
    #[serde(default)]
    pub external_refs: Vec<ExternalRef>,
}

impl PortableBackupV1 {
    /// Constructs a [`PortableBackupV1`] losslessly from a [`Snapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: &Snapshot, exported_at: Timestamp) -> Self {
        Self {
            format: PORTABLE_BACKUP_FORMAT.to_string(),
            schema_version: PORTABLE_BACKUP_SCHEMA_VERSION,
            exported_at,
            areas: snapshot.areas.clone(),
            projects: snapshot.projects.clone(),
            headings: snapshot.headings.clone(),
            tasks: snapshot.tasks.clone(),
            checklist_items: snapshot.checklist_items.clone(),
            tags: snapshot.tags.clone(),
            reminders: snapshot.reminders.clone(),
            repeat_templates: snapshot.repeat_templates.clone(),
            user_task_plans: snapshot.user_task_plans.clone(),
            order_entries: snapshot.order_entries.clone(),
            external_refs: snapshot.external_refs.clone(),
        }
    }

    /// Converts this backup back into a [`Snapshot`] (with empty `share_grants`).
    #[must_use]
    pub fn to_snapshot(&self) -> Snapshot {
        Snapshot {
            tasks: self.tasks.clone(),
            user_task_plans: self.user_task_plans.clone(),
            projects: self.projects.clone(),
            areas: self.areas.clone(),
            headings: self.headings.clone(),
            checklist_items: self.checklist_items.clone(),
            tags: self.tags.clone(),
            reminders: self.reminders.clone(),
            repeat_templates: self.repeat_templates.clone(),
            order_entries: self.order_entries.clone(),
            external_refs: self.external_refs.clone(),
            share_grants: Vec::new(),
        }
    }

    /// Serializes this backup to pretty-printed UTF-8 JSON.
    pub fn to_json_pretty(&self) -> Result<String, ImportError> {
        serde_json::to_string_pretty(self).map_err(|err| ImportError::InvalidJson(err.to_string()))
    }

    /// Parses and strictly validates a [`PortableBackupV1`] from a JSON string.
    pub fn from_json_str(raw: &str) -> Result<Self, ImportError> {
        if raw.trim().is_empty() {
            return Err(ImportError::EmptyInput);
        }
        let backup: Self =
            serde_json::from_str(raw).map_err(|err| ImportError::InvalidJson(err.to_string()))?;
        backup.validate()?;
        Ok(backup)
    }

    /// Strictly validates schema metadata, field invariants, uniqueness, and
    /// referential integrity across all collections.
    pub fn validate(&self) -> Result<(), ImportError> {
        if self.format != PORTABLE_BACKUP_FORMAT {
            return Err(ImportError::InvalidFormat {
                expected: PORTABLE_BACKUP_FORMAT,
                actual: self.format.clone(),
            });
        }
        if self.schema_version != PORTABLE_BACKUP_SCHEMA_VERSION {
            return Err(ImportError::UnsupportedSchemaVersion(self.schema_version));
        }

        let mut tag_ids = HashSet::with_capacity(self.tags.len());
        let mut tag_parents: HashMap<TagId, Option<TagId>> =
            HashMap::with_capacity(self.tags.len());
        for tag in &self.tags {
            if tag.name.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "tag {} has empty name",
                    tag.id
                )));
            }
            if let Some(slot) = tag.shortcut_slot
                && !(1..=9).contains(&slot)
            {
                return Err(ImportError::Validation(format!(
                    "tag {} has invalid shortcut_slot {slot}",
                    tag.id
                )));
            }
            if !tag_ids.insert(tag.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate tag id {}",
                    tag.id
                )));
            }
            tag_parents.insert(tag.id, tag.parent_id);
        }

        // Validate tag parent references and acyclicity.
        for tag in &self.tags {
            if let Some(pid) = tag.parent_id {
                if !tag_ids.contains(&pid) {
                    return Err(ImportError::Validation(format!(
                        "tag {} references missing parent tag {pid}",
                        tag.id
                    )));
                }
                let mut cursor = Some(pid);
                let mut visited = HashSet::new();
                visited.insert(tag.id);
                while let Some(curr) = cursor {
                    if !visited.insert(curr) {
                        return Err(ImportError::Validation(format!(
                            "tag hierarchy cycle detected involving tag {}",
                            tag.id
                        )));
                    }
                    cursor = tag_parents.get(&curr).copied().flatten();
                }
            }
        }

        let mut area_ids = HashSet::with_capacity(self.areas.len());
        for area in &self.areas {
            if area.name.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "area {} has empty name",
                    area.id
                )));
            }
            if !area_ids.insert(area.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate area id {}",
                    area.id
                )));
            }
            for tid in &area.tag_ids {
                if !tag_ids.contains(tid) {
                    return Err(ImportError::Validation(format!(
                        "area {} references missing tag {tid}",
                        area.id
                    )));
                }
            }
        }

        let mut project_ids = HashSet::with_capacity(self.projects.len());
        for project in &self.projects {
            if project.title.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "project {} has empty title",
                    project.id
                )));
            }
            if !project_ids.insert(project.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate project id {}",
                    project.id
                )));
            }
            if let Some(area_id) = project.area_id
                && !area_ids.contains(&area_id)
            {
                return Err(ImportError::Validation(format!(
                    "project {} references missing area {area_id}",
                    project.id
                )));
            }
            if project.evening_intent && !matches!(project.planning, PlanningBucket::Scheduled(_)) {
                return Err(ImportError::Validation(format!(
                    "project {} has evening_intent without scheduled planning bucket",
                    project.id
                )));
            }
            for tid in &project.tag_ids {
                if !tag_ids.contains(tid) {
                    return Err(ImportError::Validation(format!(
                        "project {} references missing tag {tid}",
                        project.id
                    )));
                }
            }
        }

        let mut heading_project: HashMap<HeadingId, ProjectId> =
            HashMap::with_capacity(self.headings.len());
        for heading in &self.headings {
            if heading.title.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "heading {} has empty title",
                    heading.id
                )));
            }
            if !project_ids.contains(&heading.project_id) {
                return Err(ImportError::Validation(format!(
                    "heading {} references missing project {}",
                    heading.id, heading.project_id
                )));
            }
            if heading_project
                .insert(heading.id, heading.project_id)
                .is_some()
            {
                return Err(ImportError::Validation(format!(
                    "duplicate heading id {}",
                    heading.id
                )));
            }
        }

        let mut task_ids = HashSet::with_capacity(self.tasks.len());
        for task in &self.tasks {
            if task.title.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "task {} has empty title",
                    task.id
                )));
            }
            if !task_ids.insert(task.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate task id {}",
                    task.id
                )));
            }
            match task.parent {
                Some(TaskParent::Area(area_id)) => {
                    if !area_ids.contains(&area_id) {
                        return Err(ImportError::Validation(format!(
                            "task {} references missing area {area_id}",
                            task.id
                        )));
                    }
                }
                Some(TaskParent::Project {
                    project_id,
                    heading_id,
                }) => {
                    if !project_ids.contains(&project_id) {
                        return Err(ImportError::Validation(format!(
                            "task {} references missing project {project_id}",
                            task.id
                        )));
                    }
                    if let Some(hid) = heading_id {
                        match heading_project.get(&hid) {
                            Some(&owner_pid) if owner_pid == project_id => {}
                            Some(&owner_pid) => {
                                return Err(ImportError::Validation(format!(
                                    "task {} heading {hid} belongs to project {owner_pid}, not {project_id}",
                                    task.id
                                )));
                            }
                            None => {
                                return Err(ImportError::Validation(format!(
                                    "task {} references missing heading {hid}",
                                    task.id
                                )));
                            }
                        }
                    }
                }
                None => {}
            }
            for tid in &task.tag_ids {
                if !tag_ids.contains(tid) {
                    return Err(ImportError::Validation(format!(
                        "task {} references missing tag {tid}",
                        task.id
                    )));
                }
            }
        }

        let mut checklist_ids = HashSet::with_capacity(self.checklist_items.len());
        for item in &self.checklist_items {
            if item.text.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "checklist item {} has empty text",
                    item.id
                )));
            }
            if !task_ids.contains(&item.task_id) {
                return Err(ImportError::Validation(format!(
                    "checklist item {} references missing task {}",
                    item.id, item.task_id
                )));
            }
            if !checklist_ids.insert(item.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate checklist item id {}",
                    item.id
                )));
            }
        }

        let mut reminder_ids = HashSet::with_capacity(self.reminders.len());
        for reminder in &self.reminders {
            if !task_ids.contains(&reminder.task_id) {
                return Err(ImportError::Validation(format!(
                    "reminder {} references missing task {}",
                    reminder.id, reminder.task_id
                )));
            }
            if !reminder_ids.insert(reminder.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate reminder id {}",
                    reminder.id
                )));
            }
        }

        let mut template_ids = HashSet::with_capacity(self.repeat_templates.len());
        for template in &self.repeat_templates {
            if template.title.trim().is_empty() {
                return Err(ImportError::Validation(format!(
                    "repeat template {} has empty title",
                    template.id
                )));
            }
            validate_cadence(&template.cadence)?;
            if !template_ids.insert(template.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate repeat template id {}",
                    template.id
                )));
            }
        }

        let mut seen_plans = HashSet::with_capacity(self.user_task_plans.len());
        for plan in &self.user_task_plans {
            if !task_ids.contains(&plan.task_id) {
                return Err(ImportError::Validation(format!(
                    "user_task_plan references missing task {}",
                    plan.task_id
                )));
            }
            if plan.evening_intent && !matches!(plan.planning, PlanningBucket::Scheduled(_)) {
                return Err(ImportError::Validation(format!(
                    "user_task_plan for task {} has evening_intent without scheduled planning bucket",
                    plan.task_id
                )));
            }
            if !seen_plans.insert((plan.user_id, plan.task_id)) {
                return Err(ImportError::Validation(format!(
                    "duplicate user_task_plan for ({}, {})",
                    plan.user_id, plan.task_id
                )));
            }
        }

        let mut ext_ids = HashSet::with_capacity(self.external_refs.len());
        for ext in &self.external_refs {
            if !task_ids.contains(&ext.task_id) {
                return Err(ImportError::Validation(format!(
                    "external_ref {} references missing task {}",
                    ext.id, ext.task_id
                )));
            }
            if !ext_ids.insert(ext.id) {
                return Err(ImportError::Validation(format!(
                    "duplicate external_ref id {}",
                    ext.id
                )));
            }
        }

        Ok(())
    }

    /// Deterministically remaps every entity UUID using UUIDv5 seeded by `seed`,
    /// preserving all internal foreign-key relationships and re-homing user ownership
    /// to `target_user_id`.
    #[must_use]
    pub fn remap_ids(&self, seed: Uuid, target_user_id: UserId) -> Self {
        let remap_uuid = |kind: &str, old: Uuid| -> Uuid {
            let key = format!("{seed}:{kind}:{old}");
            Uuid::new_v5(&OPENDING_IMPORT_REMAP_NAMESPACE, key.as_bytes())
        };

        let area_map: HashMap<AreaId, AreaId> = self
            .areas
            .iter()
            .map(|a| (a.id, AreaId::from_uuid(remap_uuid("area", a.id.as_uuid()))))
            .collect();
        let project_map: HashMap<ProjectId, ProjectId> = self
            .projects
            .iter()
            .map(|p| {
                (
                    p.id,
                    ProjectId::from_uuid(remap_uuid("project", p.id.as_uuid())),
                )
            })
            .collect();
        let heading_map: HashMap<HeadingId, HeadingId> = self
            .headings
            .iter()
            .map(|h| {
                (
                    h.id,
                    HeadingId::from_uuid(remap_uuid("heading", h.id.as_uuid())),
                )
            })
            .collect();
        let task_map: HashMap<TaskId, TaskId> = self
            .tasks
            .iter()
            .map(|t| (t.id, TaskId::from_uuid(remap_uuid("task", t.id.as_uuid()))))
            .collect();
        let checklist_map: HashMap<ChecklistItemId, ChecklistItemId> = self
            .checklist_items
            .iter()
            .map(|c| {
                (
                    c.id,
                    ChecklistItemId::from_uuid(remap_uuid("checklist", c.id.as_uuid())),
                )
            })
            .collect();
        let tag_map: HashMap<TagId, TagId> = self
            .tags
            .iter()
            .map(|t| (t.id, TagId::from_uuid(remap_uuid("tag", t.id.as_uuid()))))
            .collect();
        let reminder_map: HashMap<ReminderId, ReminderId> = self
            .reminders
            .iter()
            .map(|r| {
                (
                    r.id,
                    ReminderId::from_uuid(remap_uuid("reminder", r.id.as_uuid())),
                )
            })
            .collect();
        let template_map: HashMap<RepeatTemplateId, RepeatTemplateId> = self
            .repeat_templates
            .iter()
            .map(|t| {
                (
                    t.id,
                    RepeatTemplateId::from_uuid(remap_uuid("repeat_template", t.id.as_uuid())),
                )
            })
            .collect();
        let ext_map: HashMap<ExternalRefId, ExternalRefId> = self
            .external_refs
            .iter()
            .map(|e| {
                (
                    e.id,
                    ExternalRefId::from_uuid(remap_uuid("external_ref", e.id.as_uuid())),
                )
            })
            .collect();

        let map_parent = |parent: Option<TaskParent>| -> Option<TaskParent> {
            parent.map(|p| match p {
                TaskParent::Area(aid) => {
                    TaskParent::Area(area_map.get(&aid).copied().unwrap_or(aid))
                }
                TaskParent::Project {
                    project_id,
                    heading_id,
                } => TaskParent::Project {
                    project_id: project_map.get(&project_id).copied().unwrap_or(project_id),
                    heading_id: heading_id.map(|hid| heading_map.get(&hid).copied().unwrap_or(hid)),
                },
            })
        };

        let map_tags = |ids: &[TagId]| -> Vec<TagId> {
            ids.iter()
                .map(|tid| tag_map.get(tid).copied().unwrap_or(*tid))
                .collect()
        };

        // Also index raw old UUID -> new UUID for OrderEntry.item_id lookup.
        let mut any_uuid_map: HashMap<Uuid, Uuid> = HashMap::new();
        for (old, new) in &area_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }
        for (old, new) in &project_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }
        for (old, new) in &heading_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }
        for (old, new) in &task_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }
        for (old, new) in &checklist_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }
        for (old, new) in &tag_map {
            any_uuid_map.insert(old.as_uuid(), new.as_uuid());
        }

        let tags = self
            .tags
            .iter()
            .map(|t| Tag {
                id: tag_map[&t.id],
                name: t.name.clone(),
                parent_id: t
                    .parent_id
                    .map(|pid| tag_map.get(&pid).copied().unwrap_or(pid)),
                shortcut_slot: t.shortcut_slot,
                created_at: t.created_at,
                updated_at: t.updated_at,
            })
            .collect();

        let areas = self
            .areas
            .iter()
            .map(|a| Area {
                id: area_map[&a.id],
                name: a.name.clone(),
                tag_ids: map_tags(&a.tag_ids),
                created_by: target_user_id,
                updated_by: target_user_id,
                created_at: a.created_at,
                updated_at: a.updated_at,
            })
            .collect();

        let projects = self
            .projects
            .iter()
            .map(|p| Project {
                id: project_map[&p.id],
                title: p.title.clone(),
                notes: p.notes.clone(),
                area_id: p
                    .area_id
                    .map(|aid| area_map.get(&aid).copied().unwrap_or(aid)),
                planning: p.planning,
                deadline: p.deadline,
                evening_intent: p.evening_intent,
                lifecycle: p.lifecycle,
                logged_at: p.logged_at,
                trashed_at: p.trashed_at,
                tag_ids: map_tags(&p.tag_ids),
                created_by: target_user_id,
                updated_by: target_user_id,
                created_at: p.created_at,
                updated_at: p.updated_at,
            })
            .collect();

        let headings = self
            .headings
            .iter()
            .map(|h| Heading {
                id: heading_map[&h.id],
                project_id: project_map
                    .get(&h.project_id)
                    .copied()
                    .unwrap_or(h.project_id),
                title: h.title.clone(),
                archived_at: h.archived_at,
                trashed_at: h.trashed_at,
                created_at: h.created_at,
                updated_at: h.updated_at,
            })
            .collect();

        let tasks = self
            .tasks
            .iter()
            .map(|t| Task {
                id: task_map[&t.id],
                title: t.title.clone(),
                notes: t.notes.clone(),
                processing: t.processing,
                parent: map_parent(t.parent),
                deadline: t.deadline,
                effort_minutes: t.effort_minutes,
                lifecycle: t.lifecycle,
                logged_at: t.logged_at,
                trashed_at: t.trashed_at,
                assignee_id: t.assignee_id.map(|_| target_user_id),
                created_by: target_user_id,
                updated_by: target_user_id,
                completed_by: t.completed_by.map(|_| target_user_id),
                repeat_occurrence: t.repeat_occurrence.map(|occ| OccurrenceMeta {
                    template_id: template_map
                        .get(&occ.template_id)
                        .copied()
                        .unwrap_or(occ.template_id),
                    occurrence_date: occ.occurrence_date,
                }),
                source_url: t.source_url.clone(),
                tag_ids: map_tags(&t.tag_ids),
                created_at: t.created_at,
                updated_at: t.updated_at,
            })
            .collect();

        let checklist_items = self
            .checklist_items
            .iter()
            .map(|c| ChecklistItem {
                id: checklist_map[&c.id],
                task_id: task_map.get(&c.task_id).copied().unwrap_or(c.task_id),
                text: c.text.clone(),
                completed: c.completed,
                created_at: c.created_at,
                updated_at: c.updated_at,
            })
            .collect();

        let reminders = self
            .reminders
            .iter()
            .map(|r| Reminder {
                id: reminder_map[&r.id],
                task_id: task_map.get(&r.task_id).copied().unwrap_or(r.task_id),
                time: r.time,
                timezone: r.timezone.clone(),
                state: r.state,
                updated_at: r.updated_at,
            })
            .collect();

        let repeat_templates = self
            .repeat_templates
            .iter()
            .map(|t| RepeatTemplate {
                id: template_map[&t.id],
                target_kind: t.target_kind,
                title: t.title.clone(),
                notes: t.notes.clone(),
                parent: map_parent(t.parent),
                mode: t.mode,
                cadence: t.cadence.clone(),
                deadline_offset_days: t.deadline_offset_days,
                reminder_time: t.reminder_time,
                end_date: t.end_date,
                paused: t.paused,
                stopped_at: t.stopped_at,
                created_by: target_user_id,
                updated_at: t.updated_at,
            })
            .collect();

        // Deduplicate user_task_plans per remapped task_id when merging into `target_user_id`.
        let mut plan_by_task: BTreeMap<TaskId, UserTaskPlan> = BTreeMap::new();
        for p in &self.user_task_plans {
            let new_tid = task_map.get(&p.task_id).copied().unwrap_or(p.task_id);
            plan_by_task.insert(
                new_tid,
                UserTaskPlan {
                    user_id: target_user_id,
                    task_id: new_tid,
                    planning: p.planning,
                    evening_intent: p.evening_intent,
                    today_order: p.today_order.clone(),
                    updated_at: p.updated_at,
                },
            );
        }
        let user_task_plans = plan_by_task.into_values().collect();

        let order_entries = self
            .order_entries
            .iter()
            .map(|o| {
                let context = match o.context {
                    OrderContext::Inbox => OrderContext::Inbox,
                    OrderContext::Area(aid) => {
                        OrderContext::Area(area_map.get(&aid).copied().unwrap_or(aid))
                    }
                    OrderContext::Project(pid) => {
                        OrderContext::Project(project_map.get(&pid).copied().unwrap_or(pid))
                    }
                    OrderContext::Heading(hid) => {
                        OrderContext::Heading(heading_map.get(&hid).copied().unwrap_or(hid))
                    }
                    OrderContext::Checklist(tid) => {
                        OrderContext::Checklist(task_map.get(&tid).copied().unwrap_or(tid))
                    }
                    OrderContext::Tags => OrderContext::Tags,
                    OrderContext::PersonalToday(_) => OrderContext::PersonalToday(target_user_id),
                };
                OrderEntry {
                    context,
                    item_id: any_uuid_map.get(&o.item_id).copied().unwrap_or(o.item_id),
                    position: o.position.clone(),
                    updated_at: o.updated_at,
                }
            })
            .collect();

        let external_refs = self
            .external_refs
            .iter()
            .map(|e| ExternalRef {
                id: ext_map[&e.id],
                task_id: task_map.get(&e.task_id).copied().unwrap_or(e.task_id),
                provider: e.provider.clone(),
                external_id: e.external_id.clone(),
                external_url: e.external_url.clone(),
                remote_status: e.remote_status.clone(),
                sync_mode: e.sync_mode,
                last_synced_at: e.last_synced_at,
            })
            .collect();

        Self {
            format: self.format.clone(),
            schema_version: self.schema_version,
            exported_at: self.exported_at,
            areas,
            projects,
            headings,
            tasks,
            checklist_items,
            tags,
            reminders,
            repeat_templates,
            user_task_plans,
            order_entries,
            external_refs,
        }
    }

    /// Converts this validated backup into an [`ImportPlan`] containing a dry-run
    /// [`ImportPreview`] and dependency-ordered [`DomainAction`] batch.
    pub fn to_import_plan(
        &self,
        ctx: &ImportContext,
        existing: Option<&Snapshot>,
    ) -> Result<ImportPlan, ImportError> {
        self.validate()?;

        let resolved = match ctx.mode {
            ImportMode::Merge => self.remap_ids(ctx.merge_seed, ctx.user_id),
            ImportMode::Replace => self.clone(),
        };

        let existing_areas: HashMap<AreaId, &Area> = existing
            .map(|s| s.areas.iter().map(|a| (a.id, a)).collect())
            .unwrap_or_default();
        let existing_projects: HashMap<ProjectId, &Project> = existing
            .map(|s| s.projects.iter().map(|p| (p.id, p)).collect())
            .unwrap_or_default();
        let existing_headings: HashMap<HeadingId, &Heading> = existing
            .map(|s| s.headings.iter().map(|h| (h.id, h)).collect())
            .unwrap_or_default();
        let existing_tasks: HashMap<TaskId, &Task> = existing
            .map(|s| s.tasks.iter().map(|t| (t.id, t)).collect())
            .unwrap_or_default();

        let mut actions = Vec::new();
        let mut warnings = Vec::new();

        // 1. Tags in topological order (parents before children).
        for tag in topological_sort_tags(&resolved.tags)? {
            actions.push(DomainAction::UpsertTag {
                tag_id: tag.id,
                name: tag.name.clone(),
                parent_id: tag.parent_id,
                shortcut_slot: tag.shortcut_slot,
            });
        }

        // 2. Areas.
        for area in &resolved.areas {
            if let Some(prev_area) = existing_areas.get(&area.id) {
                if let Some(prev) = existing
                    && !is_personal_area_owned_by(prev_area, ctx.user_id, prev)
                {
                    return Err(ImportError::Validation(format!(
                        "cannot overwrite shared area {} owned by another user",
                        area.id
                    )));
                }
                actions.push(DomainAction::UpdateArea {
                    area_id: area.id,
                    name: area.name.clone(),
                });
                actions.push(DomainAction::SetItemTags {
                    target: TagTarget::Area(area.id),
                    tag_ids: area.tag_ids.clone(),
                });
            } else {
                actions.push(DomainAction::CreateArea {
                    area_id: area.id,
                    name: area.name.clone(),
                    tag_ids: area.tag_ids.clone(),
                });
            }
        }

        // 3. Projects (created open first so headings & tasks can attach cleanly).
        for project in &resolved.projects {
            if let Some(prev_project) = existing_projects.get(&project.id) {
                if let Some(prev) = existing
                    && !is_personal_project_owned_by(prev_project, ctx.user_id, prev)
                {
                    return Err(ImportError::Validation(format!(
                        "cannot overwrite shared project {} owned by another user",
                        project.id
                    )));
                }
                actions.push(DomainAction::UpdateProject {
                    project_id: project.id,
                    title: Some(project.title.clone()),
                    notes: Some(project.notes.clone()),
                    area_id: match project.area_id {
                        Some(aid) => FieldPatch::Set(aid),
                        None => FieldPatch::Clear,
                    },
                    planning: Some(project.planning),
                    deadline: match project.deadline {
                        Some(d) => FieldPatch::Set(d),
                        None => FieldPatch::Clear,
                    },
                    evening_intent: Some(
                        project.evening_intent
                            && matches!(project.planning, PlanningBucket::Scheduled(_)),
                    ),
                });
                actions.push(DomainAction::SetItemTags {
                    target: TagTarget::Project(project.id),
                    tag_ids: project.tag_ids.clone(),
                });
            } else {
                actions.push(DomainAction::CreateProject {
                    project_id: project.id,
                    title: project.title.clone(),
                    notes: project.notes.clone(),
                    area_id: project.area_id,
                    planning: project.planning,
                    deadline: project.deadline,
                    tag_ids: project.tag_ids.clone(),
                });
                if project.evening_intent
                    && matches!(project.planning, PlanningBucket::Scheduled(_))
                {
                    actions.push(DomainAction::UpdateProject {
                        project_id: project.id,
                        title: None,
                        notes: None,
                        area_id: FieldPatch::Unchanged,
                        planning: None,
                        deadline: FieldPatch::Unchanged,
                        evening_intent: Some(true),
                    });
                }
            }
        }

        // 3b. Restore existing trashed tasks being replaced before restoring headings so
        // `RestoreHeading` cascade-restoring linked tasks cannot cause a duplicate `RestoreTask`.
        let mut pre_restored_tasks = HashSet::new();
        for task in &resolved.tasks {
            if let Some(prev_task) = existing_tasks.get(&task.id) {
                if let Some(prev) = existing
                    && !is_personal_task_owned_by(prev_task, ctx.user_id, prev)
                {
                    return Err(ImportError::Validation(format!(
                        "cannot overwrite task {} owned by another user",
                        task.id
                    )));
                }
                if prev_task.is_trashed() {
                    actions.push(DomainAction::RestoreTask { task_id: task.id });
                    pre_restored_tasks.insert(task.id);
                }
            }
        }

        // 4. Headings.
        let mut restored_heading_ids = HashSet::new();
        for heading in &resolved.headings {
            if let Some(prev_heading) = existing_headings.get(&heading.id) {
                if let Some(prev) = existing
                    && !is_personal_heading_owned_by(prev_heading, ctx.user_id, prev)
                {
                    return Err(ImportError::Validation(format!(
                        "cannot overwrite heading {} in a project owned by another user",
                        heading.id
                    )));
                }
                if prev_heading.is_trashed() {
                    actions.push(DomainAction::RestoreHeading {
                        heading_id: heading.id,
                    });
                    restored_heading_ids.insert(heading.id);
                }
                if prev_heading.archived_at.is_some()
                    && heading.archived_at.is_none()
                    && !heading.is_trashed()
                {
                    actions.push(DomainAction::UnarchiveHeading {
                        heading_id: heading.id,
                    });
                }
                actions.push(DomainAction::RenameHeading {
                    heading_id: heading.id,
                    title: heading.title.clone(),
                });
            } else {
                actions.push(DomainAction::CreateHeading {
                    heading_id: heading.id,
                    project_id: heading.project_id,
                    title: heading.title.clone(),
                });
            }
        }

        // 5. Tasks (created open; lifecycle/log/trash applied after children).
        let mut imported_task_ids = HashSet::with_capacity(resolved.tasks.len());
        for task in &resolved.tasks {
            imported_task_ids.insert(task.id);
            let assignee_id = task.assignee_id.map(|_| ctx.user_id);

            if let Some(prev_task) = existing_tasks.get(&task.id) {
                if let Some(prev) = existing
                    && !is_personal_task_owned_by(prev_task, ctx.user_id, prev)
                {
                    return Err(ImportError::Validation(format!(
                        "cannot overwrite task {} owned by another user",
                        task.id
                    )));
                }
                if prev_task.is_trashed() && !pre_restored_tasks.contains(&task.id) {
                    actions.push(DomainAction::RestoreTask { task_id: task.id });
                }
                if !prev_task.lifecycle.is_open() {
                    actions.push(DomainAction::ReopenTask { task_id: task.id });
                }
                actions.push(DomainAction::UpdateTaskContent {
                    task_id: task.id,
                    title: Some(task.title.clone()),
                    notes: Some(task.notes.clone()),
                    assignee_id: match assignee_id {
                        Some(uid) => FieldPatch::Set(uid),
                        None => FieldPatch::Clear,
                    },
                    source_url: match &task.source_url {
                        Some(url) => FieldPatch::Set(url.clone()),
                        None => FieldPatch::Clear,
                    },
                });
                actions.push(DomainAction::MoveTask {
                    task_id: task.id,
                    parent: task.parent,
                    processing: task.processing,
                });
                actions.push(DomainAction::AssignDeadline {
                    task_id: task.id,
                    deadline: task.deadline,
                });
                actions.push(DomainAction::SetEffort {
                    task_id: task.id,
                    effort_minutes: task.effort_minutes,
                });
                actions.push(DomainAction::SetItemTags {
                    target: TagTarget::Task(task.id),
                    tag_ids: task.tag_ids.clone(),
                });
            } else {
                actions.push(DomainAction::CreateTask {
                    task_id: task.id,
                    title: task.title.clone(),
                    notes: task.notes.clone(),
                    processing: task.processing,
                    parent: task.parent,
                    deadline: task.deadline,
                    effort_minutes: task.effort_minutes,
                    assignee_id,
                    source_url: task.source_url.clone(),
                    tag_ids: task.tag_ids.clone(),
                });
            }
        }

        // 6. Checklist items.
        for item in &resolved.checklist_items {
            actions.push(DomainAction::UpsertChecklistItem {
                item_id: item.id,
                task_id: item.task_id,
                text: item.text.clone(),
                completed: item.completed,
            });
        }

        // 7. Personal plans (re-homed to importing user so ACL accepts them).
        let mut emitted_plans = HashSet::new();
        for plan in &resolved.user_task_plans {
            if !emitted_plans.insert(plan.task_id) {
                continue;
            }
            let today_order = match &plan.today_order {
                Some(key) => FieldPatch::Set(key.clone()),
                None => FieldPatch::Unchanged,
            };
            actions.push(DomainAction::AssignPersonalPlan {
                user_id: ctx.user_id,
                task_id: plan.task_id,
                planning: plan.planning,
                evening_intent: plan.evening_intent
                    && matches!(plan.planning, PlanningBucket::Scheduled(_)),
                today_order,
            });
        }

        // 8. Reminders.
        for reminder in &resolved.reminders {
            actions.push(DomainAction::UpsertReminder {
                reminder_id: reminder.id,
                task_id: reminder.task_id,
                time: reminder.time,
                timezone: reminder.timezone.clone(),
            });
            match reminder.state {
                ReminderState::Dismissed { .. } => {
                    actions.push(DomainAction::DismissReminder {
                        reminder_id: reminder.id,
                    });
                }
                ReminderState::Snoozed { until } => {
                    if until > ctx.now {
                        actions.push(DomainAction::SnoozeReminder {
                            reminder_id: reminder.id,
                            until,
                        });
                    } else {
                        warnings.push(format!(
                            "Reminder {} snooze timestamp was in the past; imported as pending",
                            reminder.id
                        ));
                    }
                }
                ReminderState::Pending | ReminderState::Delivered { .. } => {}
            }
        }

        // 9. Repeat templates.
        for template in &resolved.repeat_templates {
            actions.push(DomainAction::UpsertRepeatTemplate {
                template_id: template.id,
                target_kind: template.target_kind,
                title: template.title.clone(),
                notes: template.notes.clone(),
                parent: template.parent,
                mode: template.mode,
                cadence: template.cadence.clone(),
                deadline_offset_days: template.deadline_offset_days,
                reminder_time: template.reminder_time,
                end_date: template.end_date,
            });
            if template.paused {
                actions.push(DomainAction::PauseRepeatTemplate {
                    template_id: template.id,
                    paused: true,
                });
            }
            if template.stopped_at.is_some() {
                actions.push(DomainAction::StopRepeatTemplate {
                    template_id: template.id,
                });
            }
        }

        // 10. External references.
        for ext in &resolved.external_refs {
            actions.push(DomainAction::UpsertExternalRef {
                external_ref_id: ext.id,
                task_id: ext.task_id,
                provider: ext.provider.clone(),
                external_id: ext.external_id.clone(),
                external_url: ext.external_url.clone(),
                remote_status: ext.remote_status.clone(),
                sync_mode: ext.sync_mode,
            });
        }

        // 11. Manual ordering entries.
        for order in &resolved.order_entries {
            let context = match order.context {
                OrderContext::PersonalToday(_) => OrderContext::PersonalToday(ctx.user_id),
                other => other,
            };
            actions.push(DomainAction::ReorderItem {
                context,
                item_id: order.item_id,
                position: order.position.clone(),
            });
        }

        // 12. Archived headings.
        for heading in &resolved.headings {
            if heading.archived_at.is_some() {
                actions.push(DomainAction::ArchiveHeading {
                    heading_id: heading.id,
                });
            }
        }

        // 13. Task lifecycle transitions (before CompleteProject so Canceled children stay Canceled).
        let mut logged_task_ids = Vec::new();
        for task in &resolved.tasks {
            match task.lifecycle {
                LifecycleState::Open => {}
                LifecycleState::Completed { .. } => {
                    actions.push(DomainAction::CompleteTask {
                        task_id: task.id,
                        completed_by: ctx.user_id,
                    });
                    if task.logged_at.is_some() && !task.is_trashed() {
                        logged_task_ids.push(task.id);
                    }
                }
                LifecycleState::Canceled { .. } => {
                    actions.push(DomainAction::CancelTask { task_id: task.id });
                    if task.logged_at.is_some() && !task.is_trashed() {
                        logged_task_ids.push(task.id);
                    }
                }
            }
        }

        // 14. Project lifecycle transitions.
        let mut logged_project_ids = Vec::new();
        for project in &resolved.projects {
            if !project.lifecycle.is_open() {
                actions.push(DomainAction::CompleteProject {
                    project_id: project.id,
                });
                if project.logged_at.is_some() && project.trashed_at.is_none() {
                    logged_project_ids.push(project.id);
                }
            }
        }

        // 15. Logbook archival.
        if !logged_task_ids.is_empty() || !logged_project_ids.is_empty() {
            actions.push(DomainAction::LogCompleted {
                task_ids: logged_task_ids,
                project_ids: logged_project_ids,
            });
        }

        // 16. Trashed tasks.
        for task in &resolved.tasks {
            if task.is_trashed() {
                actions.push(DomainAction::TrashTask { task_id: task.id });
            }
        }

        // 17. Trashed headings (after tasks so trashed/logged tasks keep their backup state).
        for heading in &resolved.headings {
            if heading.is_trashed() {
                if heading.archived_at.is_none() {
                    actions.push(DomainAction::ArchiveHeading {
                        heading_id: heading.id,
                    });
                }
                actions.push(DomainAction::TrashHeading {
                    heading_id: heading.id,
                    trash_open_tasks: false,
                });
            }
        }

        // 18. In Replace mode with existing workspace state, soft-trash ONLY personal
        // open tasks owned by `ctx.user_id` outside shared containers owned by others
        // (plus any unimported trashed task that was cascade-restored by step 4).
        if ctx.mode == ImportMode::Replace
            && let Some(prev) = existing
        {
            for old_task in &prev.tasks {
                let restored_by_heading = old_task.is_trashed()
                    && matches!(
                        old_task.parent,
                        Some(TaskParent::Project {
                            heading_id: Some(hid),
                            ..
                        }) if restored_heading_ids.contains(&hid)
                    );
                if (!old_task.is_trashed() || restored_by_heading)
                    && !imported_task_ids.contains(&old_task.id)
                    && is_personal_task_owned_by(old_task, ctx.user_id, prev)
                {
                    actions.push(DomainAction::TrashTask {
                        task_id: old_task.id,
                    });
                }
            }
        }

        let preview = ImportPreview {
            areas: resolved.areas.len(),
            projects: resolved.projects.len(),
            headings: resolved.headings.len(),
            tasks: resolved.tasks.len(),
            checklist_items: resolved.checklist_items.len(),
            tags: resolved.tags.len(),
            reminders: resolved.reminders.len(),
            repeat_templates: resolved.repeat_templates.len(),
            skipped: 0,
            warnings,
        };

        Ok(ImportPlan { preview, actions })
    }
}

fn validate_cadence(cadence: &RepeatCadence) -> Result<(), ImportError> {
    let check_rule = |rule: MonthlyDayRule| -> Result<(), ImportError> {
        match rule {
            MonthlyDayRule::DayOfMonth { day } if !(1..=31).contains(&day) => {
                Err(ImportError::Validation(format!(
                    "repeat day_of_month must be in 1..=31, got {day}"
                )))
            }
            MonthlyDayRule::NthWeekday { nth, .. } if !(1..=5).contains(&nth) => Err(
                ImportError::Validation(format!("repeat nth_weekday must be in 1..=5, got {nth}")),
            ),
            _ => Ok(()),
        }
    };

    match cadence {
        RepeatCadence::Daily { interval } if *interval == 0 => Err(ImportError::Validation(
            "repeat daily interval must be >= 1".to_string(),
        )),
        RepeatCadence::Weekly { interval, weekdays } => {
            if *interval == 0 {
                return Err(ImportError::Validation(
                    "repeat weekly interval must be >= 1".to_string(),
                ));
            }
            if weekdays.is_empty() {
                return Err(ImportError::Validation(
                    "repeat weekly cadence requires at least one weekday".to_string(),
                ));
            }
            Ok(())
        }
        RepeatCadence::Monthly { interval, day_rule } => {
            if *interval == 0 {
                return Err(ImportError::Validation(
                    "repeat monthly interval must be >= 1".to_string(),
                ));
            }
            check_rule(*day_rule)
        }
        RepeatCadence::Yearly {
            interval,
            month,
            day_rule,
        } => {
            if *interval == 0 {
                return Err(ImportError::Validation(
                    "repeat yearly interval must be >= 1".to_string(),
                ));
            }
            if !(1..=12).contains(month) {
                return Err(ImportError::Validation(format!(
                    "repeat yearly month must be in 1..=12, got {month}"
                )));
            }
            check_rule(*day_rule)
        }
        _ => Ok(()),
    }
}

/// Topologically orders tags so every parent tag is emitted before its children.
pub(crate) fn topological_sort_tags(tags: &[Tag]) -> Result<Vec<&Tag>, ImportError> {
    let by_id: HashMap<TagId, &Tag> = tags.iter().map(|t| (t.id, t)).collect();
    let mut visited = HashSet::with_capacity(tags.len());
    let mut visiting = HashSet::with_capacity(tags.len());
    let mut out = Vec::with_capacity(tags.len());

    fn visit<'a>(
        id: TagId,
        by_id: &HashMap<TagId, &'a Tag>,
        visited: &mut HashSet<TagId>,
        visiting: &mut HashSet<TagId>,
        out: &mut Vec<&'a Tag>,
    ) -> Result<(), ImportError> {
        if visited.contains(&id) {
            return Ok(());
        }
        if !visiting.insert(id) {
            return Err(ImportError::Validation(format!(
                "tag hierarchy cycle detected at {id}"
            )));
        }
        if let Some(&tag) = by_id.get(&id) {
            if let Some(pid) = tag.parent_id
                && by_id.contains_key(&pid)
            {
                visit(pid, by_id, visited, visiting, out)?;
            }
            out.push(tag);
        }
        visiting.remove(&id);
        visited.insert(id);
        Ok(())
    }

    for tag in tags {
        visit(tag.id, &by_id, &mut visited, &mut visiting, &mut out)?;
    }
    Ok(out)
}

/// Returns `true` when `scope` has an explicit `Owner` share grant belonging to another user
/// (or any share grant for a non-owner user when `created_by != user_id`).
fn has_foreign_owner_grant(scope: ShareScope, user_id: UserId, existing: &Snapshot) -> bool {
    let mut has_explicit_owner = false;
    let mut user_is_explicit_owner = false;
    for grant in &existing.share_grants {
        if grant.scope == scope && grant.role == ShareRole::Owner {
            has_explicit_owner = true;
            if grant.user_id == user_id {
                user_is_explicit_owner = true;
            }
        }
    }
    has_explicit_owner && !user_is_explicit_owner
}

/// Returns `true` strictly when `area` is personally owned by `user_id`.
pub(crate) fn is_personal_area_owned_by(area: &Area, user_id: UserId, existing: &Snapshot) -> bool {
    area.created_by == user_id
        && !has_foreign_owner_grant(ShareScope::Area(area.id), user_id, existing)
}

/// Returns `true` strictly when `project` (and its parent Area, if any) is personally owned
/// by `user_id`.
pub(crate) fn is_personal_project_owned_by(
    project: &Project,
    user_id: UserId,
    existing: &Snapshot,
) -> bool {
    if project.created_by != user_id
        || has_foreign_owner_grant(ShareScope::Project(project.id), user_id, existing)
    {
        return false;
    }
    if let Some(area_id) = project.area_id {
        match existing.areas.iter().find(|a| a.id == area_id) {
            Some(area) => is_personal_area_owned_by(area, user_id, existing),
            None => false,
        }
    } else {
        true
    }
}

/// Returns `true` strictly when `heading` resides inside a project personally owned by `user_id`.
pub(crate) fn is_personal_heading_owned_by(
    heading: &Heading,
    user_id: UserId,
    existing: &Snapshot,
) -> bool {
    existing
        .projects
        .iter()
        .find(|p| p.id == heading.project_id)
        .is_some_and(|p| is_personal_project_owned_by(p, user_id, existing))
}

/// Returns `true` strictly when `task` is owned by `user_id` AND does NOT live inside a
/// shared Area or Project owned by another user.
pub(crate) fn is_personal_task_owned_by(task: &Task, user_id: UserId, existing: &Snapshot) -> bool {
    if task.created_by != user_id {
        return false;
    }
    match task.parent {
        None => true,
        Some(TaskParent::Area(area_id)) => existing
            .areas
            .iter()
            .find(|a| a.id == area_id)
            .is_some_and(|area| is_personal_area_owned_by(area, user_id, existing)),
        Some(TaskParent::Project { project_id, .. }) => existing
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .is_some_and(|project| is_personal_project_owned_by(project, user_id, existing)),
    }
}
