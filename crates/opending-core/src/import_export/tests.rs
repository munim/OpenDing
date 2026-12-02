use std::collections::HashSet;

use uuid::Uuid;

use crate::action::{ActionMetadata, ActorCapabilities, DomainAction};
use crate::calendar::{CalendarDate, IanaTz, LocalWallTime, Weekday};
use crate::import_export::*;
use crate::model::{
    ActorId, ActorType, Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId,
    ExternalSyncMode, Heading, HeadingId, LifecycleState, MonthlyDayRule, OpId, OrderContext,
    OrderEntry, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, Reminder,
    ReminderId, ReminderState, RepeatCadence, RepeatMode, RepeatTargetKind, RepeatTemplate,
    RepeatTemplateId, Snapshot, Tag, TagId, Task, TaskId, TaskParent, Timestamp, UserId,
    UserTaskPlan,
};
use crate::reducer::{ActionContext, WorkspaceState, apply_action_with_context};

fn test_ctx(mode: ImportMode) -> ImportContext {
    ImportContext {
        user_id: UserId::from_uuid(
            Uuid::parse_str("01936c8a-0000-7000-8000-0000000000aa").unwrap(),
        ),
        now: Timestamp::from_millis(1_764_201_600_000),
        today: CalendarDate::new(2026, 11, 27).unwrap(),
        mode,
        merge_seed: Uuid::parse_str("01936c8a-0000-7000-8000-00000000beef").unwrap(),
    }
}

fn replay_actions(actions: &[DomainAction], ctx: &ImportContext) -> WorkspaceState {
    let mut state = WorkspaceState::default();
    let actor_id = ActorId::from_uuid(ctx.user_id.as_uuid());
    let action_ctx = ActionContext {
        capabilities: ActorCapabilities {
            allow_permanent_purge: true,
        },
        today: None,
    };
    for (idx, action) in actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ctx.now.as_millis() + idx as i64),
        };
        apply_action_with_context(&mut state, action.clone(), meta, action_ctx)
            .unwrap_or_else(|err| panic!("action #{idx} ({action:?}) failed reducer: {err}"));
    }
    state
}

