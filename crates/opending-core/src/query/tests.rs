use std::time::Instant;

use crate::action::ActionMetadata;
use crate::calendar::CalendarDate;
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, Heading, HeadingId, LifecycleState, OrderContext,
    OrderEntry, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, RepeatCadence,
    RepeatMode, RepeatTargetKind, RepeatTemplate, RepeatTemplateId, Tag, TagId, Task, TaskId,
    TaskParent, Timestamp, UserId, UserTaskPlan,
};
use crate::query::{
    CalendarAgendaEvent, DeadlineTarget, GroupHeader, LogbookFilter, ViewKind, ViewQuery,
    ViewResult, collect_date_warnings, evaluate_view, inspect_workspace,
    is_project_visible_in_active_sidebar, midnight_rollover_check, resolve_task_tags_indexed,
    workspace_state_from_snapshot,
};
use crate::reducer::{ActionContext, WorkspaceState, apply_action_with_context};
use crate::search::{CommandPaletteTab, SearchQuery, quick_find, search};
use crate::wire::{
    ConformanceSuite, ListVisibilityExpected, ListVisibilityInput, TagsAndSearchExpected,
    TagsAndSearchInput,
};

const VECTOR_01_JSON: &str = include_str!("../../../../contracts/vectors/01-list-visibility.json");
const VECTOR_02_JSON: &str = include_str!("../../../../contracts/vectors/02-tags-and-search.json");

fn date(y: i32, m: u8, d: u8) -> CalendarDate {
    CalendarDate::new(y, m, d).expect("valid date")
}

fn ts(ms: i64) -> Timestamp {
    Timestamp::from_millis(ms)
}

fn make_task(
    user: UserId,
    title: &str,
    processing: ProcessingState,
    parent: Option<TaskParent>,
) -> Task {
    Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: String::new(),
        processing,
        parent,
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: user,
        updated_by: user,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: ts(1_764_201_600_000),
        updated_at: ts(1_764_201_600_000),
    }
}

fn make_project(
    user: UserId,
    title: &str,
    area_id: Option<AreaId>,
    planning: PlanningBucket,
) -> Project {
    Project {
        id: ProjectId::new(),
        title: title.to_string(),
        notes: String::new(),
        area_id,
        planning,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: user,
        updated_by: user,
        created_at: ts(1_764_201_600_000),
        updated_at: ts(1_764_201_600_000),
    }
}

fn make_area(user: UserId, name: &str) -> Area {
    Area {
        id: AreaId::new(),
        name: name.to_string(),
        tag_ids: Vec::new(),
        created_by: user,
        updated_by: user,
        created_at: ts(1_764_201_600_000),
        updated_at: ts(1_764_201_600_000),
    }
}

fn make_plan(
    user: UserId,
    task_id: TaskId,
    planning: PlanningBucket,
    evening_intent: bool,
) -> UserTaskPlan {
    UserTaskPlan {
        user_id: user,
        task_id,
        planning,
        evening_intent,
        today_order: None,
        updated_at: ts(1_764_201_600_000),
    }
}

#[test]
fn conformance_vector_01_list_visibility_all_cases() {
    let suite: ConformanceSuite<ListVisibilityInput, ListVisibilityExpected> =
        serde_json::from_str(VECTOR_01_JSON).expect("vector 01 JSON should deserialize");
    assert_eq!(suite.suite_id, "01-list-visibility");
    assert_eq!(suite.cases.len(), 8);

    for case in &suite.cases {
        let mut state = workspace_state_from_snapshot(case.input.initial_state.clone());
        let viewer = case.input.viewer_user_id;

        for env in &case.input.actions {
            let meta = ActionMetadata {
                op_id: env.op_id,
                actor_id: env.actor_id,
                actor_type: env.actor_type,
                timestamp_ms: env.timestamp_ms,
            };
            let ctx = ActionContext {
                today: Some(case.input.today),
                ..ActionContext::default()
            };
            apply_action_with_context(&mut state, env.action.clone(), meta, ctx)
                .unwrap_or_else(|e| panic!("case {} action failed: {e}", case.id));
        }

        let eval_today = if let Some(rollover_date) = case.input.rollover_to_date {
            let base_ts = state
                .user_task_plans
                .values()
                .map(|p| p.updated_at.as_millis())
                .max()
                .unwrap_or(1_764_201_600_000);
            let day_delta = rollover_date.days_since(case.input.today);
            let rollover_now = Timestamp::from_millis(base_ts + day_delta * 86_400_000);
            let updated_plans =
                midnight_rollover_check(&mut state, viewer, rollover_date, rollover_now);
            assert_eq!(
                updated_plans, case.expected.expected_plans,
                "case {} rollover expected_plans mismatch",
                case.id
            );
            rollover_date
        } else {
            case.input.today
        };

        let ViewResult::Inbox(inbox) =
            evaluate_view(&state, viewer, ViewQuery::new(ViewKind::Inbox), eval_today)
        else {
            unreachable!()
        };
        let ViewResult::Today(today) =
            evaluate_view(&state, viewer, ViewQuery::new(ViewKind::Today), eval_today)
        else {
            unreachable!()
        };
        let ViewResult::Anytime(anytime) = evaluate_view(
            &state,
            viewer,
            ViewQuery::new(ViewKind::Anytime),
            eval_today,
        ) else {
            unreachable!()
        };
        let ViewResult::Upcoming(upcoming) = evaluate_view(
            &state,
            viewer,
            ViewQuery::new(ViewKind::Upcoming),
            eval_today,
        ) else {
            unreachable!()
        };
        let ViewResult::Someday(someday) = evaluate_view(
            &state,
            viewer,
            ViewQuery::new(ViewKind::Someday),
            eval_today,
        ) else {
            unreachable!()
        };
        let warnings = collect_date_warnings(&state, viewer);

        assert_eq!(
            inbox.task_ids(),
            case.expected.inbox,
            "case {} inbox",
            case.id
        );
        assert_eq!(
            today.all_task_ids(),
            case.expected.today,
            "case {} today",
            case.id
        );
        assert_eq!(
            today.evening_task_ids(),
            case.expected.this_evening,
            "case {} this_evening",
            case.id
        );
        assert_eq!(
            anytime.all_task_ids(),
            case.expected.anytime,
            "case {} anytime",
            case.id
        );
        assert_eq!(
            upcoming.scheduled_task_ids(),
            case.expected.upcoming,
            "case {} upcoming",
            case.id
        );
        assert_eq!(
            someday.task_ids(),
            case.expected.someday,
            "case {} someday",
            case.id
        );
        assert_eq!(
            anytime.yellow_star_task_ids, case.expected.yellow_star_in_anytime,
            "case {} yellow_star_in_anytime",
            case.id
        );
        assert_eq!(
            warnings, case.expected.non_blocking_warnings,
            "case {} non_blocking_warnings",
            case.id
        );
    }
}

#[test]
fn conformance_vector_02_tags_and_search_through_query_and_search() {
    let suite: ConformanceSuite<TagsAndSearchInput, TagsAndSearchExpected> =
        serde_json::from_str(VECTOR_02_JSON).expect("vector 02 JSON should deserialize");
    assert_eq!(suite.suite_id, "02-tags-and-search");
    assert_eq!(suite.cases.len(), 5);

    let viewer = UserId::new();
    for case in &suite.cases {
        let state = workspace_state_from_snapshot(case.input.state.clone());

        for expected_eff in &case.expected.effective_tags_by_task {
            let task = state.tasks.get(&expected_eff.task_id).expect("task exists");
            let resolved = resolve_task_tags_indexed(&state, task);
            assert_eq!(resolved.direct, expected_eff.direct_tag_ids);
            assert_eq!(resolved.inherited, expected_eff.inherited_tag_ids);
            assert_eq!(resolved.effective(), expected_eff.effective_tag_ids);
        }

        if !case.input.tag_filter_ids.is_empty() {
            let ViewResult::Anytime(anytime) = evaluate_view(
                &state,
                viewer,
                ViewQuery::new(ViewKind::Anytime).with_tags(case.input.tag_filter_ids.clone()),
                case.input.today,
            ) else {
                unreachable!()
            };
            assert_eq!(
                anytime.all_task_ids(),
                case.expected.matched_task_ids,
                "case {} Anytime tag-filter mismatch",
                case.id
            );
        }

        let results = search(
            &state,
            &SearchQuery {
                text: case.input.search_text.clone().unwrap_or_default(),
                mode: case.input.search_mode,
                tab: CommandPaletteTab::All,
                include_logbook: case.input.include_logbook,
                tag_filter: case.input.tag_filter_ids.clone(),
                limit: None,
            },
        );
        assert_eq!(
            results.matched_task_ids(),
            case.expected.matched_task_ids,
            "case {} search tasks mismatch",
            case.id
        );
        assert_eq!(
            results.matched_project_ids(),
            case.expected.matched_project_ids,
            "case {} search projects mismatch",
            case.id
        );
        assert_eq!(
            results.matched_tag_ids(),
            case.expected.matched_tag_ids,
            "case {} search tags mismatch",
            case.id
        );
    }
}

#[test]
fn inbox_processed_in_session_count_and_manual_order() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    let t1 = make_task(user, "First captured", ProcessingState::Inbox, None);
    let t2 = make_task(user, "Second captured", ProcessingState::Inbox, None);
    let t_done = make_task(user, "Processed item", ProcessingState::Processed, None);
    let t1_id = t1.id;
    let t2_id = t2.id;
    let t_done_id = t_done.id;

    state.tasks.insert(t1_id, t1);
    state.tasks.insert(t2_id, t2);
    state.tasks.insert(t_done_id, t_done);

    // Place t2 ahead of t1 in Inbox manual order.
    state.order_entries.insert(
        (OrderContext::Inbox, t2_id.as_uuid()),
        OrderEntry {
            context: OrderContext::Inbox,
            item_id: t2_id.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
            updated_at: ts(1),
        },
    );
    state.order_entries.insert(
        (OrderContext::Inbox, t1_id.as_uuid()),
        OrderEntry {
            context: OrderContext::Inbox,
            item_id: t1_id.as_uuid(),
            position: OrderKey::new("a1").unwrap(),
            updated_at: ts(1),
        },
    );

    let ViewResult::Inbox(inbox) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Inbox)
            .with_processed_in_session(vec![t_done_id, t_done_id, t1_id]),
        today,
    ) else {
        unreachable!()
    };

    assert_eq!(inbox.task_ids(), vec![t2_id, t1_id]);
    assert_eq!(inbox.total_count, 2);
    // Only deduplicated tasks now in Processed state count as processed-in-session.
    assert_eq!(inbox.processed_in_session_count, 1);
}

#[test]
fn today_daytime_evening_effort_overdue_manual_logging_and_grouped_toggle() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    // Exact UTC midnight for 2026-11-27: days_since(1970-01-01) * 86_400_000.
    let today_utc_ms = today.days_since(date(1970, 1, 1)) * 86_400_000 + 3_600_000;
    let mut state = WorkspaceState::new();

    let project = make_project(user, "Launch", None, PlanningBucket::Active);
    let pid = project.id;
    state.projects.insert(pid, project);

    let mut t_overdue = make_task(
        user,
        "Overdue start and deadline",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: None,
        }),
    );
    t_overdue.deadline = Some(date(2026, 11, 25)); // 2 days overdue
    t_overdue.effort_minutes = Some(30);

    let mut t_evening = make_task(user, "Evening read", ProcessingState::Processed, None);
    t_evening.effort_minutes = Some(20);

    let mut t_manual_completed = make_task(
        user,
        "Completed today under manual logging",
        ProcessingState::Processed,
        None,
    );
    t_manual_completed.lifecycle = LifecycleState::Completed {
        at: ts(today_utc_ms),
    };
    t_manual_completed.effort_minutes = Some(15);

    let t_overdue_id = t_overdue.id;
    let t_evening_id = t_evening.id;
    let t_manual_id = t_manual_completed.id;

    state.tasks.insert(t_overdue_id, t_overdue);
    state.tasks.insert(t_evening_id, t_evening);
    state.tasks.insert(t_manual_id, t_manual_completed);

    state.user_task_plans.insert(
        (user, t_overdue_id),
        make_plan(
            user,
            t_overdue_id,
            PlanningBucket::Scheduled(date(2026, 11, 24)),
            false,
        ), // 3 days overdue
    );
    state.user_task_plans.insert(
        (user, t_evening_id),
        make_plan(user, t_evening_id, PlanningBucket::Scheduled(today), true),
    );
    state.user_task_plans.insert(
        (user, t_manual_id),
        make_plan(user, t_manual_id, PlanningBucket::Active, false),
    );

    let ViewResult::Today(flat) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };

    assert!(!flat.grouped);
    assert!(flat.daytime_groups.is_empty());
    assert_eq!(flat.daytime.len(), 2);
    assert_eq!(flat.evening.len(), 1);
    assert_eq!(flat.evening[0].task_id, t_evening_id);
    assert_eq!(flat.total_effort_minutes, 65);
    assert_eq!(flat.remaining_effort_minutes, 50);

    let overdue_item = flat
        .daytime
        .iter()
        .find(|i| i.task_id == t_overdue_id)
        .unwrap();
    assert_eq!(overdue_item.start_days_overdue, Some(3));
    assert_eq!(overdue_item.deadline_days_overdue, Some(2));
    assert_eq!(overdue_item.days_overdue, Some(3));

    // Grouped-by-project toggle
    let ViewResult::Today(grouped) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Today).with_today_grouped(true),
        today,
    ) else {
        unreachable!()
    };
    assert!(grouped.grouped);
    assert_eq!(grouped.daytime_groups.len(), 2);
    assert_eq!(grouped.daytime_groups[0].header, GroupHeader::Loose);
    assert!(matches!(
        grouped.daytime_groups[1].header,
        GroupHeader::Project { project_id, .. } if project_id == pid
    ));
    assert_eq!(grouped.evening_groups.len(), 1);
}

#[test]
fn upcoming_seven_day_is_clear_monthly_horizon_deadlines_repeats_and_calendar_agenda() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    // Task scheduled on day +2 (Nov 29)
    let t_day2 = make_task(user, "Scheduled Nov 29", ProcessingState::Processed, None);
    let t_day2_id = t_day2.id;
    state.tasks.insert(t_day2_id, t_day2);
    state.user_task_plans.insert(
        (user, t_day2_id),
        make_plan(
            user,
            t_day2_id,
            PlanningBucket::Scheduled(date(2026, 11, 29)),
            false,
        ),
    );

    // Active task with deadline on day +3 (Nov 30) — stays in Anytime, emits deadline callout in Upcoming!
    let mut t_due = make_task(user, "Deadline Nov 30", ProcessingState::Processed, None);
    t_due.deadline = Some(date(2026, 11, 30));
    let t_due_id = t_due.id;
    state.tasks.insert(t_due_id, t_due);

    // Task scheduled in monthly horizon (Dec 20, 2026)
    let t_month = make_task(user, "Scheduled Dec 20", ProcessingState::Processed, None);
    let t_month_id = t_month.id;
    state.tasks.insert(t_month_id, t_month);
    state.user_task_plans.insert(
        (user, t_month_id),
        make_plan(
            user,
            t_month_id,
            PlanningBucket::Scheduled(date(2026, 12, 20)),
            false,
        ),
    );

    // Weekly repeating template forecasting every Monday (Nov 30, Dec 7, ...)
    let tpl_id = RepeatTemplateId::new();
    state.repeat_templates.insert(
        tpl_id,
        RepeatTemplate {
            id: tpl_id,
            target_kind: RepeatTargetKind::Task,
            title: "Weekly standup prep".to_string(),
            notes: String::new(),
            parent: None,
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![crate::calendar::Weekday::Mon],
            },
            deadline_offset_days: None,
            reminder_time: None,
            end_date: Some(date(2026, 12, 15)),
            paused: false,
            stopped_at: None,
            created_by: user,
            updated_at: ts(1_764_201_600_000),
        },
    );

    let agenda = vec![CalendarAgendaEvent {
        id: "evt-1".to_string(),
        date: date(2026, 12, 1), // day +4
        title: "Design review".to_string(),
        start_time: Some("10:00".to_string()),
        end_time: Some("11:00".to_string()),
        all_day: false,
        calendar_name: Some("Work".to_string()),
    }];

    let ViewResult::Upcoming(upcoming) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Upcoming).with_calendar_agenda(agenda),
        today,
    ) else {
        unreachable!()
    };

    assert_eq!(upcoming.days.len(), 7);
    assert_eq!(upcoming.days[0].date, date(2026, 11, 28));
    assert!(upcoming.days[0].is_clear); // Nov 28 has nothing -> v60 inline fold!

    assert_eq!(upcoming.days[1].date, date(2026, 11, 29));
    assert!(!upcoming.days[1].is_clear);
    assert_eq!(upcoming.days[1].tasks.len(), 1);
    assert_eq!(upcoming.days[1].tasks[0].task_id, t_day2_id);

    assert_eq!(upcoming.days[2].date, date(2026, 11, 30)); // Monday
    assert!(!upcoming.days[2].is_clear);
    assert_eq!(upcoming.days[2].deadline_callouts.len(), 1);
    assert_eq!(
        upcoming.days[2].deadline_callouts[0].target,
        DeadlineTarget::Task(t_due_id)
    );
    assert_eq!(upcoming.days[2].repeat_forecasts.len(), 1);

    assert_eq!(upcoming.days[3].date, date(2026, 12, 1));
    assert!(!upcoming.days[3].is_clear);
    assert_eq!(upcoming.days[3].calendar_events.len(), 1);

    assert!(upcoming.days[4].is_clear); // Dec 2
    assert!(upcoming.days[5].is_clear); // Dec 3
    assert!(upcoming.days[6].is_clear); // Dec 4

    // Monthly horizon contains Dec 2026 (t_month + repeat forecasts on Dec 7 & Dec 14)
    assert_eq!(upcoming.months.len(), 1);
    assert_eq!(upcoming.months[0].year, 2026);
    assert_eq!(upcoming.months[0].month, 12);
    assert_eq!(upcoming.months[0].tasks.len(), 1);
    assert_eq!(upcoming.months[0].tasks[0].task_id, t_month_id);
    assert_eq!(upcoming.months[0].repeat_forecasts.len(), 2);

    // Scheduled task IDs exclude deadline-only task `t_due_id`
    assert_eq!(upcoming.scheduled_task_ids(), vec![t_day2_id, t_month_id]);
}