fn rich_snapshot(user_id: UserId) -> Snapshot {
    let now = Timestamp::from_millis(1_764_201_600_000);
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let deadline = CalendarDate::new(2026, 12, 15).unwrap();
    let area_id = AreaId::new();
    let project_id = ProjectId::new();
    let heading_id = HeadingId::new();
    let parent_tag_id = TagId::new();
    let child_tag_id = TagId::new();
    let task_open_id = TaskId::new();
    let task_done_id = TaskId::new();
    let checklist_id = ChecklistItemId::new();
    let reminder_id = ReminderId::new();
    let template_id = RepeatTemplateId::new();
    let ext_id = ExternalRefId::new();

    Snapshot {
        areas: vec![Area {
            id: area_id,
            name: "Work".to_string(),
            tag_ids: vec![parent_tag_id],
            created_by: user_id,
            updated_by: user_id,
            created_at: now,
            updated_at: now,
        }],
        projects: vec![Project {
            id: project_id,
            title: "Launch OpenDing".to_string(),
            notes: "Ship M4 cleanly".to_string(),
            area_id: Some(area_id),
            planning: PlanningBucket::Scheduled(today),
            deadline: Some(deadline),
            evening_intent: true,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![child_tag_id],
            created_by: user_id,
            updated_by: user_id,
            created_at: now,
            updated_at: now,
        }],
        headings: vec![Heading {
            id: heading_id,
            project_id,
            title: "Importers".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: now,
            updated_at: now,
        }],
        tasks: vec![
            Task {
                id: task_open_id,
                title: "Build Things 3 mapper".to_string(),
                notes: "Check packed ints\nAnd Core Data timestamps".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: Some(deadline),
                effort_minutes: Some(90),
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: Some(user_id),
                created_by: user_id,
                updated_by: user_id,
                completed_by: None,
                repeat_occurrence: None,
                source_url: Some("https://github.com/munim/OpenDing/issues/39".to_string()),
                tag_ids: vec![child_tag_id],
                created_at: now,
                updated_at: now,
            },
            Task {
                id: task_done_id,
                title: "Shipped item".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Area(area_id)),
                deadline: None,
                effort_minutes: Some(30),
                lifecycle: LifecycleState::Completed { at: now },
                logged_at: Some(now),
                trashed_at: None,
                assignee_id: None,
                created_by: user_id,
                updated_by: user_id,
                completed_by: Some(user_id),
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: now,
                updated_at: now,
            },
        ],
        checklist_items: vec![ChecklistItem {
            id: checklist_id,
            task_id: task_open_id,
            text: "Write roundtrip tests".to_string(),
            completed: true,
            created_at: now,
            updated_at: now,
        }],
        // Deliberately put child before parent to verify topological sorting.
        tags: vec![
            Tag {
                id: child_tag_id,
                name: "Rust".to_string(),
                parent_id: Some(parent_tag_id),
                shortcut_slot: Some(2),
                created_at: now,
                updated_at: now,
            },
            Tag {
                id: parent_tag_id,
                name: "Engineering".to_string(),
                parent_id: None,
                shortcut_slot: Some(1),
                created_at: now,
                updated_at: now,
            },
        ],
        reminders: vec![Reminder {
            id: reminder_id,
            task_id: task_open_id,
            time: LocalWallTime::new(9, 30).unwrap(),
            timezone: IanaTz::new("UTC").unwrap(),
            state: ReminderState::Pending,
            updated_at: now,
        }],
        repeat_templates: vec![RepeatTemplate {
            id: template_id,
            target_kind: RepeatTargetKind::Task,
            title: "Weekly Review".to_string(),
            notes: "Inbox zero".to_string(),
            parent: Some(TaskParent::Area(area_id)),
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::LastWeekday {
                    weekday: Weekday::Fri,
                },
            },
            deadline_offset_days: Some(2),
            reminder_time: Some(LocalWallTime::new(10, 0).unwrap()),
            end_date: Some(deadline),
            paused: true,
            stopped_at: None,
            created_by: user_id,
            updated_at: now,
        }],
        user_task_plans: vec![UserTaskPlan {
            user_id,
            task_id: task_open_id,
            planning: PlanningBucket::Scheduled(today),
            evening_intent: true,
            today_order: Some(OrderKey::new("a0").unwrap()),
            updated_at: now,
        }],
        order_entries: vec![OrderEntry {
            context: OrderContext::Checklist(task_open_id),
            item_id: checklist_id.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
            updated_at: now,
        }],
        external_refs: vec![ExternalRef {
            id: ext_id,
            task_id: task_open_id,
            provider: "github".to_string(),
            external_id: "munim/OpenDing#39".to_string(),
            external_url: "https://github.com/munim/OpenDing/issues/39".to_string(),
            remote_status: Some("open".to_string()),
            sync_mode: ExternalSyncMode::LinkOnly,
            last_synced_at: Some(now),
        }],
        share_grants: vec![],
    }
}

#[test]
fn portable_backup_lossless_roundtrip_and_strict_validation() {
    let ctx = test_ctx(ImportMode::Replace);
    let snap = rich_snapshot(ctx.user_id);
    let backup = PortableBackupV1::from_snapshot(&snap, ctx.now);

    let json = backup.to_json_pretty().unwrap();
    let decoded = PortableBackupV1::from_json_str(&json).unwrap();
    assert_eq!(decoded, backup);
    assert_eq!(decoded.to_snapshot(), snap);

    // Replaying Replace plan produces exact matching entities & IDs.
    let plan = plan_import(ImportFormat::OpendingJson, &json, &ctx).unwrap();
    assert_eq!(plan.preview.areas, 1);
    assert_eq!(plan.preview.projects, 1);
    assert_eq!(plan.preview.headings, 1);
    assert_eq!(plan.preview.tasks, 2);
    assert_eq!(plan.preview.checklist_items, 1);
    assert_eq!(plan.preview.tags, 2);
    assert_eq!(plan.preview.reminders, 1);
    assert_eq!(plan.preview.repeat_templates, 1);

    let replayed = replay_actions(&plan.actions, &ctx);
    assert_eq!(replayed.areas.len(), 1);
    assert_eq!(replayed.projects.len(), 1);
    assert_eq!(replayed.headings.len(), 1);
    assert_eq!(replayed.tasks.len(), 2);
    assert_eq!(replayed.checklist_items.len(), 1);
    assert_eq!(replayed.tags.len(), 2);
    assert_eq!(replayed.reminders.len(), 1);
    assert_eq!(replayed.repeat_templates.len(), 1);
    assert_eq!(replayed.external_refs.len(), 1);
    assert!(replayed.tasks[&snap.tasks[1].id].is_logged());

    // Strict validation rejects wrong format, unsupported schema version, and dangling refs.
    let mut bad_format = backup.clone();
    bad_format.format = "legacy-v0".to_string();
    assert!(matches!(
        bad_format.validate(),
        Err(ImportError::InvalidFormat { .. })
    ));

    let mut bad_version = backup.clone();
    bad_version.schema_version = 99;
    assert!(matches!(
        bad_version.validate(),
        Err(ImportError::UnsupportedSchemaVersion(99))
    ));

    let mut dangling = backup.clone();
    dangling.headings[0].project_id = ProjectId::new();
    assert!(matches!(
        dangling.validate(),
        Err(ImportError::Validation(_))
    ));
}