#[test]
fn anytime_loose_first_sidebar_order_empty_groups_omitted_and_yellow_star() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    let area = make_area(user, "Work");
    let area_id = area.id;
    state.areas.insert(area_id, area);

    let p_loose = make_project(user, "Loose Project", None, PlanningBucket::Active);
    let p_empty = make_project(user, "Empty Project", Some(area_id), PlanningBucket::Active);
    let p_area = make_project(user, "Area Project", Some(area_id), PlanningBucket::Active);
    let p_loose_id = p_loose.id;
    let p_empty_id = p_empty.id;
    let p_area_id = p_area.id;

    state.projects.insert(p_loose_id, p_loose);
    state.projects.insert(p_empty_id, p_empty);
    state.projects.insert(p_area_id, p_area);

    let t_loose = make_task(user, "Loose task", ProcessingState::Processed, None);
    let t_p_loose = make_task(
        user,
        "In loose project",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: p_loose_id,
            heading_id: None,
        }),
    );
    let t_area = make_task(
        user,
        "Direct in area",
        ProcessingState::Processed,
        Some(TaskParent::Area(area_id)),
    );
    let t_p_area = make_task(
        user,
        "In area project",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: p_area_id,
            heading_id: None,
        }),
    );

    let t_loose_id = t_loose.id;
    let t_p_loose_id = t_p_loose.id;
    let t_area_id = t_area.id;
    let t_p_area_id = t_p_area.id;

    state.tasks.insert(t_loose_id, t_loose);
    state.tasks.insert(t_p_loose_id, t_p_loose);
    state.tasks.insert(t_area_id, t_area);
    state.tasks.insert(t_p_area_id, t_p_area);

    // Schedule t_p_area for today so it gets yellow star in Anytime.
    state.user_task_plans.insert(
        (user, t_p_area_id),
        make_plan(user, t_p_area_id, PlanningBucket::Scheduled(today), false),
    );

    let ViewResult::Anytime(anytime) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Anytime), today)
    else {
        unreachable!()
    };

    assert_eq!(anytime.loose_tasks.len(), 1);
    assert_eq!(anytime.loose_tasks[0].task_id, t_loose_id);

    // Empty project must be omitted; order is Loose Project -> Area -> Area Project.
    assert_eq!(anytime.groups.len(), 3);
    assert!(matches!(
        anytime.groups[0].header,
        GroupHeader::Project { project_id, .. } if project_id == p_loose_id
    ));
    assert!(matches!(
        anytime.groups[1].header,
        GroupHeader::Area { area_id: aid, .. } if aid == area_id
    ));
    assert!(matches!(
        anytime.groups[2].header,
        GroupHeader::Project { project_id, .. } if project_id == p_area_id
    ));
    assert_eq!(anytime.yellow_star_task_ids, vec![t_p_area_id]);
    assert!(anytime.groups[2].tasks[0].is_in_today);
    assert!(!anytime.loose_tasks[0].is_in_today);
}

#[test]
fn area_project_headings_later_progress_and_someday_sidebar_hiding() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    let area = make_area(user, "Product");
    let area_id = area.id;
    state.areas.insert(area_id, area);

    let p_active = make_project(user, "v1 Launch", Some(area_id), PlanningBucket::Active);
    let p_someday = make_project(user, "v2 Ideas", Some(area_id), PlanningBucket::Someday);
    let p_future = make_project(
        user,
        "Q2 Migration",
        Some(area_id),
        PlanningBucket::Scheduled(date(2027, 2, 1)),
    );

    assert!(is_project_visible_in_active_sidebar(&p_active, today));
    assert!(!is_project_visible_in_active_sidebar(&p_someday, today));
    assert!(!is_project_visible_in_active_sidebar(&p_future, today));

    let pid_active = p_active.id;
    let pid_someday = p_someday.id;
    let pid_future = p_future.id;
    state.projects.insert(pid_active, p_active);
    state.projects.insert(pid_someday, p_someday);
    state.projects.insert(pid_future, p_future);

    let heading_id = HeadingId::new();
    state.headings.insert(
        heading_id,
        Heading {
            id: heading_id,
            project_id: pid_active,
            title: "Backend".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: ts(1),
            updated_at: ts(1),
        },
    );

    let t_unheaded = make_task(
        user,
        "Kickoff doc",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_active,
            heading_id: None,
        }),
    );
    let t_headed = make_task(
        user,
        "Build API",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_active,
            heading_id: Some(heading_id),
        }),
    );
    let mut t_completed = make_task(
        user,
        "Setup CI",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_active,
            heading_id: Some(heading_id),
        }),
    );
    t_completed.lifecycle = LifecycleState::Completed { at: ts(100) };
    t_completed.logged_at = Some(ts(100));

    let mut t_canceled = make_task(
        user,
        "Dropped feature",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_active,
            heading_id: None,
        }),
    );
    t_canceled.lifecycle = LifecycleState::Canceled { at: ts(100) };
    t_canceled.logged_at = Some(ts(100));

    let t_later = make_task(
        user,
        "Someday polish",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_active,
            heading_id: None,
        }),
    );
    let t_in_someday_proj = make_task(
        user,
        "Hidden from Anytime",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid_someday,
            heading_id: None,
        }),
    );

    let t_later_id = t_later.id;
    let t_in_someday_proj_id = t_in_someday_proj.id;
    state.tasks.insert(t_unheaded.id, t_unheaded);
    state.tasks.insert(t_headed.id, t_headed);
    state.tasks.insert(t_completed.id, t_completed);
    state.tasks.insert(t_canceled.id, t_canceled);
    state.tasks.insert(t_later_id, t_later);
    state.tasks.insert(t_in_someday_proj_id, t_in_someday_proj);

    state.user_task_plans.insert(
        (user, t_later_id),
        make_plan(user, t_later_id, PlanningBucket::Someday, false),
    );

    // Area view separates active vs later projects.
    let ViewResult::Area(area_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Area { area_id }),
        today,
    ) else {
        unreachable!()
    };
    assert!(area_view.found);
    assert_eq!(area_view.active_projects.len(), 1);
    assert_eq!(area_view.later_projects.len(), 2);

    // Active project view: unheaded, headings, later, and progress ratio (1 completed / (1 completed + 3 open) = 0.25).
    let ViewResult::Project(proj_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project {
            project_id: pid_active,
        }),
        today,
    ) else {
        unreachable!()
    };
    assert!(proj_view.found);
    assert_eq!(proj_view.unheaded_tasks.len(), 1);
    assert_eq!(proj_view.headings.len(), 1);
    assert_eq!(proj_view.headings[0].tasks.len(), 1);
    assert_eq!(proj_view.later_tasks.len(), 1);
    assert_eq!(proj_view.later_tasks[0].task_id, t_later_id);
    assert_eq!(proj_view.progress.completed, 1);
    assert_eq!(proj_view.progress.open, 3);
    assert_eq!(proj_view.progress.canceled, 1);
    assert_eq!(proj_view.progress.total, 4);
    assert!((proj_view.progress.ratio - 0.25).abs() < 1e-9);

    // Someday project view surfaces suppressed child under expandable `later_tasks`.
    let ViewResult::Project(someday_proj_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project {
            project_id: pid_someday,
        }),
        today,
    ) else {
        unreachable!()
    };
    assert!(someday_proj_view.unheaded_tasks.is_empty());
    assert_eq!(someday_proj_view.later_tasks.len(), 1);
    assert_eq!(
        someday_proj_view.later_tasks[0].task_id,
        t_in_someday_proj_id
    );

    // Someday smart list includes the Someday project itself and t_later, NOT t_in_someday_proj.
    let ViewResult::Someday(someday_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Someday), today)
    else {
        unreachable!()
    };
    assert_eq!(someday_view.task_ids(), vec![t_later_id]);
    assert_eq!(someday_view.projects.len(), 1);
    assert_eq!(someday_view.projects[0].project_id, pid_someday);
}