#[test]
fn portable_backup_merge_mode_remaps_uuids_deterministically() {
    let ctx = test_ctx(ImportMode::Merge);
    let snap = rich_snapshot(ctx.user_id);
    let backup = PortableBackupV1::from_snapshot(&snap, ctx.now);

    let remapped_a = backup.remap_ids(ctx.merge_seed, ctx.user_id);
    let remapped_b = backup.remap_ids(ctx.merge_seed, ctx.user_id);
    assert_eq!(
        remapped_a, remapped_b,
        "UUID remapping must be deterministic"
    );
    remapped_a
        .validate()
        .expect("remapped backup must remain referentially valid");

    // No entity ID collides with the original backup.
    let orig_task_ids: HashSet<TaskId> = backup.tasks.iter().map(|t| t.id).collect();
    for task in &remapped_a.tasks {
        assert!(!orig_task_ids.contains(&task.id));
    }
    assert_ne!(remapped_a.areas[0].id, backup.areas[0].id);
    assert_ne!(remapped_a.projects[0].id, backup.projects[0].id);
    assert_ne!(remapped_a.headings[0].id, backup.headings[0].id);

    // Foreign keys were updated consistently and replay cleanly.
    let json = backup.to_json_pretty().unwrap();
    let plan = plan_import(ImportFormat::OpendingJson, &json, &ctx).unwrap();
    let state = replay_actions(&plan.actions, &ctx);
    assert_eq!(state.tasks.len(), 2);
    assert_eq!(state.checklist_items.len(), 1);
    let checklist = state.checklist_items.values().next().unwrap();
    assert!(state.tasks.contains_key(&checklist.task_id));
}

#[test]
fn things3_raw_dump_maps_full_hierarchy_dates_evening_someday_logbook_and_tags() {
    let ctx = test_ctx(ImportMode::Merge);
    // Things 3 packed date for 2026-11-27: (2026 << 16) | (11 << 12) | (27 << 7)
    let packed_today: i64 = (2026 << 16) | (11 << 12) | (27 << 7);
    let packed_deadline: i64 = (2026 << 12 << 4) | (12 << 12) | (15 << 7);

    assert_eq!(
        parse_things3_date_value(&Things3DateValue::Int(packed_today)),
        Some(CalendarDate::new(2026, 11, 27).unwrap())
    );
    // Core Data timestamp for 2026-12-01T00:00:00Z = Unix(1796083200) - 978307200 = 817776000
    assert_eq!(
        parse_things3_date_value(&Things3DateValue::Float(817_776_000.0)),
        Some(CalendarDate::new(2026, 12, 1).unwrap())
    );

    let dump = Things3RawDump {
        tm_areas: vec![TMAreaRow {
            uuid: "A1".into(),
            title: "Personal".into(),
            visible: Some(1),
            index: Some(0),
        }],
        tm_tags: vec![
            TMTagRow {
                uuid: "T-CHILD".into(),
                title: "Home".into(),
                parent: Some("T-PARENT".into()),
                shortcut: Some("3".into()),
                index: Some(2),
            },
            TMTagRow {
                uuid: "T-PARENT".into(),
                title: "Errands".into(),
                parent: None,
                shortcut: Some("1".into()),
                index: Some(1),
            },
        ],
        tm_tasks: vec![
            TMTaskRow {
                uuid: "P1".into(),
                task_type: 1,
                title: "Renovate Kitchen".into(),
                notes: Some("Budget $10k".into()),
                area: Some("A1".into()),
                start: 1,
                deadline: Some(Things3DateValue::Int(packed_deadline)),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "H1".into(),
                task_type: 2,
                title: "Planning".into(),
                project: Some("P1".into()),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "TASK-EVENING".into(),
                task_type: 0,
                title: "Call contractor".into(),
                notes: Some("Ask about cabinets".into()),
                start: 1,
                start_date: Some(Things3DateValue::Int(packed_today)),
                start_bucket: Some(1),
                deadline: Some(Things3DateValue::Iso("2026-12-10".into())),
                heading: Some("H1".into()),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "TASK-SOMEDAY".into(),
                task_type: 0,
                title: "Compare tile samples".into(),
                start: 2,
                area: Some("A1".into()),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "TASK-LOGBOOK".into(),
                task_type: 0,
                title: "Measure floor".into(),
                status: 3,
                stop_date: Some(817_000_000.0),
                project: Some("P1".into()),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "TASK-CANCELED".into(),
                task_type: 0,
                title: "Old idea".into(),
                status: 2,
                stop_date: Some(817_000_000.0),
                ..Default::default()
            },
            TMTaskRow {
                uuid: "TASK-TRASHED".into(),
                task_type: 0,
                title: "Deleted item".into(),
                trashed: 1,
                ..Default::default()
            },
        ],
        tm_checklist_items: vec![TMChecklistItemRow {
            uuid: "CHK1".into(),
            task: "TASK-EVENING".into(),
            title: "Prepare measurements".into(),
            status: 3,
            index: Some(0),
        }],
        tm_task_tags: vec![TMTaskTagRow {
            tasks: "TASK-EVENING".into(),
            tags: "T-CHILD".into(),
        }],
        tm_area_tags: vec![],
    };

    let plan = import_things3_dump(&dump, &ctx).unwrap();
    assert_eq!(plan.preview.areas, 1);
    assert_eq!(plan.preview.projects, 1);
    assert_eq!(plan.preview.headings, 1);
    assert_eq!(plan.preview.tasks, 4);
    assert_eq!(plan.preview.checklist_items, 1);
    assert_eq!(plan.preview.tags, 2);
    assert_eq!(plan.preview.skipped, 1); // trashed row

    let state = replay_actions(&plan.actions, &ctx);
    assert_eq!(state.areas.len(), 1);
    assert_eq!(state.projects.len(), 1);
    assert_eq!(state.headings.len(), 1);
    assert_eq!(state.tasks.len(), 4);
    assert_eq!(state.checklist_items.len(), 1);

    // Verify tag hierarchy preserved.
    let child_tag = state.tags.values().find(|t| t.name == "Home").unwrap();
    let parent_tag = state.tags.values().find(|t| t.name == "Errands").unwrap();
    assert_eq!(child_tag.parent_id, Some(parent_tag.id));
    assert_eq!(child_tag.shortcut_slot, Some(3));

    // Verify Evening task inferred project from heading, got evening_intent & checklist.
    let evening_task = state
        .tasks
        .values()
        .find(|t| t.title == "Call contractor")
        .unwrap();
    assert!(matches!(
        evening_task.parent,
        Some(TaskParent::Project {
            heading_id: Some(_),
            ..
        })
    ));
    let plan_row = state
        .user_task_plans
        .get(&(ctx.user_id, evening_task.id))
        .unwrap();
    assert_eq!(
        plan_row.planning,
        PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 27).unwrap())
    );
    assert!(plan_row.evening_intent);

    // Verify Someday task.
    let someday_task = state
        .tasks
        .values()
        .find(|t| t.title == "Compare tile samples")
        .unwrap();
    assert_eq!(
        state.user_task_plans[&(ctx.user_id, someday_task.id)].planning,
        PlanningBucket::Someday
    );

    // Verify Logbook completed & canceled tasks.
    let done = state
        .tasks
        .values()
        .find(|t| t.title == "Measure floor")
        .unwrap();
    assert!(matches!(done.lifecycle, LifecycleState::Completed { .. }));
    assert!(done.is_logged());

    let canceled = state
        .tasks
        .values()
        .find(|t| t.title == "Old idea")
        .unwrap();
    assert!(matches!(
        canceled.lifecycle,
        LifecycleState::Canceled { .. }
    ));
    assert!(canceled.is_logged());
}