#[test]
fn archived_heading_contains_all_tasks_hides_across_views_and_unarchive_restores() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let tomorrow = date(2026, 11, 28);
    let today_noon_ms = today.days_since(date(1970, 1, 1)) * 86_400_000 + 43_200_000;
    let mut state = WorkspaceState::new();

    let area_id = AreaId::new();
    state.areas.insert(
        area_id,
        Area {
            id: area_id,
            name: "Product".to_string(),
            tag_ids: vec![],
            created_by: user,
            updated_by: user,
            created_at: ts(1),
            updated_at: ts(1),
        },
    );

    let pid = ProjectId::new();
    state.projects.insert(
        pid,
        Project {
            id: pid,
            title: "Launch".to_string(),
            notes: String::new(),
            area_id: Some(area_id),
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![],
            created_by: user,
            updated_by: user,
            created_at: ts(2),
            updated_at: ts(2),
        },
    );

    let tag_id = TagId::new();
    state.tags.insert(
        tag_id,
        Tag {
            id: tag_id,
            name: "Urgent".to_string(),
            parent_id: None,
            shortcut_slot: None,
            created_at: ts(1),
            updated_at: ts(1),
        },
    );

    let active_hid = HeadingId::new();
    let archived_hid = HeadingId::new();
    state.headings.insert(
        active_hid,
        Heading {
            id: active_hid,
            project_id: pid,
            title: "Active Phase".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: ts(3),
            updated_at: ts(3),
        },
    );
    state.headings.insert(
        archived_hid,
        Heading {
            id: archived_hid,
            project_id: pid,
            title: "Old Phase".to_string(),
            archived_at: Some(ts(500)),
            trashed_at: None,
            created_at: ts(4),
            updated_at: ts(500),
        },
    );

    let t_unheaded = make_task(
        user,
        "Unheaded task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: None,
        }),
    );
    let t_active_headed = make_task(
        user,
        "Active headed task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(active_hid),
        }),
    );
    let t_area_direct = make_task(
        user,
        "Area direct task",
        ProcessingState::Processed,
        Some(TaskParent::Area(area_id)),
    );

    // Tasks under the archived heading covering Today, Anytime, Upcoming, Someday, Inbox, Completed, Deadline, and Tag.
    let mut t_arch_today = make_task(
        user,
        "Archived Today task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_today.effort_minutes = Some(30);
    t_arch_today.tag_ids = vec![tag_id];
    t_arch_today.created_at = ts(10);

    let mut t_arch_upcoming = make_task(
        user,
        "Archived Upcoming task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_upcoming.deadline = Some(tomorrow);
    t_arch_upcoming.created_at = ts(11);

    let mut t_arch_someday = make_task(
        user,
        "Archived Someday task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_someday.created_at = ts(12);

    let mut t_arch_completed = make_task(
        user,
        "Archived Completed task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_completed.lifecycle = LifecycleState::Completed {
        at: ts(today_noon_ms),
    };
    t_arch_completed.created_at = ts(13);

    let mut t_arch_inbox = make_task(
        user,
        "Archived Inbox task",
        ProcessingState::Inbox,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_inbox.created_at = ts(14);

    let mut t_arch_trashed = make_task(
        user,
        "Archived Trashed task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_trashed.trashed_at = Some(ts(400));
    t_arch_trashed.created_at = ts(15);

    let mut t_arch_logged = make_task(
        user,
        "Archived Logged task",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: Some(archived_hid),
        }),
    );
    t_arch_logged.lifecycle = LifecycleState::Completed { at: ts(410) };
    t_arch_logged.logged_at = Some(ts(420));
    t_arch_logged.created_at = ts(16);

    let id_unheaded = t_unheaded.id;
    let id_active_headed = t_active_headed.id;
    let id_area_direct = t_area_direct.id;
    let id_arch_today = t_arch_today.id;
    let id_arch_upcoming = t_arch_upcoming.id;
    let id_arch_someday = t_arch_someday.id;
    let id_arch_completed = t_arch_completed.id;
    let id_arch_inbox = t_arch_inbox.id;
    let id_arch_trashed = t_arch_trashed.id;
    let id_arch_logged = t_arch_logged.id;

    for t in [
        t_unheaded,
        t_active_headed,
        t_area_direct,
        t_arch_today,
        t_arch_upcoming,
        t_arch_someday,
        t_arch_completed,
        t_arch_inbox,
        t_arch_trashed,
        t_arch_logged,
    ] {
        state.tasks.insert(t.id, t);
    }

    state.user_task_plans.insert(
        (user, id_arch_today),
        make_plan(user, id_arch_today, PlanningBucket::Scheduled(today), false),
    );
    state.user_task_plans.insert(
        (user, id_arch_upcoming),
        make_plan(
            user,
            id_arch_upcoming,
            PlanningBucket::Scheduled(tomorrow),
            false,
        ),
    );
    state.user_task_plans.insert(
        (user, id_arch_someday),
        make_plan(user, id_arch_someday, PlanningBucket::Someday, false),
    );

    // 1. ProjectView keeps ALL archived-heading tasks tucked inside `archived_headings`, never spilling.
    let ViewResult::Project(proj) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project { project_id: pid }),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(
        proj.unheaded_tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_unheaded]
    );
    assert_eq!(proj.headings.len(), 1);
    assert_eq!(proj.headings[0].heading_id, active_hid);
    assert_eq!(
        proj.headings[0]
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_active_headed]
    );
    assert!(proj.later_tasks.is_empty());
    assert_eq!(proj.archived_headings.len(), 1);
    assert_eq!(proj.archived_headings[0].heading_id, archived_hid);
    assert_eq!(proj.archived_headings[0].archived_at, ts(500));
    assert_eq!(
        proj.archived_headings[0]
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![
            id_arch_today,
            id_arch_upcoming,
            id_arch_someday,
            id_arch_completed,
            id_arch_inbox
        ]
    );
    assert!(
        proj.archived_headings[0]
            .tasks
            .iter()
            .all(|t| !t.is_in_today)
    );

    // 2. All active cross-project views exclude tasks under the archived heading.
    let ViewResult::Today(today_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    assert!(today_view.all_task_ids().is_empty());
    assert_eq!(today_view.total_effort_minutes, 0);

    let ViewResult::Inbox(inbox_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Inbox), today)
    else {
        unreachable!()
    };
    assert!(inbox_view.task_ids().is_empty());

    let ViewResult::Anytime(anytime_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Anytime), today)
    else {
        unreachable!()
    };
    let anytime_ids = anytime_view.all_task_ids();
    assert!(anytime_ids.contains(&id_unheaded));
    assert!(anytime_ids.contains(&id_active_headed));
    assert!(anytime_ids.contains(&id_area_direct));
    for hidden in [
        id_arch_today,
        id_arch_upcoming,
        id_arch_someday,
        id_arch_completed,
        id_arch_inbox,
    ] {
        assert!(!anytime_ids.contains(&hidden));
    }

    let ViewResult::Upcoming(upcoming_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Upcoming), today)
    else {
        unreachable!()
    };
    assert!(upcoming_view.scheduled_task_ids().is_empty());
    assert!(
        upcoming_view
            .days
            .iter()
            .all(|d| d.deadline_callouts.is_empty())
    );

    let ViewResult::Someday(someday_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Someday), today)
    else {
        unreachable!()
    };
    assert!(someday_view.task_ids().is_empty());

    let ViewResult::Area(area_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Area { area_id }),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(
        area_view
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_area_direct]
    );
    assert!(area_view.later_tasks.is_empty());

    let ViewResult::Tomorrow(tomorrow_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Tomorrow), today)
    else {
        unreachable!()
    };
    assert!(tomorrow_view.tasks.is_empty());
    assert!(tomorrow_view.deadline_callouts.is_empty());

    let ViewResult::Deadlines(deadlines_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Deadlines), today)
    else {
        unreachable!()
    };
    assert!(deadlines_view.tasks.is_empty());

    let ViewResult::GlobalTag(tag_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::GlobalTag { tag_id }),
        today,
    ) else {
        unreachable!()
    };
    assert!(tag_view.tasks.is_empty());

    let summary = inspect_workspace(&state, user, today, 0);
    assert_eq!(summary.inbox_count, 0);
    assert_eq!(summary.today_count, 0);
    assert_eq!(summary.upcoming_count, 0);
    assert_eq!(summary.someday_task_count, 0);
    assert_eq!(summary.anytime_count, 3);

    // Trashed and logged tasks under an archived heading stay excluded from `archived_headings`
    // and remain visible in Trash and Logbook respectively.
    let ViewResult::Trash(trash_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Trash), today)
    else {
        unreachable!()
    };
    assert_eq!(
        trash_view
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_arch_trashed]
    );

    let ViewResult::Logbook(logbook_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Logbook), today)
    else {
        unreachable!()
    };
    assert_eq!(
        logbook_view
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_arch_logged]
    );

    // 3. Unarchiving restores the heading and all its tasks across ProjectView and smart views.
    state.headings.get_mut(&archived_hid).unwrap().archived_at = None;

    let ViewResult::Project(proj_restored) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project { project_id: pid }),
        today,
    ) else {
        unreachable!()
    };
    assert!(proj_restored.archived_headings.is_empty());
    assert_eq!(proj_restored.headings.len(), 2);
    let restored_sec = proj_restored
        .headings
        .iter()
        .find(|h| h.heading_id == archived_hid)
        .unwrap();
    assert_eq!(
        restored_sec
            .tasks
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![id_arch_today, id_arch_completed, id_arch_inbox]
    );
    let later_ids: Vec<_> = proj_restored
        .later_tasks
        .iter()
        .map(|t| t.task_id)
        .collect();
    assert_eq!(later_ids, vec![id_arch_upcoming, id_arch_someday]);

    let ViewResult::Today(today_restored) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    assert!(today_restored.all_task_ids().contains(&id_arch_today));
    assert!(today_restored.all_task_ids().contains(&id_arch_completed));
    assert_eq!(today_restored.total_effort_minutes, 30);

    let ViewResult::Upcoming(upcoming_restored) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Upcoming), today)
    else {
        unreachable!()
    };
    assert_eq!(
        upcoming_restored.scheduled_task_ids(),
        vec![id_arch_upcoming]
    );

    let ViewResult::Someday(someday_restored) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Someday), today)
    else {
        unreachable!()
    };
    assert_eq!(someday_restored.task_ids(), vec![id_arch_someday]);

    let ViewResult::Inbox(inbox_restored) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Inbox), today)
    else {
        unreachable!()
    };
    assert_eq!(inbox_restored.task_ids(), vec![id_arch_inbox]);
}