#[test]
fn todoist_csv_rfc4180_and_json_import() {
    let ctx = test_ctx(ImportMode::Merge);
    let csv = concat!(
        "TYPE,CONTENT,DESCRIPTION,PRIORITY,INDENT,AUTHOR,RESPONSIBLE,DATE,DATE_LANG,TIMEZONE,DURATION,DURATION_UNIT\n",
        "section,Backend,,,,,,,,,,\n",
        "task,\"Parse CSV, with \"\"quotes\"\" @rust @import\",\"Line 1\nLine 2\",1,1,,,2026-12-01,en,UTC,45,minute\n",
        "task,Handle escaped quotes,,4,2,,,,,,,\n",
        "task,Handle embedded newlines,,4,2,,,,,,,\n",
        "note,Extra context note,,,,,,,,,\n",
    );

    let plan = import_todoist_csv(csv, &ctx).unwrap();
    assert_eq!(plan.preview.projects, 1);
    assert_eq!(plan.preview.headings, 1);
    assert_eq!(plan.preview.tasks, 1);
    assert_eq!(plan.preview.checklist_items, 2);
    assert_eq!(plan.preview.tags, 3); // rust, import, p1

    let state = replay_actions(&plan.actions, &ctx);
    let task = state.tasks.values().next().unwrap();
    assert_eq!(task.title, "Parse CSV, with \"quotes\"");
    assert_eq!(task.notes, "Line 1\nLine 2\nExtra context note");
    assert_eq!(task.effort_minutes, Some(45));
    assert_eq!(state.checklist_items.len(), 2);

    // Todoist JSON import.
    let json = r#"{
        "projects": [{"id": "p1", "name": "Roadmap"}],
        "sections": [{"id": "s1", "project_id": "p1", "name": "Q4"}],
        "labels": [{"id": "l1", "name": "urgent"}],
        "items": [
            {
                "id": "t1",
                "content": "Release v1 @ship",
                "description": "Coordinate rollout",
                "project_id": "p1",
                "section_id": "s1",
                "labels": ["l1"],
                "priority": 4,
                "due": {"date": "2026-12-20"},
                "checked": false
            },
            {
                "id": "t2",
                "parent_id": "t1",
                "content": "Publish release notes",
                "checked": true
            }
        ]
    }"#;
    let json_plan = import_todoist_json(json, &ctx).unwrap();
    assert_eq!(json_plan.preview.projects, 1);
    assert_eq!(json_plan.preview.headings, 1);
    assert_eq!(json_plan.preview.tasks, 1);
    assert_eq!(json_plan.preview.checklist_items, 1);
    let json_state = replay_actions(&json_plan.actions, &ctx);
    assert_eq!(json_state.tasks.len(), 1);
    assert_eq!(json_state.checklist_items.len(), 1);
    assert!(
        json_state
            .checklist_items
            .values()
            .next()
            .unwrap()
            .completed
    );
}

#[test]
fn markdown_import_and_tree_export_roundtrip() {
    let ctx = test_ctx(ImportMode::Merge);
    let md = concat!(
        "- [ ] Quick inbox capture\n",
        "\n",
        "# Work\n",
        "\n",
        "## OpenDing M4\n",
        "\n",
        "Project overview note\n",
        "\n",
        "### Importers\n",
        "\n",
        "- [ ] Build Markdown tree exporter when:2026-11-27 due:2026-12-05 ~90m #rust\n",
        "  > Keep it deterministic\n",
        "  - [x] Parse headings\n",
        "  - [ ] Export checklists\n",
        "* [x] Completed star task\n",
        "- [-] Canceled task\n",
    );

    let plan = parse_markdown(md, &ctx).unwrap();
    assert_eq!(plan.preview.areas, 1);
    assert_eq!(plan.preview.projects, 1);
    assert_eq!(plan.preview.headings, 1);
    assert_eq!(plan.preview.tasks, 4);
    assert_eq!(plan.preview.checklist_items, 2);
    assert_eq!(plan.preview.tags, 1);

    let state = replay_actions(&plan.actions, &ctx);
    let exported = export_markdown_tree(&state.to_snapshot(), Some(ctx.user_id));

    assert!(exported.contains("# Work"));
    assert!(exported.contains("## OpenDing M4"));
    assert!(exported.contains("### Importers"));
    assert!(
        exported.contains(
            "- [ ] Build Markdown tree exporter when:2026-11-27 due:2026-12-05 ~90m #rust"
        )
    );
    assert!(exported.contains("  > Keep it deterministic"));
    assert!(exported.contains("  - [x] Parse headings"));
    assert!(exported.contains("  - [ ] Export checklists"));
    assert!(exported.contains("- [x] Completed star task"));
    assert!(exported.contains("- [-] Canceled task"));

    // Re-importing the exported Markdown yields the exact same entity counts.
    let roundtrip = parse_markdown(&exported, &ctx).unwrap();
    assert_eq!(roundtrip.preview.areas, 1);
    assert_eq!(roundtrip.preview.projects, 1);
    assert_eq!(roundtrip.preview.headings, 1);
    assert_eq!(roundtrip.preview.tasks, 4);
    assert_eq!(roundtrip.preview.checklist_items, 2);
}