#[test]
fn logbook_filters_trash_and_special_views() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let tomorrow = date(2026, 11, 28);
    let mut state = WorkspaceState::new();

    let tag_work = Tag {
        id: TagId::new(),
        name: "Work".to_string(),
        parent_id: None,
        shortcut_slot: Some(1),
        created_at: ts(1),
        updated_at: ts(1),
    };
    let tag_rust = Tag {
        id: TagId::new(),
        name: "Rust".to_string(),
        parent_id: Some(tag_work.id),
        shortcut_slot: None,
        created_at: ts(1),
        updated_at: ts(1),
    };
    let tag_work_id = tag_work.id;
    let tag_rust_id = tag_rust.id;
    state.tags.insert(tag_work_id, tag_work);
    state.tags.insert(tag_rust_id, tag_rust);

    // Completed & logged task
    let mut t_comp = make_task(user, "Completed task", ProcessingState::Processed, None);
    t_comp.lifecycle = LifecycleState::Completed { at: ts(100) };
    t_comp.logged_at = Some(ts(200));
    let t_comp_id = t_comp.id;
    state.tasks.insert(t_comp_id, t_comp);

    // Canceled & logged task
    let mut t_canc = make_task(user, "Canceled task", ProcessingState::Processed, None);
    t_canc.lifecycle = LifecycleState::Canceled { at: ts(150) };
    t_canc.logged_at = Some(ts(300));
    let t_canc_id = t_canc.id;
    state.tasks.insert(t_canc_id, t_canc);

    // Trashed task
    let mut t_trash = make_task(user, "Trashed task", ProcessingState::Processed, None);
    t_trash.trashed_at = Some(ts(400));
    let t_trash_id = t_trash.id;
    state.tasks.insert(t_trash_id, t_trash);

    // Tomorrow + Deadline + Tagged task
    let mut t_tmrw = make_task(user, "Tomorrow tagged", ProcessingState::Processed, None);
    t_tmrw.deadline = Some(date(2026, 12, 5));
    t_tmrw.tag_ids = vec![tag_rust_id];
    let t_tmrw_id = t_tmrw.id;
    state.tasks.insert(t_tmrw_id, t_tmrw);
    state.user_task_plans.insert(
        (user, t_tmrw_id),
        make_plan(user, t_tmrw_id, PlanningBucket::Scheduled(tomorrow), false),
    );

    // Logged project + Active project
    let mut p_logged = make_project(user, "Shipped M0", None, PlanningBucket::Active);
    p_logged.lifecycle = LifecycleState::Completed { at: ts(500) };
    p_logged.logged_at = Some(ts(500));
    let p_logged_id = p_logged.id;
    state.projects.insert(p_logged_id, p_logged);

    let p_open = make_project(user, "M1 Core", None, PlanningBucket::Active);
    let p_open_id = p_open.id;
    state.projects.insert(p_open_id, p_open);

    // Logbook All / Completed / Canceled
    let ViewResult::Logbook(lb_all) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Logbook), today)
    else {
        unreachable!()
    };
    assert_eq!(
        lb_all.tasks.iter().map(|t| t.task_id).collect::<Vec<_>>(),
        vec![t_canc_id, t_comp_id] // descending logged_at
    );
    assert_eq!(lb_all.projects.len(), 1);

    let ViewResult::Logbook(lb_comp) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Logbook).with_logbook_filter(LogbookFilter::Completed),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(lb_comp.tasks.len(), 1);
    assert_eq!(lb_comp.tasks[0].task_id, t_comp_id);

    let ViewResult::Logbook(lb_canc) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Logbook).with_logbook_filter(LogbookFilter::Canceled),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(lb_canc.tasks.len(), 1);
    assert_eq!(lb_canc.tasks[0].task_id, t_canc_id);

    // Trash
    let ViewResult::Trash(trash) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Trash), today)
    else {
        unreachable!()
    };
    assert_eq!(trash.tasks.len(), 1);
    assert_eq!(trash.tasks[0].task_id, t_trash_id);

    // Tomorrow
    let ViewResult::Tomorrow(tmrw) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Tomorrow), today)
    else {
        unreachable!()
    };
    assert_eq!(tmrw.date, tomorrow);
    assert_eq!(tmrw.tasks.len(), 1);
    assert_eq!(tmrw.tasks[0].task_id, t_tmrw_id);

    // Deadlines
    let ViewResult::Deadlines(deadlines) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Deadlines), today)
    else {
        unreachable!()
    };
    assert_eq!(deadlines.tasks.len(), 1);
    assert_eq!(deadlines.tasks[0].task_id, t_tmrw_id);

    // AllProjects & LoggedProjects
    let ViewResult::AllProjects(all_p) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::AllProjects), today)
    else {
        unreachable!()
    };
    assert_eq!(all_p.active_projects.len(), 1);
    assert_eq!(all_p.active_projects[0].project_id, p_open_id);

    let ViewResult::LoggedProjects(logged_p) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::LoggedProjects),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(logged_p.projects.len(), 1);
    assert_eq!(logged_p.projects[0].project_id, p_logged_id);

    // GlobalTag expands Work -> [Work, Rust] and finds t_tmrw
    let ViewResult::GlobalTag(gt) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::GlobalTag {
            tag_id: tag_work_id,
        }),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(gt.tag_name.as_deref(), Some("Work"));
    assert_eq!(gt.expanded_tag_ids, vec![tag_work_id, tag_rust_id]);
    assert_eq!(gt.tasks.len(), 1);
    assert_eq!(gt.tasks[0].task_id, t_tmrw_id);

    // Repeating view (with a paused template + active template)
    let tpl_id = RepeatTemplateId::new();
    state.repeat_templates.insert(
        tpl_id,
        RepeatTemplate {
            id: tpl_id,
            target_kind: RepeatTargetKind::Task,
            title: "Daily check".to_string(),
            notes: String::new(),
            parent: None,
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Daily { interval: 1 },
            deadline_offset_days: None,
            reminder_time: None,
            end_date: None,
            paused: false,
            stopped_at: None,
            created_by: user,
            updated_at: ts(1),
        },
    );
    let ViewResult::Repeating(rep) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Repeating), today)
    else {
        unreachable!()
    };
    assert_eq!(rep.templates.len(), 1);
    assert_eq!(rep.templates[0].next_occurrence, Some(today));

    // Workspace summary
    let summary = inspect_workspace(&state, user, today, 0);
    assert_eq!(summary.upcoming_count, 1);
    assert_eq!(summary.logbook_task_count, 2);
    assert_eq!(summary.trash_task_count, 1);
    assert_eq!(summary.active_sidebar_project_count, 1);
}

#[test]
fn visibility_edge_cases_parent_states_someday_deadline_and_rollover() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let yesterday = date(2026, 11, 26);
    let yesterday_ms = yesterday.days_since(date(1970, 1, 1)) * 86_400_000 + 3_600_000;
    let today_ms = today.days_since(date(1970, 1, 1)) * 86_400_000 + 3_600_000;
    let mut state = WorkspaceState::new();

    // Parent projects covering all 6 inactive states + 2 active states
    let p_active = make_project(user, "Active", None, PlanningBucket::Active);
    let p_started_today = make_project(user, "Today Start", None, PlanningBucket::Scheduled(today));
    let mut p_trashed = make_project(user, "Trashed", None, PlanningBucket::Active);
    p_trashed.trashed_at = Some(ts(1));
    let mut p_completed = make_project(user, "Completed", None, PlanningBucket::Active);
    p_completed.lifecycle = LifecycleState::Completed { at: ts(1) };
    let mut p_canceled = make_project(user, "Canceled", None, PlanningBucket::Active);
    p_canceled.lifecycle = LifecycleState::Canceled { at: ts(1) };
    let mut p_logged = make_project(user, "Logged", None, PlanningBucket::Active);
    p_logged.logged_at = Some(ts(1));
    let p_someday = make_project(user, "Someday", None, PlanningBucket::Someday);
    let p_future = make_project(
        user,
        "Future",
        None,
        PlanningBucket::Scheduled(date(2026, 12, 1)),
    );

    let inactive_pids = [
        p_trashed.id,
        p_completed.id,
        p_canceled.id,
        p_logged.id,
        p_someday.id,
        p_future.id,
    ];
    let active_pids = [p_active.id, p_started_today.id];

    for p in [
        p_active,
        p_started_today,
        p_trashed,
        p_completed,
        p_canceled,
        p_logged,
        p_someday,
        p_future,
    ] {
        state.projects.insert(p.id, p);
    }

    for pid in inactive_pids {
        let mut t = make_task(
            user,
            "Inactive parent deadline today",
            ProcessingState::Processed,
            Some(TaskParent::Project {
                project_id: pid,
                heading_id: None,
            }),
        );
        t.deadline = Some(today);
        assert!(!crate::query::is_parent_project_active(&state, &t, today));
        // Overdue/today deadline must NOT surface in Today when parent project is inactive.
        assert!(!crate::query::is_visible_in_today(
            &state, &t, None, today, 0
        ));
    }

    for pid in active_pids {
        let mut t = make_task(
            user,
            "Active parent deadline today",
            ProcessingState::Processed,
            Some(TaskParent::Project {
                project_id: pid,
                heading_id: None,
            }),
        );
        t.deadline = Some(today);
        assert!(crate::query::is_parent_project_active(&state, &t, today));
        assert!(crate::query::is_visible_in_today(
            &state, &t, None, today, 0
        ));
    }

    // Someday task with deadline <= today does NOT leak into Today.
    let mut t_someday_due = make_task(user, "Someday due", ProcessingState::Processed, None);
    t_someday_due.deadline = Some(today);
    let plan_someday = make_plan(user, t_someday_due.id, PlanningBucket::Someday, false);
    assert!(!crate::query::is_visible_in_today(
        &state,
        &t_someday_due,
        Some(&plan_someday),
        today,
        0
    ));

    // Manual-logging canceled today appears in Today; completed yesterday does not.
    let mut t_canc_today = make_task(user, "Canceled today", ProcessingState::Processed, None);
    t_canc_today.lifecycle = LifecycleState::Canceled { at: ts(today_ms) };
    assert!(crate::query::is_visible_in_today(
        &state,
        &t_canc_today,
        None,
        today,
        0
    ));

    let mut t_comp_yest = make_task(
        user,
        "Completed yesterday",
        ProcessingState::Processed,
        None,
    );
    t_comp_yest.lifecycle = LifecycleState::Completed {
        at: ts(yesterday_ms),
    };
    assert!(!crate::query::is_visible_in_today(
        &state,
        &t_comp_yest,
        None,
        today,
        0
    ));

    // Rollover only touches open items with scheduled < today; today's evening item stays untouched.
    let t_today_eve = make_task(user, "Tonight", ProcessingState::Processed, None);
    let t_yest_eve_done = {
        let mut t = make_task(user, "Done last night", ProcessingState::Processed, None);
        t.lifecycle = LifecycleState::Completed {
            at: ts(yesterday_ms),
        };
        t
    };
    let t_today_eve_id = t_today_eve.id;
    let t_yest_eve_done_id = t_yest_eve_done.id;
    state.tasks.insert(t_today_eve_id, t_today_eve);
    state.tasks.insert(t_yest_eve_done_id, t_yest_eve_done);
    state.user_task_plans.insert(
        (user, t_today_eve_id),
        make_plan(user, t_today_eve_id, PlanningBucket::Scheduled(today), true),
    );
    state.user_task_plans.insert(
        (user, t_yest_eve_done_id),
        make_plan(
            user,
            t_yest_eve_done_id,
            PlanningBucket::Scheduled(yesterday),
            true,
        ),
    );

    let rolled = midnight_rollover_check(&mut state, user, today, ts(today_ms));
    assert!(rolled.is_empty());
    assert!(
        state
            .user_task_plans
            .get(&(user, t_today_eve_id))
            .unwrap()
            .evening_intent
    );
}

#[test]
fn tag_and_filter_applies_across_today_upcoming_and_project_views() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    let tag_work = Tag {
        id: TagId::new(),
        name: "Work".to_string(),
        parent_id: None,
        shortcut_slot: Some(1),
        created_at: ts(1),
        updated_at: ts(1),
    };
    let tag_rust = Tag {
        id: TagId::new(),
        name: "Rust".to_string(),
        parent_id: Some(tag_work.id),
        shortcut_slot: None,
        created_at: ts(1),
        updated_at: ts(1),
    };
    let tag_urgent = Tag {
        id: TagId::new(),
        name: "Urgent".to_string(),
        parent_id: None,
        shortcut_slot: Some(2),
        created_at: ts(1),
        updated_at: ts(1),
    };
    let work_id = tag_work.id;
    let rust_id = tag_rust.id;
    let urgent_id = tag_urgent.id;
    state.tags.insert(work_id, tag_work);
    state.tags.insert(rust_id, tag_rust);
    state.tags.insert(urgent_id, tag_urgent);

    let mut proj = make_project(user, "Core", None, PlanningBucket::Active);
    proj.tag_ids = vec![rust_id];
    let pid = proj.id;
    state.projects.insert(pid, proj);

    let mut t_match = make_task(
        user,
        "Inherits Rust + direct Urgent",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: None,
        }),
    );
    t_match.tag_ids = vec![urgent_id];
    let t_only_rust = make_task(
        user,
        "Inherits Rust only",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: None,
        }),
    );
    let t_match_id = t_match.id;
    let t_only_rust_id = t_only_rust.id;
    state.tasks.insert(t_match_id, t_match);
    state.tasks.insert(t_only_rust_id, t_only_rust);
    state.user_task_plans.insert(
        (user, t_match_id),
        make_plan(user, t_match_id, PlanningBucket::Scheduled(today), false),
    );
    state.user_task_plans.insert(
        (user, t_only_rust_id),
        make_plan(
            user,
            t_only_rust_id,
            PlanningBucket::Scheduled(today),
            false,
        ),
    );

    let filter = vec![work_id, urgent_id];
    let ViewResult::Today(today_filtered) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Today).with_tags(filter.clone()),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(today_filtered.all_task_ids(), vec![t_match_id]);

    let ViewResult::Project(proj_filtered) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project { project_id: pid }).with_tags(filter),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(proj_filtered.unheaded_tasks.len(), 1);
    assert_eq!(proj_filtered.unheaded_tasks[0].task_id, t_match_id);
}

#[test]
fn review_regressions_scheduled_terminal_expiry_area_order_tomorrow_dedup_and_year_9999_clamp() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let yesterday = date(2026, 11, 26);
    let tomorrow = date(2026, 11, 28);
    let yesterday_ms = yesterday.days_since(date(1970, 1, 1)) * 86_400_000 + 3_600_000;
    let today_ms = today.days_since(date(1970, 1, 1)) * 86_400_000 + 3_600_000;

    let mut state = WorkspaceState::new();

    // 1. Unlogged task scheduled <= today but completed/canceled YESTERDAY expires from Today;
    //    scheduled <= today and completed TODAY remains visible in Today.
    let mut t_sched_comp_yest = make_task(
        user,
        "Scheduled & completed yesterday",
        ProcessingState::Processed,
        None,
    );
    t_sched_comp_yest.lifecycle = LifecycleState::Completed {
        at: ts(yesterday_ms),
    };
    let mut t_sched_canc_yest = make_task(
        user,
        "Scheduled & canceled yesterday",
        ProcessingState::Processed,
        None,
    );
    t_sched_canc_yest.lifecycle = LifecycleState::Canceled {
        at: ts(yesterday_ms),
    };
    let mut t_sched_comp_today = make_task(
        user,
        "Scheduled & completed today",
        ProcessingState::Processed,
        None,
    );
    t_sched_comp_today.lifecycle = LifecycleState::Completed { at: ts(today_ms) };

    let id_comp_yest = t_sched_comp_yest.id;
    let id_canc_yest = t_sched_canc_yest.id;
    let id_comp_today = t_sched_comp_today.id;
    state.tasks.insert(id_comp_yest, t_sched_comp_yest);
    state.tasks.insert(id_canc_yest, t_sched_canc_yest);
    state.tasks.insert(id_comp_today, t_sched_comp_today);

    for tid in [id_comp_yest, id_canc_yest, id_comp_today] {
        state.user_task_plans.insert(
            (user, tid),
            make_plan(user, tid, PlanningBucket::Scheduled(yesterday), false),
        );
    }

    let ViewResult::Today(today_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    assert_eq!(today_view.all_task_ids(), vec![id_comp_today]);

    // 2. Area view respects OrderContext::Area manual order for both active and later projects.
    let area = make_area(user, "Eng");
    let area_id = area.id;
    state.areas.insert(area_id, area);

    let p_a1 = make_project(user, "Alpha Active", Some(area_id), PlanningBucket::Active);
    let p_a2 = make_project(user, "Beta Active", Some(area_id), PlanningBucket::Active);
    let p_l1 = make_project(user, "Alpha Later", Some(area_id), PlanningBucket::Someday);
    let p_l2 = make_project(user, "Beta Later", Some(area_id), PlanningBucket::Someday);
    let (pa1_id, pa2_id, pl1_id, pl2_id) = (p_a1.id, p_a2.id, p_l1.id, p_l2.id);
    for p in [p_a1, p_a2, p_l1, p_l2] {
        state.projects.insert(p.id, p);
    }
    // Reverse order via OrderContext::Area(area_id): p_a2 before p_a1, p_l2 before p_l1.
    for (item_id, key) in [
        (pa2_id.as_uuid(), "a0"),
        (pa1_id.as_uuid(), "a1"),
        (pl2_id.as_uuid(), "a0"),
        (pl1_id.as_uuid(), "a1"),
    ] {
        state.order_entries.insert(
            (OrderContext::Area(area_id), item_id),
            OrderEntry {
                context: OrderContext::Area(area_id),
                item_id,
                position: OrderKey::new(key).unwrap(),
                updated_at: ts(1),
            },
        );
    }

    let ViewResult::Area(area_view) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Area { area_id }),
        today,
    ) else {
        unreachable!()
    };
    assert_eq!(
        area_view
            .active_projects
            .iter()
            .map(|p| p.project_id)
            .collect::<Vec<_>>(),
        vec![pa2_id, pa1_id]
    );
    assert_eq!(
        area_view
            .later_projects
            .iter()
            .map(|p| p.project_id)
            .collect::<Vec<_>>(),
        vec![pl2_id, pl1_id]
    );

    // 3. Tomorrow view deduplicates repeat forecasts already materialized in state.
    let tpl_id = RepeatTemplateId::new();
    state.repeat_templates.insert(
        tpl_id,
        RepeatTemplate {
            id: tpl_id,
            target_kind: RepeatTargetKind::Task,
            title: "Daily sync".to_string(),
            notes: String::new(),
            parent: None,
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Daily { interval: 1 },
            deadline_offset_days: None,
            reminder_time: None,
            end_date: None,
            paused: false,
            stopped_at: None,
            created_by: user,
            updated_at: ts(1),
        },
    );
    let materialized_id = crate::calendar::deterministic_occurrence_uuid(tpl_id, tomorrow);
    let mut materialized_task = make_task(user, "Daily sync", ProcessingState::Processed, None);
    materialized_task.id = materialized_id;
    state.tasks.insert(materialized_id, materialized_task);

    let ViewResult::Tomorrow(tmrw_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Tomorrow), today)
    else {
        unreachable!()
    };
    assert!(
        tmrw_view.repeat_forecasts.is_empty(),
        "already-materialized tomorrow occurrence should not duplicate in repeat_forecasts"
    );

    // 4. Upcoming clamps repeat forecast horizon to 9999-12-31 instead of dropping forecasts.
    let near_max = date(9999, 12, 28);
    let ViewResult::Upcoming(upcoming_near_max) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Upcoming), near_max)
    else {
        unreachable!()
    };
    // Dec 29, 30, 31 should still receive repeat forecasts (3 days before 9999-12-31).
    let forecast_dates: Vec<CalendarDate> = upcoming_near_max
        .days
        .iter()
        .flat_map(|d| d.repeat_forecasts.iter().map(|f| f.start_date))
        .collect();
    assert_eq!(
        forecast_dates,
        vec![date(9999, 12, 29), date(9999, 12, 30), date(9999, 12, 31)]
    );
}