#[test]
fn format_auto_detection_distinguishes_all_formats() {
    assert_eq!(
        detect_format(
            Some("backup.json"),
            r#"{"format":"opending-backup-v1","schema_version":1}"#
        ),
        ImportFormat::OpendingJson
    );
    assert_eq!(
        detect_format(Some("things.json"), r#"{"tm_tasks":[],"tm_areas":[]}"#),
        ImportFormat::Things3Json
    );
    assert_eq!(
        detect_format(Some("todoist.json"), r#"{"projects":[],"items":[]}"#),
        ImportFormat::TodoistJson
    );
    assert_eq!(
        detect_format(Some("tasks.csv"), "TYPE,CONTENT\ntask,Hello"),
        ImportFormat::TodoistCsv
    );
    assert_eq!(
        detect_format(Some("notes.md"), "# Area\n- [ ] Task"),
        ImportFormat::Markdown
    );
}

#[test]
fn replace_mode_never_trashes_shared_tasks_and_reconciles_markdown_and_todoist() {
    let ctx = test_ctx(ImportMode::Replace);
    let other_user = UserId::new();
    let now = ctx.now;

    let shared_project_id = ProjectId::new();
    let shared_task_by_other = TaskId::new();
    let user_task_in_shared_project = TaskId::new();
    let personal_task_id = TaskId::new();

    let existing = Snapshot {
        areas: vec![],
        projects: vec![Project {
            id: shared_project_id,
            title: "Other User Shared Project".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![],
            created_by: other_user,
            updated_by: other_user,
            created_at: now,
            updated_at: now,
        }],
        headings: vec![],
        tasks: vec![
            Task {
                id: shared_task_by_other,
                title: "Shared task owned by other".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: shared_project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: other_user,
                updated_by: other_user,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: now,
                updated_at: now,
            },
            Task {
                id: user_task_in_shared_project,
                title: "My task inside other's shared project".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: shared_project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: ctx.user_id,
                updated_by: ctx.user_id,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: now,
                updated_at: now,
            },
            Task {
                id: personal_task_id,
                title: "My old personal task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: ctx.user_id,
                updated_by: ctx.user_id,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: now,
                updated_at: now,
            },
        ],
        ..Snapshot::default()
    };

    // 1. Replace with Markdown reconciles personal task & never touches shared tasks.
    let md = "# Personal\n\n- [ ] Replacement task\n";
    let md_plan = plan_import_with_existing(ImportFormat::Markdown, md, &ctx, Some(&existing))
        .expect("replace markdown plan");
    let trashed_ids: HashSet<TaskId> = md_plan
        .actions
        .iter()
        .filter_map(|a| match a {
            DomainAction::TrashTask { task_id } => Some(*task_id),
            _ => None,
        })
        .collect();
    assert!(trashed_ids.contains(&personal_task_id));
    assert!(!trashed_ids.contains(&shared_task_by_other));
    assert!(!trashed_ids.contains(&user_task_in_shared_project));

    // Replaying the Markdown replace plan against existing state succeeds cleanly,
    // and re-importing the exact same Markdown a second time updates instead of colliding!
    let mut state = crate::workspace_state_from_snapshot(existing.clone());
    let actor_id = ActorId::from_uuid(ctx.user_id.as_uuid());
    let action_ctx = ActionContext::default();
    for (idx, action) in md_plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(now.as_millis() + idx as i64),
        };
        apply_action_with_context(&mut state, action.clone(), meta, action_ctx).unwrap();
    }
    assert!(state.tasks[&personal_task_id].is_trashed());
    assert!(!state.tasks[&shared_task_by_other].is_trashed());
    assert!(!state.tasks[&user_task_in_shared_project].is_trashed());

    let second_snap = state.to_snapshot();
    let second_plan =
        plan_import_with_existing(ImportFormat::Markdown, md, &ctx, Some(&second_snap))
            .expect("second replace markdown plan");
    assert!(
        second_plan
            .actions
            .iter()
            .any(|a| matches!(a, DomainAction::UpdateTaskContent { .. })),
        "re-importing same Markdown in Replace mode should emit UpdateTaskContent"
    );
    for (idx, action) in second_plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(now.as_millis() + 100 + idx as i64),
        };
        apply_action_with_context(&mut state, action.clone(), meta, action_ctx).unwrap();
    }

    // 2. Replace with Todoist CSV also reconciles personal tasks and protects shared tasks.
    let csv = "TYPE,CONTENT,DESCRIPTION,PRIORITY,INDENT\ntask,New Todoist Task,,4,1\n";
    let csv_plan = plan_import_with_existing(ImportFormat::TodoistCsv, csv, &ctx, Some(&existing))
        .expect("replace todoist csv plan");
    let csv_trashed: HashSet<TaskId> = csv_plan
        .actions
        .iter()
        .filter_map(|a| match a {
            DomainAction::TrashTask { task_id } => Some(*task_id),
            _ => None,
        })
        .collect();
    assert!(csv_trashed.contains(&personal_task_id));
    assert!(!csv_trashed.contains(&shared_task_by_other));
    assert!(!csv_trashed.contains(&user_task_in_shared_project));

    // 3. Replace with OpendingJson also protects shared tasks owned by another user.
    let empty_backup = PortableBackupV1::from_snapshot(&Snapshot::default(), now)
        .to_json_pretty()
        .unwrap();
    let backup_plan = plan_import_with_existing(
        ImportFormat::OpendingJson,
        &empty_backup,
        &ctx,
        Some(&existing),
    )
    .expect("replace backup plan");
    let backup_trashed: HashSet<TaskId> = backup_plan
        .actions
        .iter()
        .filter_map(|a| match a {
            DomainAction::TrashTask { task_id } => Some(*task_id),
            _ => None,
        })
        .collect();
    assert!(backup_trashed.contains(&personal_task_id));
    assert!(!backup_trashed.contains(&shared_task_by_other));
    assert!(!backup_trashed.contains(&user_task_in_shared_project));
}