#[test]
fn perf_5000_tasks_200_projects_under_5ms() {
    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();

    // 10 areas
    let mut area_ids = Vec::with_capacity(10);
    for i in 0..10u32 {
        let mut a = make_area(user, &format!("Area {i:02}"));
        a.created_at = ts(i64::from(i));
        area_ids.push(a.id);
        state.areas.insert(a.id, a);
    }

    // 200 projects (160 active, 20 Someday, 20 future-scheduled)
    let mut project_ids = Vec::with_capacity(200);
    for i in 0..200u32 {
        let planning = if i < 160 {
            PlanningBucket::Active
        } else if i < 180 {
            PlanningBucket::Someday
        } else {
            PlanningBucket::Scheduled(today.add_days(20).unwrap())
        };
        let area_id = if i < 150 {
            Some(area_ids[(i as usize) % area_ids.len()])
        } else {
            None
        };
        let mut p = make_project(user, &format!("Project {i:03}"), area_id, planning);
        p.created_at = ts(i64::from(i));
        project_ids.push(p.id);
        state.projects.insert(p.id, p);
    }

    // 5,000 tasks distributed across Today, This Evening, Anytime, Upcoming, Someday, Logbook
    for i in 0..5_000u32 {
        let parent = if i % 10 == 0 {
            None
        } else if i % 10 == 1 {
            Some(TaskParent::Area(area_ids[(i as usize) % area_ids.len()]))
        } else {
            Some(TaskParent::Project {
                project_id: project_ids[(i as usize) % project_ids.len()],
                heading_id: None,
            })
        };
        let title = if i % 250 == 0 {
            format!("Quarterly architecture review #{i}")
        } else {
            format!("Task deliverable item #{i}")
        };
        let mut t = make_task(user, &title, ProcessingState::Processed, parent);
        t.effort_minutes = Some(((i % 6) as u16 + 1) * 10);
        t.created_at = ts(1_764_201_600_000 + i64::from(i));

        let (planning, evening) = match i % 20 {
            0..=2 => (PlanningBucket::Scheduled(today), false), // 15% daytime Today
            3 => (PlanningBucket::Scheduled(today), true),      // 5% This Evening
            4 => (
                PlanningBucket::Scheduled(today.add_days(-2).unwrap()),
                false,
            ), // 5% overdue Today
            5..=8 => (
                PlanningBucket::Scheduled(today.add_days(i32::from((i % 45) as u16) + 1).unwrap()),
                false,
            ), // 20% Upcoming
            9 => (PlanningBucket::Someday, false),              // 5% Someday
            _ => (PlanningBucket::Active, false),               // 50% Anytime
        };
        if i % 25 == 0 {
            t.deadline = Some(today.add_days(i32::from((i % 30) as u16) + 1).unwrap());
        }

        let tid = t.id;
        state.tasks.insert(tid, t);
        state
            .user_task_plans
            .insert((user, tid), make_plan(user, tid, planning, evening));

        if i < 500 {
            let cid = ChecklistItemId::new();
            state.checklist_items.insert(
                cid,
                ChecklistItem {
                    id: cid,
                    task_id: tid,
                    text: format!("Step {i}"),
                    completed: i % 2 == 0,
                    created_at: ts(i64::from(i)),
                    updated_at: ts(i64::from(i)),
                },
            );
        }
    }

    // Measure Today
    let t0 = Instant::now();
    let ViewResult::Today(today_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    let today_elapsed = t0.elapsed();
    assert!(!today_view.daytime.is_empty());
    assert!(!today_view.evening.is_empty());

    // Measure Anytime
    let t1 = Instant::now();
    let ViewResult::Anytime(anytime_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Anytime), today)
    else {
        unreachable!()
    };
    let anytime_elapsed = t1.elapsed();
    assert!(!anytime_view.groups.is_empty());
    assert!(!anytime_view.yellow_star_task_ids.is_empty());

    // Measure Upcoming
    let t2 = Instant::now();
    let ViewResult::Upcoming(upcoming_view) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Upcoming), today)
    else {
        unreachable!()
    };
    let upcoming_elapsed = t2.elapsed();
    assert_eq!(upcoming_view.days.len(), 7);
    assert!(!upcoming_view.months.is_empty());

    // Measure QuickFind
    let t3 = Instant::now();
    let search_res = quick_find(&state, "architecture", CommandPaletteTab::All);
    let search_elapsed = t3.elapsed();
    assert_eq!(search_res.matched_task_ids().len(), 20);

    println!(
        "perf(5000 tasks, 200 projects): Today={:?} Anytime={:?} Upcoming={:?} QuickFind={:?}",
        today_elapsed, anytime_elapsed, upcoming_elapsed, search_elapsed
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            today_elapsed.as_micros() < 5_000,
            "Today took {:?} (>5ms)",
            today_elapsed
        );
        assert!(
            anytime_elapsed.as_micros() < 5_000,
            "Anytime took {:?} (>5ms)",
            anytime_elapsed
        );
        assert!(
            upcoming_elapsed.as_micros() < 5_000,
            "Upcoming took {:?} (>5ms)",
            upcoming_elapsed
        );
        assert!(
            search_elapsed.as_micros() < 5_000,
            "QuickFind took {:?} (>5ms)",
            search_elapsed
        );
    }

    #[cfg(debug_assertions)]
    {
        assert!(
            today_elapsed.as_millis() < 250,
            "Today debug took {:?}",
            today_elapsed
        );
        assert!(
            anytime_elapsed.as_millis() < 250,
            "Anytime debug took {:?}",
            anytime_elapsed
        );
        assert!(
            upcoming_elapsed.as_millis() < 250,
            "Upcoming debug took {:?}",
            upcoming_elapsed
        );
        assert!(
            search_elapsed.as_millis() < 250,
            "QuickFind debug took {:?}",
            search_elapsed
        );
    }
}