#[test]
fn portable_backup_roundtrip_and_replace_preserves_trashed_headings() {
    let ctx = test_ctx(ImportMode::Replace);
    let actor_id = ActorId::from_uuid(ctx.user_id.as_uuid());
    let action_ctx = ActionContext {
        capabilities: ActorCapabilities {
            allow_permanent_purge: true,
        },
        today: None,
    };

    let project_id = ProjectId::new();
    let trashed_heading_id = HeadingId::new();
    let active_heading_id = HeadingId::new();
    let linked_task_id = TaskId::new();

    // Build a live workspace where `trashed_heading_id` was archived and trashed with a
    // cascade-linked task (`heading_trash_links` populated on live `WorkspaceState`).
    let setup = vec![
        DomainAction::CreateProject {
            project_id,
            title: "Roadmap".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        DomainAction::CreateHeading {
            heading_id: trashed_heading_id,
            project_id,
            title: "Deprecated Phase".to_string(),
        },
        DomainAction::CreateHeading {
            heading_id: active_heading_id,
            project_id,
            title: "Active Phase".to_string(),
        },
        DomainAction::CreateTask {
            task_id: linked_task_id,
            title: "Linked task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: Some(trashed_heading_id),
            }),
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
        DomainAction::ArchiveHeading {
            heading_id: trashed_heading_id,
        },
        DomainAction::TrashHeading {
            heading_id: trashed_heading_id,
            trash_open_tasks: true,
        },
    ];
    let mut live_state = replay_actions(&setup, &ctx);
    assert!(live_state.headings[&trashed_heading_id].is_trashed());
    assert!(live_state.tasks[&linked_task_id].is_trashed());
    assert_eq!(
        live_state.heading_trash_links[&trashed_heading_id],
        vec![linked_task_id]
    );

    // 1. Fresh backup export + import round-trip preserves trashed heading in Trash.
    let existing_snap = live_state.to_snapshot();
    let backup = PortableBackupV1::from_snapshot(&existing_snap, ctx.now);
    let json = backup.to_json_pretty().unwrap();

    let fresh_plan = plan_import(ImportFormat::OpendingJson, &json, &ctx).unwrap();
    let fresh_state = replay_actions(&fresh_plan.actions, &ctx);
    assert!(fresh_state.headings[&trashed_heading_id].is_trashed());
    assert!(
        fresh_state.headings[&trashed_heading_id]
            .archived_at
            .is_some()
    );
    assert!(fresh_state.tasks[&linked_task_id].is_trashed());
    assert_eq!(
        fresh_state.tasks[&linked_task_id].parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: Some(trashed_heading_id),
        })
    );
    assert!(!fresh_state.headings[&active_heading_id].is_trashed());

    // Merge mode also preserves trashed headings (with remapped IDs).
    let merge_ctx = test_ctx(ImportMode::Merge);
    let merge_plan = plan_import(ImportFormat::OpendingJson, &json, &merge_ctx).unwrap();
    let merge_state = replay_actions(&merge_plan.actions, &merge_ctx);
    assert_eq!(
        merge_state
            .headings
            .values()
            .filter(|h| h.is_trashed())
            .count(),
        1
    );

    // 2. Replace mode over existing live state with trashed heading + linked trashed task
    //    succeeds cleanly (restores before RenameHeading, re-trashes at end) and handles a
    //    synthetic backup heading with `archived_at: None, trashed_at: Some(...)`.
    let mut updated_backup = backup.clone();
    for h in &mut updated_backup.headings {
        if h.id == trashed_heading_id {
            h.title = "Deprecated Phase Renamed".to_string();
        } else if h.id == active_heading_id {
            h.archived_at = None;
            h.trashed_at = Some(ctx.now);
        }
    }
    let updated_json = updated_backup.to_json_pretty().unwrap();
    let replace_plan = plan_import_with_existing(
        ImportFormat::OpendingJson,
        &updated_json,
        &ctx,
        Some(&existing_snap),
    )
    .unwrap();
    for (idx, action) in replace_plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ctx.now.as_millis() + 1_000 + idx as i64),
        };
        apply_action_with_context(&mut live_state, action.clone(), meta, action_ctx)
            .unwrap_or_else(|err| panic!("replace action #{idx} ({action:?}) failed: {err}"));
    }
    assert_eq!(
        live_state.headings[&trashed_heading_id].title,
        "Deprecated Phase Renamed"
    );
    assert!(live_state.headings[&trashed_heading_id].is_trashed());
    assert!(live_state.tasks[&linked_task_id].is_trashed());
    assert!(live_state.headings[&active_heading_id].is_trashed());
    assert!(
        live_state.headings[&active_heading_id]
            .archived_at
            .is_some()
    );

    // 3. Replace mode restoring a previously trashed heading back to active unarchives cleanly.
    let snap_after_trash = live_state.to_snapshot();
    let mut unarchive_backup = updated_backup;
    for h in &mut unarchive_backup.headings {
        if h.id == trashed_heading_id {
            h.title = "Revived Phase".to_string();
            h.archived_at = None;
            h.trashed_at = None;
        }
    }
    let revive_json = unarchive_backup.to_json_pretty().unwrap();
    let revive_plan = plan_import_with_existing(
        ImportFormat::OpendingJson,
        &revive_json,
        &ctx,
        Some(&snap_after_trash),
    )
    .unwrap();
    for (idx, action) in revive_plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ctx.now.as_millis() + 2_000 + idx as i64),
        };
        apply_action_with_context(&mut live_state, action.clone(), meta, action_ctx)
            .unwrap_or_else(|err| panic!("revive action #{idx} ({action:?}) failed: {err}"));
    }
    assert_eq!(
        live_state.headings[&trashed_heading_id].title,
        "Revived Phase"
    );
    assert!(!live_state.headings[&trashed_heading_id].is_trashed());
    assert_eq!(live_state.headings[&trashed_heading_id].archived_at, None);
}