#[test]
fn qa_edge_cases_multi_user_isolation_pre_rollover_evening_and_utc_offset() {
    let user_a = UserId::new();
    let user_b = UserId::new();
    let today = date(2026, 11, 27);
    let yesterday = date(2026, 11, 26);
    let today_00_utc_ms = today.days_since(date(1970, 1, 1)) * 86_400_000;
    let mut state = WorkspaceState::new();

    // 1. Multi-user UserTaskPlan isolation + pre-rollover overdue evening_intent.
    let shared = make_task(user_a, "Shared task", ProcessingState::Processed, None);
    let shared_id = shared.id;
    state.tasks.insert(shared_id, shared);
    state.user_task_plans.insert(
        (user_a, shared_id),
        make_plan(
            user_a,
            shared_id,
            PlanningBucket::Scheduled(yesterday),
            true,
        ),
    );
    state.user_task_plans.insert(
        (user_b, shared_id),
        make_plan(user_b, shared_id, PlanningBucket::Someday, false),
    );

    // Pre-rollover: overdue evening item renders in daytime Today (not evening) for user_a.
    let ViewResult::Today(a_today_before) =
        evaluate_view(&state, user_a, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    assert_eq!(
        a_today_before
            .daytime
            .iter()
            .map(|t| t.task_id)
            .collect::<Vec<_>>(),
        vec![shared_id]
    );
    assert!(a_today_before.evening.is_empty());
    assert!(!a_today_before.daytime[0].evening_intent);
    assert!(!crate::query::is_visible_in_this_evening(
        &state,
        &state.tasks[&shared_id],
        state.user_task_plans.get(&(user_a, shared_id)),
        today,
        0
    ));

    // For user_b, same task is Someday (not Today, not Anytime).
    let ViewResult::Today(b_today) =
        evaluate_view(&state, user_b, ViewQuery::new(ViewKind::Today), today)
    else {
        unreachable!()
    };
    let ViewResult::Anytime(b_anytime) =
        evaluate_view(&state, user_b, ViewQuery::new(ViewKind::Anytime), today)
    else {
        unreachable!()
    };
    let ViewResult::Someday(b_someday) =
        evaluate_view(&state, user_b, ViewQuery::new(ViewKind::Someday), today)
    else {
        unreachable!()
    };
    assert!(b_today.all_task_ids().is_empty());
    assert!(b_anytime.all_task_ids().is_empty());
    assert_eq!(b_someday.task_ids(), vec![shared_id]);

    // Rollover for user_a clears user_a's overdue task + overdue project evening_intent,
    // while leaving user_b's overdue evening plan untouched.
    let mut overdue_proj = make_project(
        user_a,
        "Overdue evening project",
        None,
        PlanningBucket::Scheduled(yesterday),
    );
    overdue_proj.evening_intent = true;
    let overdue_proj_id = overdue_proj.id;
    state.projects.insert(overdue_proj_id, overdue_proj);

    let b_overdue = make_task(user_b, "User B overdue", ProcessingState::Processed, None);
    let b_overdue_id = b_overdue.id;
    state.tasks.insert(b_overdue_id, b_overdue);
    state.user_task_plans.insert(
        (user_b, b_overdue_id),
        make_plan(
            user_b,
            b_overdue_id,
            PlanningBucket::Scheduled(yesterday),
            true,
        ),
    );

    let rolled = midnight_rollover_check(&mut state, user_a, today, ts(today_00_utc_ms));
    assert_eq!(rolled.len(), 1);
    assert_eq!(rolled[0].task_id, shared_id);
    assert!(!rolled[0].evening_intent);
    assert_eq!(rolled[0].planning, PlanningBucket::Scheduled(yesterday));
    assert!(!state.projects[&overdue_proj_id].evening_intent);
    assert!(state.user_task_plans[&(user_b, b_overdue_id)].evening_intent);

    // 2. Manual-logging completed/canceled expiry respects non-zero utc_offset_minutes.
    let mut t_early_utc = make_task(
        user_a,
        "Completed 01:00 UTC",
        ProcessingState::Processed,
        None,
    );
    t_early_utc.lifecycle = LifecycleState::Completed {
        at: ts(today_00_utc_ms + 3_600_000),
    };
    let mut t_late_prev_utc = make_task(
        user_a,
        "Canceled 23:30 prev UTC",
        ProcessingState::Processed,
        None,
    );
    t_late_prev_utc.lifecycle = LifecycleState::Canceled {
        at: ts(today_00_utc_ms - 1_800_000),
    };
    let early_id = t_early_utc.id;
    let late_prev_id = t_late_prev_utc.id;
    state.tasks.insert(early_id, t_early_utc);
    state.tasks.insert(late_prev_id, t_late_prev_utc);

    let ViewResult::Today(utc_view) = evaluate_view(
        &state,
        user_a,
        ViewQuery::new(ViewKind::Today).with_utc_offset_minutes(0),
        today,
    ) else {
        unreachable!()
    };
    assert!(utc_view.all_task_ids().contains(&early_id));
    assert!(!utc_view.all_task_ids().contains(&late_prev_id));

    // At UTC-5 (-300m), 2026-11-27T01:00Z is 2026-11-26 20:00 -> expired from Today.
    let ViewResult::Today(utc_minus_5) = evaluate_view(
        &state,
        user_a,
        ViewQuery::new(ViewKind::Today).with_utc_offset_minutes(-300),
        today,
    ) else {
        unreachable!()
    };
    assert!(!utc_minus_5.all_task_ids().contains(&early_id));
    assert!(!utc_minus_5.all_task_ids().contains(&late_prev_id));

    // At UTC+2 (+120m), 2026-11-26T23:30Z is 2026-11-27 01:30 -> retained in Today.
    let ViewResult::Today(utc_plus_2) = evaluate_view(
        &state,
        user_a,
        ViewQuery::new(ViewKind::Today).with_utc_offset_minutes(120),
        today,
    ) else {
        unreachable!()
    };
    assert!(utc_plus_2.all_task_ids().contains(&early_id));
    assert!(utc_plus_2.all_task_ids().contains(&late_prev_id));
}

#[test]
fn project_headings_follow_manual_order_context_and_preserve_grouped_tasks() {
    use crate::action::DomainAction;
    use crate::model::{ActorId, ActorType, OpId};

    let user = UserId::new();
    let today = date(2026, 11, 27);
    let mut state = WorkspaceState::new();
    let project = make_project(user, "Heading Order", None, PlanningBucket::Active);
    let project_id = project.id;
    state.projects.insert(project_id, project);

    let h1 = HeadingId::new();
    let h2 = HeadingId::new();
    let h3 = HeadingId::new();
    for (hid, title, created_ms) in [
        (h1, "Discovery", 100),
        (h2, "Build", 200),
        (h3, "Launch", 300),
    ] {
        state.headings.insert(
            hid,
            Heading {
                id: hid,
                project_id,
                title: title.into(),
                archived_at: None,
                trashed_at: None,
                created_at: ts(created_ms),
                updated_at: ts(created_ms),
            },
        );
    }

    let t1 = make_task(
        user,
        "H1 First",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id,
            heading_id: Some(h1),
        }),
    );
    let t2 = make_task(
        user,
        "H1 Second",
        ProcessingState::Processed,
        Some(TaskParent::Project {
            project_id,
            heading_id: Some(h1),
        }),
    );
    let (t1_id, t2_id) = (t1.id, t2.id);
    state.tasks.insert(t1_id, t1);
    state.tasks.insert(t2_id, t2);
    state.order_entries.insert(
        (OrderContext::Heading(h1), t1_id.as_uuid()),
        OrderEntry {
            context: OrderContext::Heading(h1),
            item_id: t1_id.as_uuid(),
            position: OrderKey::new("A").unwrap(),
            updated_at: ts(10),
        },
    );
    state.order_entries.insert(
        (OrderContext::Heading(h1), t2_id.as_uuid()),
        OrderEntry {
            context: OrderContext::Heading(h1),
            item_id: t2_id.as_uuid(),
            position: OrderKey::new("B").unwrap(),
            updated_at: ts(10),
        },
    );

    // Apply ReorderItem on OrderContext::Project(project_id) to place h2 before h1 (leaving h3 unpositioned last).
    let ctx = ActionContext {
        today: Some(today),
        ..ActionContext::default()
    };
    for (idx, (hid, key)) in [(h2, "G"), (h1, "V")].into_iter().enumerate() {
        apply_action_with_context(
            &mut state,
            DomainAction::ReorderItem {
                context: OrderContext::Project(project_id),
                item_id: hid.as_uuid(),
                position: OrderKey::new(key).unwrap(),
            },
            ActionMetadata {
                op_id: OpId::new(),
                actor_id: ActorId::from_uuid(user.as_uuid()),
                actor_type: ActorType::Human,
                timestamp_ms: ts(500 + idx as i64),
            },
            ctx,
        )
        .expect("reorder heading");
    }

    let ViewResult::Project(proj) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project { project_id }),
        today,
    ) else {
        unreachable!()
    };
    let heading_ids: Vec<HeadingId> = proj.headings.iter().map(|h| h.heading_id).collect();
    assert_eq!(heading_ids, vec![h2, h1, h3]);
    let h1_task_ids: Vec<TaskId> = proj.headings[1].tasks.iter().map(|t| t.task_id).collect();
    assert_eq!(h1_task_ids, vec![t1_id, t2_id]);
}

#[test]
fn project_view_trash_view_and_search_handle_trashed_headings() {
    let user = UserId::new();
    let today = CalendarDate::new(2026, 12, 1).unwrap();
    let mut state = WorkspaceState::new();

    let project = make_project(user, "Release", None, PlanningBucket::Active);
    let project_id = project.id;
    state.projects.insert(project_id, project);

    let active_hid = HeadingId::new();
    let archived_hid = HeadingId::new();
    let trashed_hid = HeadingId::new();
    let trashed_newer_hid = HeadingId::new();

    state.headings.insert(
        active_hid,
        Heading {
            id: active_hid,
            project_id,
            title: "ActiveSection".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: ts(10),
            updated_at: ts(10),
        },
    );
    state.headings.insert(
        archived_hid,
        Heading {
            id: archived_hid,
            project_id,
            title: "ArchivedSection".to_string(),
            archived_at: Some(ts(20)),
            trashed_at: None,
            created_at: ts(11),
            updated_at: ts(20),
        },
    );
    state.headings.insert(
        trashed_hid,
        Heading {
            id: trashed_hid,
            project_id,
            title: "TrashedSectionOld".to_string(),
            archived_at: Some(ts(30)),
            trashed_at: Some(ts(100)),
            created_at: ts(12),
            updated_at: ts(100),
        },
    );
    state.headings.insert(
        trashed_newer_hid,
        Heading {
            id: trashed_newer_hid,
            project_id,
            title: "TrashedSectionNew".to_string(),
            archived_at: Some(ts(35)),
            trashed_at: Some(ts(200)),
            created_at: ts(13),
            updated_at: ts(200),
        },
    );

    // ProjectView excludes trashed headings from both active and archived heading lists.
    let ViewResult::Project(proj) = evaluate_view(
        &state,
        user,
        ViewQuery::new(ViewKind::Project { project_id }),
        today,
    ) else {
        unreachable!()
    };
    let active_ids: Vec<HeadingId> = proj.headings.iter().map(|h| h.heading_id).collect();
    let archived_ids: Vec<HeadingId> = proj
        .archived_headings
        .iter()
        .map(|h| h.heading_id)
        .collect();
    assert_eq!(active_ids, vec![active_hid]);
    assert_eq!(archived_ids, vec![archived_hid]);

    // TrashView lists trashed headings ordered by trashed_at descending.
    let ViewResult::Trash(trash) =
        evaluate_view(&state, user, ViewQuery::new(ViewKind::Trash), today)
    else {
        unreachable!()
    };
    let trashed_ids: Vec<HeadingId> = trash.headings.iter().map(|h| h.heading_id).collect();
    assert_eq!(trashed_ids, vec![trashed_newer_hid, trashed_hid]);
    assert_eq!(trash.headings[0].project_title.as_deref(), Some("Release"));
    assert_eq!(trash.headings[0].archived_at, Some(ts(35)));
    assert_eq!(trash.headings[0].trashed_at, ts(200));

    // Search excludes trashed headings.
    let hits = crate::search::quick_find(
        &state,
        "TrashedSection",
        crate::search::CommandPaletteTab::All,
    );
    assert!(hits.matched_heading_ids().is_empty());
    let active_hits = crate::search::quick_find(
        &state,
        "ActiveSection",
        crate::search::CommandPaletteTab::All,
    );
    assert_eq!(active_hits.matched_heading_ids(), vec![active_hid]);
}
