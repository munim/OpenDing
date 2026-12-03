//! Shared storage contract test suite for SQLite (WAL + in-memory) and PostgreSQL backends.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use opending_core::{
    ActorId, ActorType, Area, AreaId, CalendarDate, ChecklistItem, ChecklistItemId, ExternalRef,
    ExternalRefId, ExternalSyncMode, Heading, HeadingId, IanaTz, LifecycleState, LocalWallTime,
    OccurrenceMeta, OpId, OrderContext, OrderEntry, OrderKey, PlanningBucket, ProcessingState,
    Project, ProjectId, Reminder, ReminderId, ReminderState, RepeatCadence, RepeatMode,
    RepeatTargetKind, RepeatTemplate, RepeatTemplateId, ShareGrant, ShareRole, ShareScope, Tag,
    TagId, Task, TaskId, TaskParent, Timestamp, UserId, UserTaskPlan, Weekday,
};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::db::models::TagReverseReferences;
use crate::db::{
    CalendarFeed, CalendarFeedDirection, DbError, EmailInbox, FieldClock, NewSyncOp, OidcIdentity,
    PersonalAccessToken, Repository, ShareInvite, SqliteRepository, SyncOpStatus, TaggedItemType,
    User, UserRepo, UserRole, UserSession, Webhook, WebhookDelivery, WebhookDeliveryStatus,
    WorkspaceRepo, connect_repository,
};

#[path = "tag_sync_tests.rs"]
mod tag_sync_tests;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("opending-{prefix}-{}", Uuid::now_v7()));
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ts(ms: i64) -> Timestamp {
    Timestamp::from_millis(ms)
}

fn make_user(tag: &str, role: UserRole) -> User {
    let suffix = Uuid::now_v7().simple().to_string();
    User {
        id: UserId::new(),
        email: format!("{tag}-{suffix}@Example.COM"),
        username: format!("{tag}_{suffix}"),
        display_name: format!("User {tag}"),
        password_hash: Some("$argon2id$v=19$m=19456,t=2,p=1$salt$hash".to_string()),
        role,
        disabled_at: None,
        created_at: ts(1_700_000_000_000),
        updated_at: ts(1_700_000_000_000),
    }
}

fn make_task(owner: UserId, title: &str, notes: &str) -> Task {
    Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: notes.to_string(),
        processing: ProcessingState::Inbox,
        parent: None,
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: owner,
        updated_by: owner,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: ts(1_700_000_001_000),
        updated_at: ts(1_700_000_001_000),
    }
}

async fn run_repository_contract_suite(repo: &dyn Repository) {
    repo.health_check().await.expect("health_check should pass");
    contract_user_auth_lifecycle(repo).await;
    contract_workspace_crud_and_dates(repo).await;
    contract_tag_reverse_references(repo).await;
    contract_delete_cleanup_and_repeat_template_detachment(repo).await;
    contract_sharing_and_personal_today_isolation(repo).await;
    contract_fts_search_and_visibility(repo).await;
    contract_sync_ops_idempotency_rollback_clocks_watermarks(repo).await;
    contract_integrations_crud(repo).await;
    contract_heading_trash_and_links(repo).await;
}

async fn contract_user_auth_lifecycle(repo: &dyn Repository) {
    let mut alice = make_user("alice", UserRole::Admin);
    repo.create_user(&alice).await.expect("create alice");

    // Case-insensitive email lookup and normalized lowercase storage
    let fetched = repo
        .get_user_by_email(&alice.email.to_uppercase())
        .await
        .expect("get by email")
        .expect("alice must exist");
    assert_eq!(fetched.id, alice.id);
    assert_eq!(fetched.email, alice.email.to_ascii_lowercase());

    // Duplicate email -> Conflict
    let mut dup_email = make_user("dup1", UserRole::Member);
    dup_email.email = alice.email.clone();
    assert!(matches!(
        repo.create_user(&dup_email).await,
        Err(DbError::Conflict(_))
    ));

    // Duplicate username -> Conflict
    let mut dup_username = make_user("dup2", UserRole::Member);
    dup_username.username = alice.username.clone();
    assert!(matches!(
        repo.create_user(&dup_username).await,
        Err(DbError::Conflict(_))
    ));

    // Update user
    alice.display_name = "Alice Updated".to_string();
    alice.updated_at = ts(1_700_000_002_000);
    repo.update_user(&alice).await.expect("update alice");
    let by_username = repo
        .get_user_by_username(&alice.username)
        .await
        .expect("get by username")
        .expect("alice must exist");
    assert_eq!(by_username.display_name, "Alice Updated");

    // Sessions
    let s1 = UserSession {
        id: Uuid::now_v7(),
        user_id: alice.id,
        token_hash: format!("sess-hash-1-{}", Uuid::now_v7()),
        user_agent: Some("OpenDingDesktop/0.1".to_string()),
        ip_address: Some("127.0.0.1".to_string()),
        expires_at: ts(1_800_000_000_000),
        revoked_at: None,
        last_used_at: ts(1_700_000_001_000),
        created_at: ts(1_700_000_001_000),
    };
    let s2 = UserSession {
        id: Uuid::now_v7(),
        token_hash: format!("sess-hash-2-{}", Uuid::now_v7()),
        ..s1.clone()
    };
    repo.create_session(&s1).await.expect("create s1");
    repo.create_session(&s2).await.expect("create s2");

    assert!(
        repo.touch_session(s1.id, ts(1_700_000_050_000))
            .await
            .expect("touch s1")
    );
    let loaded_s1 = repo
        .get_session_by_token_hash(&s1.token_hash)
        .await
        .expect("lookup s1")
        .expect("s1 exists");
    assert_eq!(loaded_s1.last_used_at, ts(1_700_000_050_000));

    assert!(
        repo.revoke_session(s1.id, ts(1_700_000_060_000))
            .await
            .expect("revoke s1")
    );
    assert!(
        !repo
            .touch_session(s1.id, ts(1_700_000_070_000))
            .await
            .expect("touch revoked s1 should return false")
    );
    let revoked_remaining = repo
        .revoke_all_user_sessions(alice.id, ts(1_700_000_080_000))
        .await
        .expect("revoke all");
    assert_eq!(revoked_remaining, 1);

    // OIDC identity
    let oidc = OidcIdentity {
        id: Uuid::now_v7(),
        user_id: alice.id,
        provider: "keycloak".to_string(),
        subject: format!("sub-{}", Uuid::now_v7()),
        email: Some(alice.email.to_ascii_lowercase()),
        created_at: ts(1_700_000_010_000),
        updated_at: ts(1_700_000_010_000),
    };
    repo.create_oidc_identity(&oidc).await.expect("create oidc");
    let loaded_oidc = repo
        .get_oidc_identity(&oidc.provider, &oidc.subject)
        .await
        .expect("lookup oidc")
        .expect("oidc exists");
    assert_eq!(loaded_oidc.user_id, alice.id);
    assert!(matches!(
        repo.create_oidc_identity(&OidcIdentity {
            id: Uuid::now_v7(),
            ..oidc.clone()
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    assert_eq!(
        repo.list_oidc_identities(alice.id)
            .await
            .expect("list oidc")
            .len(),
        1
    );
    assert!(
        repo.delete_oidc_identity(oidc.id)
            .await
            .expect("delete oidc")
    );

    // PATs
    let pat = PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id: alice.id,
        name: "CLI automation".to_string(),
        token_prefix: "od_pat_test".to_string(),
        token_hash: format!("pat-hash-{}", Uuid::now_v7()),
        scopes: vec!["tasks:read".to_string(), "tasks:write".to_string()],
        expires_at: Some(ts(1_900_000_000_000)),
        revoked_at: None,
        last_used_at: None,
        created_at: ts(1_700_000_020_000),
    };
    repo.create_pat(&pat).await.expect("create pat");
    assert!(
        repo.touch_pat(pat.id, ts(1_700_000_030_000))
            .await
            .expect("touch pat")
    );
    let loaded_pat = repo
        .get_pat_by_token_hash(&pat.token_hash)
        .await
        .expect("get pat")
        .expect("pat exists");
    assert_eq!(loaded_pat.scopes, vec!["tasks:read", "tasks:write"]);
    assert_eq!(loaded_pat.last_used_at, Some(ts(1_700_000_030_000)));
    assert!(
        repo.revoke_pat(pat.id, ts(1_700_000_040_000))
            .await
            .expect("revoke pat")
    );
    assert!(
        !repo
            .touch_pat(pat.id, ts(1_700_000_050_000))
            .await
            .expect("touch revoked pat")
    );

    // Cleanup user cascades cleanly
    assert!(repo.delete_user(alice.id).await.expect("delete alice"));
    assert!(
        repo.get_user_by_id(alice.id)
            .await
            .expect("get deleted")
            .is_none()
    );
}

async fn contract_tag_reverse_references(repo: &dyn Repository) {
    let owner = make_user("tag_refs", UserRole::Member);
    let other_owner = make_user("tag_refs_other", UserRole::Member);
    repo.create_user(&owner).await.unwrap();
    repo.create_user(&other_owner).await.unwrap();

    let (target, unrelated, unused, unknown) =
        (TagId::new(), TagId::new(), TagId::new(), TagId::new());
    let mut children = [TagId::new(), TagId::new()];
    children.sort_unstable();
    for (id, parent_id) in [
        (target, None),
        (unrelated, None),
        (children[1], Some(target)),
        (children[0], Some(target)),
        (unused, Some(children[0])), // A grandchild is not a direct reference.
    ] {
        repo.upsert_tag(
            owner.id,
            &Tag {
                id,
                name: "Same name".to_string(),
                parent_id,
                shortcut_slot: None,
                created_at: ts(100),
                updated_at: ts(100),
            },
        )
        .await
        .unwrap();
    }

    let area = Area {
        id: AreaId::new(),
        name: "Tagged Area".to_string(),
        tag_ids: vec![target],
        created_by: other_owner.id,
        updated_by: other_owner.id,
        created_at: ts(200),
        updated_at: ts(200),
    };
    repo.upsert_area(other_owner.id, &area).await.unwrap();
    let project = Project {
        id: ProjectId::new(),
        title: "Trashed tagged Project".to_string(),
        notes: String::new(),
        area_id: Some(area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: Some(ts(301)),
        tag_ids: vec![target],
        created_by: other_owner.id,
        updated_by: other_owner.id,
        created_at: ts(300),
        updated_at: ts(301),
    };
    repo.upsert_project(other_owner.id, &project).await.unwrap();

    let mut active = make_task(owner.id, "Active tagged Task", "");
    active.tag_ids = vec![target, unrelated];
    let mut trashed = make_task(other_owner.id, "Trashed tagged Task", "");
    trashed.tag_ids = vec![target];
    trashed.trashed_at = Some(ts(401));
    repo.upsert_task(other_owner.id, &trashed).await.unwrap();
    repo.upsert_task(owner.id, &active).await.unwrap();
    let mut inherited_only = make_task(other_owner.id, "No matching Direct Tag", "");
    inherited_only.parent = Some(TaskParent::Area(area.id));
    inherited_only.tag_ids = vec![unrelated];
    repo.upsert_task(other_owner.id, &inherited_only)
        .await
        .unwrap();

    // A polymorphic link must point to an existing item of the specified type.
    repo.set_item_tags(TaggedItemType::Task, area.id.as_uuid(), &[target])
        .await
        .unwrap();

    let order = OrderEntry {
        context: OrderContext::Tags,
        item_id: target.as_uuid(),
        position: OrderKey::new("a1").unwrap(),
        updated_at: ts(500),
    };
    repo.upsert_order_entry(other_owner.id, &order)
        .await
        .unwrap();
    repo.upsert_order_entry(
        owner.id,
        &OrderEntry {
            context: OrderContext::Inbox,
            ..order.clone()
        },
    )
    .await
    .unwrap();
    repo.upsert_order_entry(
        owner.id,
        &OrderEntry {
            item_id: unknown.as_uuid(),
            ..order.clone()
        },
    )
    .await
    .unwrap();

    let mut task_ids = vec![active.id, trashed.id];
    task_ids.sort_unstable();
    let mut expected = TagReverseReferences {
        child_tag_ids: children.to_vec(),
        area_ids: vec![area.id],
        project_ids: vec![project.id],
        task_ids,
        order_entry: None,
    };
    assert_eq!(repo.list_tag_references(target).await.unwrap(), expected);

    repo.upsert_order_entry(owner.id, &order).await.unwrap();
    expected.order_entry = Some(order);
    assert_eq!(repo.list_tag_references(target).await.unwrap(), expected);
    for id in [unused, unknown] {
        assert_eq!(
            repo.list_tag_references(id).await.unwrap(),
            TagReverseReferences::default()
        );
    }
}

async fn contract_workspace_crud_and_dates(repo: &dyn Repository) {
    let user = make_user("ws", UserRole::Member);
    let other_user = make_user("ws2", UserRole::Member);
    repo.create_user(&user).await.expect("create user");
    repo.create_user(&other_user)
        .await
        .expect("create other user");

    // Tags (parent + child)
    let parent_tag = Tag {
        id: TagId::new(),
        name: "Work".to_string(),
        parent_id: None,
        shortcut_slot: Some(1),
        created_at: ts(100),
        updated_at: ts(100),
    };
    let child_tag = Tag {
        id: TagId::new(),
        name: "Urgent".to_string(),
        parent_id: Some(parent_tag.id),
        shortcut_slot: Some(2),
        created_at: ts(101),
        updated_at: ts(101),
    };
    repo.upsert_tag(user.id, &parent_tag)
        .await
        .expect("upsert parent tag");
    repo.upsert_tag(user.id, &child_tag)
        .await
        .expect("upsert child tag");
    assert_eq!(
        repo.get_tag(child_tag.id)
            .await
            .expect("get tag")
            .expect("tag exists"),
        child_tag
    );

    // Area
    let area = Area {
        id: AreaId::new(),
        name: "Engineering".to_string(),
        tag_ids: vec![parent_tag.id],
        created_by: user.id,
        updated_by: user.id,
        created_at: ts(200),
        updated_at: ts(200),
    };
    repo.upsert_area(user.id, &area).await.expect("upsert area");
    assert_eq!(
        repo.get_area(area.id)
            .await
            .expect("get area")
            .expect("area exists"),
        area
    );

    // Project with ISO calendar dates
    let start_date = CalendarDate::new(2026, 12, 1).unwrap();
    let deadline = CalendarDate::new(2026, 12, 31).unwrap();
    let project = Project {
        id: ProjectId::new(),
        title: "M2 Server Release".to_string(),
        notes: "Ship SQLite + Postgres storage".to_string(),
        area_id: Some(area.id),
        planning: PlanningBucket::Scheduled(start_date),
        deadline: Some(deadline),
        evening_intent: true,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: vec![parent_tag.id, child_tag.id],
        created_by: user.id,
        updated_by: user.id,
        created_at: ts(300),
        updated_at: ts(300),
    };
    repo.upsert_project(user.id, &project)
        .await
        .expect("upsert project");
    let loaded_project = repo
        .get_project(project.id)
        .await
        .expect("get project")
        .expect("project exists");
    assert_eq!(
        loaded_project.planning,
        PlanningBucket::Scheduled(start_date)
    );
    assert_eq!(loaded_project.deadline, Some(deadline));
    assert_eq!(loaded_project.tag_ids.len(), 2);

    // Heading
    let heading = Heading {
        id: HeadingId::new(),
        project_id: project.id,
        title: "Storage Layer".to_string(),
        archived_at: None,
        trashed_at: None,
        created_at: ts(350),
        updated_at: ts(350),
    };
    repo.upsert_heading(&heading).await.expect("upsert heading");
    assert_eq!(
        repo.list_headings_by_project(project.id)
            .await
            .expect("list headings"),
        vec![heading.clone()]
    );

    // RepeatTemplate
    let template = RepeatTemplate {
        id: RepeatTemplateId::new(),
        target_kind: RepeatTargetKind::Task,
        title: "Weekly backup check".to_string(),
        notes: "Verify VACUUM INTO integrity".to_string(),
        parent: Some(TaskParent::Project {
            project_id: project.id,
            heading_id: Some(heading.id),
        }),
        mode: RepeatMode::FixedSchedule,
        cadence: RepeatCadence::Weekly {
            interval: 1,
            weekdays: vec![Weekday::Mon, Weekday::Fri],
        },
        deadline_offset_days: Some(2),
        reminder_time: Some(LocalWallTime::new(9, 30).unwrap()),
        end_date: Some(CalendarDate::new(2027, 6, 30).unwrap()),
        paused: false,
        stopped_at: None,
        created_by: user.id,
        updated_at: ts(400),
    };
    repo.upsert_repeat_template(user.id, &template)
        .await
        .expect("upsert repeat template");
    assert_eq!(
        repo.get_repeat_template(template.id)
            .await
            .expect("get repeat template")
            .expect("template exists"),
        template
    );

    // Task + Trashed Task
    let mut task = make_task(
        user.id,
        "Implement WAL adapter",
        "Split reader/writer pools",
    );
    task.processing = ProcessingState::Processed;
    task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    task.deadline = Some(CalendarDate::new(2026, 12, 15).unwrap());
    task.effort_minutes = Some(90);
    task.repeat_occurrence = Some(OccurrenceMeta {
        template_id: template.id,
        occurrence_date: CalendarDate::new(2026, 12, 14).unwrap(),
    });
    task.source_url = Some("https://github.com/munim/OpenDing/issues/20".to_string());
    task.tag_ids = vec![child_tag.id];
    repo.upsert_task(user.id, &task).await.expect("upsert task");

    let mut trashed_task = make_task(user.id, "Old draft task", "discarded");
    trashed_task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    trashed_task.trashed_at = Some(ts(500));
    repo.upsert_task(user.id, &trashed_task)
        .await
        .expect("upsert trashed task");

    let loaded_task = repo
        .get_task(task.id)
        .await
        .expect("get task")
        .expect("task exists");
    assert_eq!(loaded_task, task);

    // Project/Heading filtering + trashed exclusion
    let active_in_heading = repo
        .list_tasks_by_project(project.id, Some(heading.id), false)
        .await
        .expect("list active in heading");
    assert_eq!(active_in_heading.len(), 1);
    assert_eq!(active_in_heading[0].id, task.id);

    let all_in_project = repo
        .list_tasks_by_project(project.id, None, true)
        .await
        .expect("list all in project");
    assert_eq!(all_in_project.len(), 2);

    // Explicit item_tags replacement
    repo.set_item_tags(TaggedItemType::Task, task.id.as_uuid(), &[parent_tag.id])
        .await
        .expect("set_item_tags");
    assert_eq!(
        repo.list_item_tags(TaggedItemType::Task, task.id.as_uuid())
            .await
            .expect("list_item_tags"),
        vec![parent_tag.id]
    );

    // ChecklistItem
    let step = ChecklistItem {
        id: ChecklistItemId::new(),
        task_id: task.id,
        text: "Run contract suite".to_string(),
        completed: true,
        created_at: ts(600),
        updated_at: ts(601),
    };
    repo.upsert_checklist_item(&step)
        .await
        .expect("upsert checklist");
    assert_eq!(
        repo.list_checklist_items(task.id)
            .await
            .expect("list checklist"),
        vec![step.clone()]
    );

    // Reminder state roundtrip
    let reminder = Reminder {
        id: ReminderId::new(),
        task_id: task.id,
        time: LocalWallTime::new(14, 15).unwrap(),
        timezone: IanaTz::new("America/New_York").unwrap(),
        state: ReminderState::Snoozed { until: ts(700_000) },
        updated_at: ts(650),
    };
    repo.upsert_reminder(&reminder)
        .await
        .expect("upsert reminder");
    assert_eq!(
        repo.get_reminder(reminder.id)
            .await
            .expect("get reminder")
            .expect("reminder exists"),
        reminder
    );

    // Order entries: Inbox is isolated per user, while Project order is shared
    let e_u1 = OrderEntry {
        context: OrderContext::Inbox,
        item_id: task.id.as_uuid(),
        position: OrderKey::new("a0").unwrap(),
        updated_at: ts(800),
    };
    let e_u2 = OrderEntry {
        context: OrderContext::Inbox,
        item_id: trashed_task.id.as_uuid(),
        position: OrderKey::new("a1").unwrap(),
        updated_at: ts(801),
    };
    repo.upsert_order_entry(user.id, &e_u1)
        .await
        .expect("upsert inbox order u1");
    repo.upsert_order_entry(other_user.id, &e_u2)
        .await
        .expect("upsert inbox order u2");
    assert_eq!(
        repo.list_order_entries(user.id, OrderContext::Inbox)
            .await
            .expect("list u1 inbox order"),
        vec![e_u1.clone()]
    );
    assert_eq!(
        repo.list_order_entries(other_user.id, OrderContext::Inbox)
            .await
            .expect("list u2 inbox order"),
        vec![e_u2]
    );
    assert!(
        repo.delete_order_entry(user.id, OrderContext::Inbox, e_u1.item_id)
            .await
            .expect("delete order entry")
    );
}

async fn contract_delete_cleanup_and_repeat_template_detachment(repo: &dyn Repository) {
    let owner = make_user("cleanup_owner", UserRole::Member);
    let member = make_user("cleanup_member", UserRole::Member);
    repo.create_user(&owner).await.unwrap();
    repo.create_user(&member).await.unwrap();

    let tag = Tag {
        id: TagId::new(),
        name: "CleanupTag".to_string(),
        parent_id: None,
        shortcut_slot: None,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_tag(owner.id, &tag).await.unwrap();

    let area = Area {
        id: AreaId::new(),
        name: "Cleanup Area".to_string(),
        tag_ids: vec![tag.id],
        created_by: owner.id,
        updated_by: owner.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_area(owner.id, &area).await.unwrap();

    let project = Project {
        id: ProjectId::new(),
        title: "Cleanup Project".to_string(),
        notes: String::new(),
        area_id: Some(area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: vec![tag.id],
        created_by: owner.id,
        updated_by: owner.id,
        created_at: ts(101),
        updated_at: ts(101),
    };
    repo.upsert_project(owner.id, &project).await.unwrap();

    let heading = Heading {
        id: HeadingId::new(),
        project_id: project.id,
        title: "Cleanup Section".to_string(),
        archived_at: None,
        trashed_at: None,
        created_at: ts(102),
        updated_at: ts(102),
    };
    repo.upsert_heading(&heading).await.unwrap();

    let template = RepeatTemplate {
        id: RepeatTemplateId::new(),
        target_kind: RepeatTargetKind::Task,
        title: "Recurring patrol".to_string(),
        notes: String::new(),
        parent: Some(TaskParent::Project {
            project_id: project.id,
            heading_id: Some(heading.id),
        }),
        mode: RepeatMode::FixedSchedule,
        cadence: RepeatCadence::Daily { interval: 1 },
        deadline_offset_days: None,
        reminder_time: None,
        end_date: None,
        paused: false,
        stopped_at: None,
        created_by: owner.id,
        updated_at: ts(103),
    };
    repo.upsert_repeat_template(owner.id, &template)
        .await
        .unwrap();

    let mut spawned_task = make_task(
        owner.id,
        "DetachedOccurrenceToken",
        "Materialized from repeat template",
    );
    spawned_task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    spawned_task.repeat_occurrence = Some(OccurrenceMeta {
        template_id: template.id,
        occurrence_date: CalendarDate::new(2026, 12, 10).unwrap(),
    });
    spawned_task.tag_ids = vec![tag.id];
    repo.upsert_task(owner.id, &spawned_task).await.unwrap();

    // Deleting a repeat template must null both repeat_template_id and occurrence_date on tasks
    assert!(repo.delete_repeat_template(template.id).await.unwrap());
    let detached = repo
        .get_task(spawned_task.id)
        .await
        .expect("reading spawned task after template deletion must succeed")
        .expect("spawned task must still exist");
    assert_eq!(detached.repeat_occurrence, None);

    let fts_hits = repo
        .search_tasks_fts(owner.id, "DetachedOccurrenceToken", false, 10)
        .await
        .expect("FTS search on spawned task after template deletion must succeed");
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].task.repeat_occurrence, None);

    // Populate polymorphic shares, invites, and order_entries across area/project/heading/task
    for scope in [ShareScope::Area(area.id), ShareScope::Project(project.id)] {
        repo.upsert_share(&ShareGrant {
            scope,
            user_id: member.id,
            role: ShareRole::Editor,
            granted_by: owner.id,
            created_at: ts(110),
            updated_at: ts(110),
        })
        .await
        .unwrap();
        repo.create_share_invite(&ShareInvite {
            id: Uuid::now_v7(),
            scope,
            role: ShareRole::Viewer,
            token_hash: format!("cleanup-inv-{}", Uuid::now_v7()),
            created_by: owner.id,
            max_uses: Some(5),
            use_count: 0,
            expires_at: None,
            revoked_at: None,
            created_at: ts(111),
        })
        .await
        .unwrap();
    }

    let step = ChecklistItem {
        id: ChecklistItemId::new(),
        task_id: spawned_task.id,
        text: "Step 1".to_string(),
        completed: false,
        created_at: ts(112),
        updated_at: ts(112),
    };
    repo.upsert_checklist_item(&step).await.unwrap();

    for entry in [
        OrderEntry {
            context: OrderContext::Checklist(spawned_task.id),
            item_id: step.id.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
            updated_at: ts(120),
        },
        OrderEntry {
            context: OrderContext::Inbox,
            item_id: spawned_task.id.as_uuid(),
            position: OrderKey::new("a1").unwrap(),
            updated_at: ts(120),
        },
        OrderEntry {
            context: OrderContext::Heading(heading.id),
            item_id: spawned_task.id.as_uuid(),
            position: OrderKey::new("a2").unwrap(),
            updated_at: ts(120),
        },
        OrderEntry {
            context: OrderContext::Project(project.id),
            item_id: heading.id.as_uuid(),
            position: OrderKey::new("a3").unwrap(),
            updated_at: ts(120),
        },
        OrderEntry {
            context: OrderContext::Area(area.id),
            item_id: project.id.as_uuid(),
            position: OrderKey::new("a4").unwrap(),
            updated_at: ts(120),
        },
    ] {
        repo.upsert_order_entry(owner.id, &entry).await.unwrap();
    }

    // Delete task -> removes item_tags, checklist order entries, and task order entries
    assert!(repo.delete_task(spawned_task.id).await.unwrap());
    assert!(
        repo.list_item_tags(TaggedItemType::Task, spawned_task.id.as_uuid())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner.id, OrderContext::Checklist(spawned_task.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner.id, OrderContext::Inbox)
            .await
            .unwrap()
            .is_empty()
    );

    // Delete project -> removes project item_tags, resource_shares, share_invites, project & heading order_entries
    assert!(repo.delete_project(project.id).await.unwrap());
    assert!(
        repo.list_item_tags(TaggedItemType::Project, project.id.as_uuid())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_resource_shares(ShareScope::Project(project.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_share_invites(ShareScope::Project(project.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner.id, OrderContext::Project(project.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner.id, OrderContext::Heading(heading.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner.id, OrderContext::Area(area.id))
            .await
            .unwrap()
            .is_empty()
    );

    // Delete area -> removes area item_tags, resource_shares, share_invites, and area order_entries
    assert!(repo.delete_area(area.id).await.unwrap());
    assert!(
        repo.list_item_tags(TaggedItemType::Area, area.id.as_uuid())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_resource_shares(ShareScope::Area(area.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.list_share_invites(ShareScope::Area(area.id))
            .await
            .unwrap()
            .is_empty()
    );
}

async fn contract_sharing_and_personal_today_isolation(repo: &dyn Repository) {
    let alice = make_user("share_alice", UserRole::Member);
    let bob = make_user("share_bob", UserRole::Member);
    let carol = make_user("share_carol", UserRole::Member);
    repo.create_user(&alice).await.unwrap();
    repo.create_user(&bob).await.unwrap();
    repo.create_user(&carol).await.unwrap();

    let area = Area {
        id: AreaId::new(),
        name: "Shared Area".to_string(),
        tag_ids: Vec::new(),
        created_by: alice.id,
        updated_by: alice.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_area(alice.id, &area).await.unwrap();

    let project = Project {
        id: ProjectId::new(),
        title: "Shared Project".to_string(),
        notes: String::new(),
        area_id: Some(area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: alice.id,
        updated_by: alice.id,
        created_at: ts(101),
        updated_at: ts(101),
    };
    repo.upsert_project(alice.id, &project).await.unwrap();

    let mut project_task = make_task(alice.id, "Shared milestone", "Collaborate on this");
    project_task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: None,
    });
    repo.upsert_task(alice.id, &project_task).await.unwrap();

    let mut area_task = make_task(alice.id, "Direct area task", "Lives in shared area");
    area_task.parent = Some(TaskParent::Area(area.id));
    repo.upsert_task(alice.id, &area_task).await.unwrap();

    let bob_personal_task = make_task(bob.id, "Bob private task", "Untouched by revoke");
    repo.upsert_task(bob.id, &bob_personal_task).await.unwrap();

    // Share invite with max_uses = 1
    let invite_token_hash = format!("inv-hash-{}", Uuid::now_v7());
    let invite = ShareInvite {
        id: Uuid::now_v7(),
        scope: ShareScope::Project(project.id),
        role: ShareRole::Editor,
        token_hash: invite_token_hash.clone(),
        created_by: alice.id,
        max_uses: Some(1),
        use_count: 0,
        expires_at: Some(ts(2_000_000)),
        revoked_at: None,
        created_at: ts(1_000_000),
    };
    repo.create_share_invite(&invite).await.unwrap();

    // Bob accepts invite
    let grant = repo
        .accept_share_invite(&invite_token_hash, bob.id, ts(1_500_000))
        .await
        .expect("bob accepts invite");
    assert_eq!(grant.role, ShareRole::Editor);
    assert_eq!(grant.user_id, bob.id);

    let updated_invite = repo
        .get_share_invite_by_token_hash(&invite_token_hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_invite.use_count, 1);

    // Carol cannot accept exhausted invite
    assert!(matches!(
        repo.accept_share_invite(&invite_token_hash, carol.id, ts(1_500_100))
            .await,
        Err(DbError::Conflict(_))
    ));

    // Revoked invite rejected
    let revoked_hash = format!("inv-revoked-{}", Uuid::now_v7());
    let revoked_invite = ShareInvite {
        id: Uuid::now_v7(),
        token_hash: revoked_hash.clone(),
        max_uses: None,
        ..invite.clone()
    };
    repo.create_share_invite(&revoked_invite).await.unwrap();
    assert!(
        repo.revoke_share_invite(revoked_invite.id, ts(1_500_200))
            .await
            .unwrap()
    );
    assert!(matches!(
        repo.accept_share_invite(&revoked_hash, carol.id, ts(1_500_300))
            .await,
        Err(DbError::Conflict(_))
    ));

    // Expired invite rejected, unknown token -> NotFound
    let expired_hash = format!("inv-expired-{}", Uuid::now_v7());
    let expired_invite = ShareInvite {
        id: Uuid::now_v7(),
        token_hash: expired_hash.clone(),
        max_uses: None,
        expires_at: Some(ts(1_400_000)),
        ..invite.clone()
    };
    repo.create_share_invite(&expired_invite).await.unwrap();
    assert!(matches!(
        repo.accept_share_invite(&expired_hash, carol.id, ts(1_500_000))
            .await,
        Err(DbError::Conflict(_))
    ));
    assert!(matches!(
        repo.accept_share_invite("nonexistent-token-hash", carol.id, ts(1_500_000))
            .await,
        Err(DbError::NotFound(_))
    ));

    // Independent Personal Today Overlay plans keyed by (user_id, task_id)
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let tomorrow = CalendarDate::new(2026, 11, 28).unwrap();

    let alice_plan = UserTaskPlan {
        user_id: alice.id,
        task_id: project_task.id,
        planning: PlanningBucket::Scheduled(today),
        evening_intent: true,
        today_order: Some(OrderKey::new("a0").unwrap()),
        updated_at: ts(2_000),
    };
    let bob_project_plan = UserTaskPlan {
        user_id: bob.id,
        task_id: project_task.id,
        planning: PlanningBucket::Scheduled(tomorrow),
        evening_intent: false,
        today_order: Some(OrderKey::new("b0").unwrap()),
        updated_at: ts(2_001),
    };
    let bob_area_plan = UserTaskPlan {
        user_id: bob.id,
        task_id: area_task.id,
        planning: PlanningBucket::Scheduled(today),
        evening_intent: false,
        today_order: None,
        updated_at: ts(2_002),
    };
    let bob_private_plan = UserTaskPlan {
        user_id: bob.id,
        task_id: bob_personal_task.id,
        planning: PlanningBucket::Scheduled(today),
        evening_intent: true,
        today_order: None,
        updated_at: ts(2_003),
    };

    repo.upsert_user_task_plan(&alice_plan).await.unwrap();
    repo.upsert_user_task_plan(&bob_project_plan).await.unwrap();
    repo.upsert_user_task_plan(&bob_area_plan).await.unwrap();
    repo.upsert_user_task_plan(&bob_private_plan).await.unwrap();

    // Verify independent storage per (user_id, task_id)
    assert_eq!(
        repo.get_user_task_plan(alice.id, project_task.id)
            .await
            .unwrap()
            .unwrap(),
        alice_plan
    );
    assert_eq!(
        repo.get_user_task_plan(bob.id, project_task.id)
            .await
            .unwrap()
            .unwrap(),
        bob_project_plan
    );

    // Date-filtered Today query uses (user_id, start_date)
    let bob_due_today = repo
        .list_user_task_plans(bob.id, Some(today))
        .await
        .unwrap();
    assert_eq!(bob_due_today.len(), 2); // area_task + bob_personal_task (not tomorrow's project_task)

    // Revoke Bob's project share & purge his plans for the project
    assert!(
        repo.delete_share(ShareScope::Project(project.id), bob.id)
            .await
            .unwrap()
    );
    let purged_project = repo
        .purge_user_task_plans_for_resource(bob.id, ShareScope::Project(project.id))
        .await
        .unwrap();
    assert_eq!(purged_project, 1);
    assert!(
        repo.get_user_task_plan(bob.id, project_task.id)
            .await
            .unwrap()
            .is_none()
    );
    // Alice's plan for the same task is untouched!
    assert!(
        repo.get_user_task_plan(alice.id, project_task.id)
            .await
            .unwrap()
            .is_some()
    );

    // Re-add Bob plan on project_task, then purge at Area scope -> clears BOTH direct area task & nested project task
    repo.upsert_user_task_plan(&bob_project_plan).await.unwrap();
    let purged_area = repo
        .purge_user_task_plans_for_resource(bob.id, ShareScope::Area(area.id))
        .await
        .unwrap();
    assert_eq!(purged_area, 2);
    // Bob's private task plan remains untouched!
    assert!(
        repo.get_user_task_plan(bob.id, bob_personal_task.id)
            .await
            .unwrap()
            .is_some()
    );
}

async fn contract_fts_search_and_visibility(repo: &dyn Repository) {
    let alice = make_user("fts_alice", UserRole::Member);
    let bob = make_user("fts_bob", UserRole::Member);
    repo.create_user(&alice).await.unwrap();
    repo.create_user(&bob).await.unwrap();

    let shared_project = Project {
        id: ProjectId::new(),
        title: "Nebula Launch".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: alice.id,
        updated_by: alice.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_project(alice.id, &shared_project)
        .await
        .unwrap();
    repo.upsert_share(&ShareGrant {
        scope: ShareScope::Project(shared_project.id),
        user_id: bob.id,
        role: ShareRole::Viewer,
        granted_by: alice.id,
        created_at: ts(100),
        updated_at: ts(100),
    })
    .await
    .unwrap();

    let private_task = make_task(
        alice.id,
        "Quantum propulsion secret",
        "Private telemetry calibration notes",
    );
    let mut shared_task = make_task(
        alice.id,
        "Quantum booster checklist",
        "Verify orbital telemetry valve before launch",
    );
    shared_task.parent = Some(TaskParent::Project {
        project_id: shared_project.id,
        heading_id: None,
    });
    let mut trashed_task = make_task(alice.id, "Quantum deprecated draft", "old telemetry");
    trashed_task.trashed_at = Some(ts(200));

    repo.upsert_task(alice.id, &private_task).await.unwrap();
    repo.upsert_task(alice.id, &shared_task).await.unwrap();
    repo.upsert_task(alice.id, &trashed_task).await.unwrap();

    // Alice sees both active matching tasks (excludes trashed)
    let alice_hits = repo
        .search_tasks_fts(alice.id, "quantum telemetry", false, 10)
        .await
        .expect("alice fts");
    assert_eq!(alice_hits.len(), 2);

    // Include trashed returns all 3
    let alice_all = repo
        .search_tasks_fts(alice.id, "quantum telemetry", true, 10)
        .await
        .expect("alice fts with trashed");
    assert_eq!(alice_all.len(), 3);

    // Bob sees ONLY the shared project's task (never Alice's private task!)
    let bob_hits = repo
        .search_tasks_fts(bob.id, "quantum telemetry", false, 10)
        .await
        .expect("bob fts");
    assert_eq!(bob_hits.len(), 1);
    assert_eq!(bob_hits[0].task.id, shared_task.id);

    // Punctuation-heavy query must not fail FTS parser
    let _ = repo
        .search_tasks_fts(alice.id, "quantum: (propulsion) \"secret\"!", false, 10)
        .await
        .expect("punctuation query should succeed safely");

    // Adversarial FTS5 operator/quote/punctuation/injection queries must never error or leak
    for adversarial in [
        r#"foo" OR *"#,
        r#"quantum" OR *"#,
        r#"""#,
        r#"""""#,
        "*",
        "()[]{}:^~+-*",
        "title:quantum",
        "quantum NOT booster",
        "NEAR(quantum secret)",
        "quantum'; DROP TABLE tasks; --",
        "   ",
        "",
    ] {
        let hits = repo
            .search_tasks_fts(bob.id, adversarial, false, 10)
            .await
            .unwrap_or_else(|err| panic!("FTS query {adversarial:?} must not fail parser: {err}"));
        // Bob must never see Alice's private task through any query/injection
        assert!(
            hits.iter().all(|h| h.task.id != private_task.id),
            "FTS query {adversarial:?} leaked private task to bob"
        );
    }

    // Wildcard / operator injection must NOT act as match-all
    assert!(
        repo.search_tasks_fts(alice.id, "*", false, 10)
            .await
            .expect("wildcard query should succeed safely")
            .is_empty(),
        "bare '*' must not match all rows"
    );
    assert!(
        repo.search_tasks_fts(alice.id, r#"foo" OR *"#, false, 10)
            .await
            .expect("quote+OR+wildcard query should succeed safely")
            .is_empty(),
        "foo\" OR * must not match unrelated rows"
    );
    assert!(
        repo.search_tasks_fts(alice.id, r#"quantum" OR *"#, false, 10)
            .await
            .expect("term+quote+OR+wildcard query should succeed safely")
            .is_empty(),
        "quantum\" OR * must treat OR as literal term, not boolean operator"
    );

    // limit = 0 returns empty result without error
    assert!(
        repo.search_tasks_fts(alice.id, "quantum", false, 0)
            .await
            .expect("limit 0 should succeed")
            .is_empty()
    );

    // Area-shared visibility: Bob sees both direct area task and nested project task, and loses access on revoke
    let shared_area = Area {
        id: AreaId::new(),
        name: "Orbital Operations".to_string(),
        tag_ids: Vec::new(),
        created_by: alice.id,
        updated_by: alice.id,
        created_at: ts(150),
        updated_at: ts(150),
    };
    repo.upsert_area(alice.id, &shared_area).await.unwrap();
    let area_project = Project {
        id: ProjectId::new(),
        title: "Area Child Project".to_string(),
        notes: String::new(),
        area_id: Some(shared_area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: alice.id,
        updated_by: alice.id,
        created_at: ts(151),
        updated_at: ts(151),
    };
    repo.upsert_project(alice.id, &area_project).await.unwrap();

    let mut direct_area_task = make_task(alice.id, "Helios direct area note", "heliosbeacon");
    direct_area_task.parent = Some(TaskParent::Area(shared_area.id));
    let mut nested_project_task = make_task(alice.id, "Helios nested project note", "heliosbeacon");
    nested_project_task.parent = Some(TaskParent::Project {
        project_id: area_project.id,
        heading_id: None,
    });
    repo.upsert_task(alice.id, &direct_area_task).await.unwrap();
    repo.upsert_task(alice.id, &nested_project_task)
        .await
        .unwrap();

    // Before area share, Bob sees neither
    assert!(
        repo.search_tasks_fts(bob.id, "heliosbeacon", false, 10)
            .await
            .unwrap()
            .is_empty()
    );
    repo.upsert_share(&ShareGrant {
        scope: ShareScope::Area(shared_area.id),
        user_id: bob.id,
        role: ShareRole::Viewer,
        granted_by: alice.id,
        created_at: ts(152),
        updated_at: ts(152),
    })
    .await
    .unwrap();
    let bob_area_hits = repo
        .search_tasks_fts(bob.id, "heliosbeacon", false, 10)
        .await
        .unwrap();
    assert_eq!(bob_area_hits.len(), 2);

    // Revoking area share immediately removes visibility
    assert!(
        repo.delete_share(ShareScope::Area(shared_area.id), bob.id)
            .await
            .unwrap()
    );
    assert!(
        repo.search_tasks_fts(bob.id, "heliosbeacon", false, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Updating title/notes synchronously updates FTS index
    shared_task.title = "Solar panel alignment".to_string();
    shared_task.notes = "Check array voltage".to_string();
    shared_task.updated_at = ts(300);
    repo.upsert_task(alice.id, &shared_task).await.unwrap();

    let bob_old = repo
        .search_tasks_fts(bob.id, "quantum", false, 10)
        .await
        .unwrap();
    assert!(bob_old.is_empty());

    let bob_new = repo
        .search_tasks_fts(bob.id, "solar voltage", false, 10)
        .await
        .unwrap();
    assert_eq!(bob_new.len(), 1);
    assert_eq!(bob_new[0].task.id, shared_task.id);

    // Deleting task removes it from FTS index
    assert!(repo.delete_task(shared_task.id).await.unwrap());
    let bob_after_delete = repo
        .search_tasks_fts(bob.id, "solar", false, 10)
        .await
        .unwrap();
    assert!(bob_after_delete.is_empty());
}

async fn contract_sync_ops_idempotency_rollback_clocks_watermarks(repo: &dyn Repository) {
    let actor_a = ActorId::from_uuid(Uuid::from_u128(1));
    let actor_b = ActorId::from_uuid(Uuid::from_u128(2));
    let scope_a = format!("user:{}", Uuid::now_v7());
    let scope_b = format!("project:{}", Uuid::now_v7());

    let baseline_seq = repo.latest_server_seq().await.expect("baseline seq");

    let op1 = NewSyncOp {
        op_id: OpId::new(),
        scope_key: scope_a.clone(),
        entity_type: "task".to_string(),
        entity_id: TaskId::new().to_string(),
        actor_id: actor_a,
        actor_type: ActorType::Human,
        client_timestamp: ts(10_000),
        payload_json: r#"{"op":"create"}"#.to_string(),
        received_at: ts(10_001),
    };
    let op2 = NewSyncOp {
        op_id: OpId::new(),
        scope_key: scope_b.clone(),
        entity_type: "task".to_string(),
        entity_id: TaskId::new().to_string(),
        actor_id: actor_b,
        actor_type: ActorType::Agent,
        client_timestamp: ts(10_002),
        payload_json: r#"{"op":"update"}"#.to_string(),
        received_at: ts(10_003),
    };

    let res1 = repo
        .append_sync_ops(&[op1.clone(), op2.clone()])
        .await
        .expect("append batch 1");
    assert_eq!(res1.len(), 2);
    assert_eq!(res1[0].status, SyncOpStatus::Applied);
    assert_eq!(res1[1].status, SyncOpStatus::Applied);
    assert!(res1[0].server_seq > baseline_seq);
    assert!(res1[1].server_seq > res1[0].server_seq);

    // Batch containing: duplicate from earlier batch + brand-new op + in-batch duplicate
    let op3 = NewSyncOp {
        op_id: OpId::new(),
        scope_key: scope_a.clone(),
        entity_type: "task".to_string(),
        entity_id: op1.entity_id.clone(),
        actor_id: actor_a,
        actor_type: ActorType::Human,
        client_timestamp: ts(10_004),
        payload_json: r#"{"op":"complete"}"#.to_string(),
        received_at: ts(10_005),
    };
    let res2 = repo
        .append_sync_ops(&[op1.clone(), op3.clone(), op3.clone()])
        .await
        .expect("idempotent batch with duplicates must succeed");
    assert_eq!(res2.len(), 3);
    assert_eq!(res2[0].status, SyncOpStatus::Duplicate);
    assert_eq!(res2[0].server_seq, res1[0].server_seq);
    assert_eq!(res2[1].status, SyncOpStatus::Applied);
    assert!(res2[1].server_seq > res1[1].server_seq);
    assert_eq!(res2[2].status, SyncOpStatus::Duplicate);
    assert_eq!(res2[2].server_seq, res2[1].server_seq);

    let seq_before_rollback = repo.latest_server_seq().await.unwrap();
    assert_eq!(seq_before_rollback, res2[1].server_seq);

    // Atomic transaction rollback: op_valid followed by invalid op (empty scope_key) rolls back op_valid
    let op_rolled_back = NewSyncOp {
        op_id: OpId::new(),
        scope_key: scope_a.clone(),
        entity_type: "task".to_string(),
        entity_id: TaskId::new().to_string(),
        actor_id: actor_a,
        actor_type: ActorType::Human,
        client_timestamp: ts(10_010),
        payload_json: r#"{"op":"should_rollback"}"#.to_string(),
        received_at: ts(10_011),
    };
    let op_invalid = NewSyncOp {
        op_id: OpId::new(),
        scope_key: "   ".to_string(),
        entity_type: "task".to_string(),
        entity_id: TaskId::new().to_string(),
        actor_id: actor_a,
        actor_type: ActorType::Human,
        client_timestamp: ts(10_012),
        payload_json: r#"{}"#.to_string(),
        received_at: ts(10_013),
    };
    assert!(matches!(
        repo.append_sync_ops(&[op_rolled_back.clone(), op_invalid])
            .await,
        Err(DbError::InvalidInput(_))
    ));

    // Pull confirms op_rolled_back was NOT persisted and scope filtering + pagination work
    let pulled_a = repo
        .pull_sync_ops(baseline_seq, std::slice::from_ref(&scope_a), 10)
        .await
        .expect("pull scope_a");
    assert_eq!(pulled_a.len(), 2);
    assert_eq!(pulled_a[0].op_id, op1.op_id);
    assert_eq!(pulled_a[1].op_id, op3.op_id);

    let pulled_page = repo
        .pull_sync_ops(baseline_seq, &[scope_a.clone(), scope_b.clone()], 2)
        .await
        .expect("pull paginated");
    assert_eq!(pulled_page.len(), 2);
    assert_eq!(pulled_page[0].op_id, op1.op_id);
    assert_eq!(pulled_page[1].op_id, op2.op_id);

    // Field clocks LWW determinism: (hlc_timestamp, actor_id, op_id)
    let entity_id = TaskId::new().to_string();
    let op_low = OpId::from_uuid(Uuid::from_u128(10));
    let op_high = OpId::from_uuid(Uuid::from_u128(20));

    let clock_v1 = FieldClock {
        entity_type: "task".to_string(),
        entity_id: entity_id.clone(),
        field_name: "title".to_string(),
        hlc_timestamp: ts(500),
        actor_id: actor_a,
        op_id: op_low,
    };
    repo.upsert_field_clocks(std::slice::from_ref(&clock_v1))
        .await
        .unwrap();

    // Older timestamp must NOT overwrite
    let clock_stale = FieldClock {
        hlc_timestamp: ts(400),
        actor_id: actor_b,
        op_id: op_high,
        ..clock_v1.clone()
    };
    repo.upsert_field_clocks(&[clock_stale]).await.unwrap();
    let clocks = repo.get_field_clocks("task", &entity_id).await.unwrap();
    assert_eq!(clocks, vec![clock_v1.clone()]);

    // Equal timestamp with larger actor_id MUST win
    let clock_tie_win = FieldClock {
        hlc_timestamp: ts(500),
        actor_id: actor_b,
        op_id: op_low,
        ..clock_v1.clone()
    };
    repo.upsert_field_clocks(std::slice::from_ref(&clock_tie_win))
        .await
        .unwrap();
    let clocks = repo.get_field_clocks("task", &entity_id).await.unwrap();
    assert_eq!(clocks, vec![clock_tie_win.clone()]);

    // Equal timestamp with smaller actor_id MUST NOT overwrite
    let clock_smaller_actor = FieldClock {
        hlc_timestamp: ts(500),
        actor_id: actor_a,
        op_id: op_high,
        ..clock_v1.clone()
    };
    repo.upsert_field_clocks(&[clock_smaller_actor])
        .await
        .unwrap();
    let clocks = repo.get_field_clocks("task", &entity_id).await.unwrap();
    assert_eq!(clocks, vec![clock_tie_win.clone()]);

    // Equal timestamp and equal actor_id: larger op_id MUST win
    let clock_op_win = FieldClock {
        hlc_timestamp: ts(500),
        actor_id: actor_b,
        op_id: op_high,
        ..clock_v1.clone()
    };
    repo.upsert_field_clocks(std::slice::from_ref(&clock_op_win))
        .await
        .unwrap();
    let clocks = repo.get_field_clocks("task", &entity_id).await.unwrap();
    assert_eq!(clocks, vec![clock_op_win.clone()]);

    // Equal timestamp and equal actor_id: smaller op_id MUST NOT overwrite
    repo.upsert_field_clocks(&[clock_tie_win]).await.unwrap();
    let clocks = repo.get_field_clocks("task", &entity_id).await.unwrap();
    assert_eq!(clocks, vec![clock_op_win]);

    // Empty batches and zero-limit / empty-scope pulls are safe no-ops
    assert!(repo.append_sync_ops(&[]).await.unwrap().is_empty());
    assert!(repo.pull_sync_ops(0, &[], 10).await.unwrap().is_empty());
    assert!(
        repo.pull_sync_ops(0, std::slice::from_ref(&scope_a), 0)
            .await
            .unwrap()
            .is_empty()
    );

    // Compaction watermark is monotonic (never regresses)
    repo.set_compaction_watermark(&scope_a, 50, ts(20_000))
        .await
        .unwrap();
    repo.set_compaction_watermark(&scope_a, 25, ts(20_001))
        .await
        .unwrap();
    let wm = repo
        .get_compaction_watermark(&scope_a)
        .await
        .unwrap()
        .expect("watermark exists");
    assert_eq!(wm.compacted_before_seq, 50);
}

async fn contract_integrations_crud(repo: &dyn Repository) {
    let user = make_user("integ", UserRole::Member);
    repo.create_user(&user).await.unwrap();

    let project = Project {
        id: ProjectId::new(),
        title: "Inbox Target".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: user.id,
        updated_by: user.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_project(user.id, &project).await.unwrap();

    let task = make_task(user.id, "Fix GitHub issue #42", "Linked externally");
    repo.upsert_task(user.id, &task).await.unwrap();

    // ExternalRef
    let ext_ref = ExternalRef {
        id: ExternalRefId::new(),
        task_id: task.id,
        provider: "github".to_string(),
        external_id: format!("munim/OpenDing#{}", Uuid::now_v7()),
        external_url: "https://github.com/munim/OpenDing/issues/42".to_string(),
        remote_status: Some("open".to_string()),
        sync_mode: ExternalSyncMode::TwoWayComplete,
        last_synced_at: Some(ts(500)),
    };
    repo.upsert_external_ref(&ext_ref).await.unwrap();
    assert_eq!(
        repo.list_external_refs_by_task(task.id).await.unwrap(),
        vec![ext_ref.clone()]
    );
    assert_eq!(
        repo.find_external_refs(&ext_ref.provider, &ext_ref.external_id)
            .await
            .unwrap(),
        vec![ext_ref.clone()]
    );
    assert!(repo.delete_external_ref(ext_ref.id).await.unwrap());

    // CalendarFeed
    let feed = CalendarFeed {
        id: Uuid::now_v7(),
        user_id: user.id,
        direction: CalendarFeedDirection::Outbound,
        name: "My OpenDing Deadlines".to_string(),
        source_url: None,
        token_hash: Some(format!("cal-tok-{}", Uuid::now_v7())),
        enabled: true,
        etag: Some("\"etag-1\"".to_string()),
        last_synced_at: Some(ts(600)),
        created_at: ts(500),
        updated_at: ts(600),
    };
    repo.upsert_calendar_feed(&feed).await.unwrap();
    assert_eq!(
        repo.get_calendar_feed_by_token_hash(feed.token_hash.as_deref().unwrap())
            .await
            .unwrap()
            .unwrap(),
        feed
    );
    assert_eq!(repo.list_calendar_feeds(user.id).await.unwrap().len(), 1);
    assert!(repo.delete_calendar_feed(feed.id).await.unwrap());

    // Webhooks & deliveries
    let webhook = Webhook {
        id: Uuid::now_v7(),
        user_id: user.id,
        url: "https://hooks.example.com/opending".to_string(),
        secret: "whsec_test_secret".to_string(),
        events: vec!["task.created".to_string(), "task.completed".to_string()],
        enabled: true,
        created_at: ts(700),
        updated_at: ts(700),
    };
    repo.upsert_webhook(&webhook).await.unwrap();
    assert_eq!(
        repo.get_webhook(webhook.id).await.unwrap().unwrap(),
        webhook
    );

    let delivery = WebhookDelivery {
        id: Uuid::now_v7(),
        webhook_id: webhook.id,
        event_type: "task.created".to_string(),
        payload_json: r#"{"id":"123"}"#.to_string(),
        status: WebhookDeliveryStatus::Delivered,
        attempt_count: 1,
        response_status: Some(200),
        response_body: Some("ok".to_string()),
        next_attempt_at: None,
        delivered_at: Some(ts(710)),
        created_at: ts(705),
    };
    repo.upsert_webhook_delivery(&delivery).await.unwrap();
    assert_eq!(
        repo.list_webhook_deliveries(webhook.id, 10).await.unwrap(),
        vec![delivery]
    );
    assert!(repo.delete_webhook(webhook.id).await.unwrap());

    // EmailInbox
    let inbox = EmailInbox {
        id: Uuid::now_v7(),
        user_id: user.id,
        address_token_hash: format!("mail-tok-{}", Uuid::now_v7()),
        label: "Personal capture".to_string(),
        target_project_id: Some(project.id),
        enabled: true,
        created_at: ts(800),
        updated_at: ts(800),
    };
    repo.upsert_email_inbox(&inbox).await.unwrap();
    assert_eq!(
        repo.get_email_inbox_by_token_hash(&inbox.address_token_hash)
            .await
            .unwrap()
            .unwrap(),
        inbox
    );
    assert_eq!(repo.list_email_inboxes(user.id).await.unwrap().len(), 1);
    assert!(repo.delete_email_inbox(inbox.id).await.unwrap());
}

async fn contract_heading_trash_and_links(repo: &dyn Repository) {
    let owner = make_user("heading-trash-owner", UserRole::Member);
    repo.create_user(&owner).await.expect("create owner");

    let project = Project {
        id: ProjectId::new(),
        title: "Heading Trash Project".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: owner.id,
        updated_by: owner.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_project(owner.id, &project)
        .await
        .expect("upsert project");

    let mut heading = Heading {
        id: HeadingId::new(),
        project_id: project.id,
        title: "Phase 1".to_string(),
        archived_at: None,
        trashed_at: Some(ts(200)),
        created_at: ts(110),
        updated_at: ts(200),
    };
    repo.upsert_heading(&heading).await.expect("upsert heading");

    let fetched = repo
        .get_heading(heading.id)
        .await
        .expect("get heading")
        .expect("heading exists");
    assert_eq!(fetched.trashed_at, Some(ts(200)));
    assert_eq!(fetched, heading);

    let listed = repo
        .list_headings_by_project(project.id)
        .await
        .expect("list headings");
    assert_eq!(listed, vec![heading.clone()]);

    // Clear trashed_at and verify round-trip.
    heading.trashed_at = None;
    heading.updated_at = ts(250);
    repo.upsert_heading(&heading)
        .await
        .expect("restore heading");
    assert_eq!(
        repo.get_heading(heading.id)
            .await
            .unwrap()
            .unwrap()
            .trashed_at,
        None
    );

    // Re-trash and persist cascade heading_trash_links.
    heading.trashed_at = Some(ts(300));
    heading.updated_at = ts(300);
    repo.upsert_heading(&heading)
        .await
        .expect("re-trash heading");

    let mut task_a = make_task(owner.id, "Task A", "");
    task_a.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    task_a.trashed_at = Some(ts(300));
    let mut task_b = make_task(owner.id, "Task B", "");
    task_b.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    task_b.trashed_at = Some(ts(300));
    repo.upsert_task(owner.id, &task_a)
        .await
        .expect("upsert task_a");
    repo.upsert_task(owner.id, &task_b)
        .await
        .expect("upsert task_b");

    // Duplicate IDs should be deduplicated and returned in sorted order.
    repo.set_heading_trash_links(heading.id, &[task_b.id, task_a.id, task_b.id])
        .await
        .expect("set heading trash links");

    let mut expected = vec![task_a.id, task_b.id];
    expected.sort();
    assert_eq!(
        repo.list_heading_trash_links(heading.id)
            .await
            .expect("list links"),
        expected
    );
    assert_eq!(
        repo.find_heading_trash_link_for_task(task_a.id)
            .await
            .expect("find link for task_a"),
        Some(heading.id)
    );
    assert_eq!(
        repo.find_heading_trash_link_for_task(task_b.id)
            .await
            .expect("find link for task_b"),
        Some(heading.id)
    );

    // Deleting a single task cascades only its link.
    assert!(repo.delete_task(task_a.id).await.expect("delete task_a"));
    assert_eq!(
        repo.list_heading_trash_links(heading.id)
            .await
            .expect("list remaining links"),
        vec![task_b.id]
    );
    assert_eq!(
        repo.find_heading_trash_link_for_task(task_a.id)
            .await
            .expect("deleted task has no link"),
        None
    );

    // Explicit clear removes all links.
    repo.clear_heading_trash_links(heading.id)
        .await
        .expect("clear links");
    assert!(
        repo.list_heading_trash_links(heading.id)
            .await
            .expect("links empty after clear")
            .is_empty()
    );

    // Deleting heading cleans up links.
    repo.set_heading_trash_links(heading.id, &[task_b.id])
        .await
        .expect("re-set links");
    assert!(
        repo.delete_heading(heading.id)
            .await
            .expect("delete heading")
    );
    assert!(
        repo.list_heading_trash_links(heading.id)
            .await
            .expect("links empty after heading delete")
            .is_empty()
    );

    // Deleting project cleans up links for its headings.
    let heading_2 = Heading {
        id: HeadingId::new(),
        project_id: project.id,
        title: "Phase 2".to_string(),
        archived_at: None,
        trashed_at: Some(ts(400)),
        created_at: ts(350),
        updated_at: ts(400),
    };
    repo.upsert_heading(&heading_2)
        .await
        .expect("upsert heading_2");
    repo.set_heading_trash_links(heading_2.id, &[task_b.id])
        .await
        .expect("set heading_2 links");
    assert!(
        repo.delete_project(project.id)
            .await
            .expect("delete project")
    );
    assert!(
        repo.list_heading_trash_links(heading_2.id)
            .await
            .expect("links empty after project delete")
            .is_empty()
    );
}

#[tokio::test]
async fn sqlite_contract_suite_in_memory() {
    let repo = SqliteRepository::connect("sqlite::memory:", 4)
        .await
        .expect("connect in-memory sqlite");
    run_repository_contract_suite(&repo).await;
}

#[tokio::test]
async fn sqlite_contract_suite_file_backed_wal() {
    let dir = TempDirGuard::new("contract-wal");
    let db_path = dir.path().join("data").join("opending.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    let repo = SqliteRepository::connect(&url, 4)
        .await
        .expect("connect file-backed sqlite");
    run_repository_contract_suite(&repo).await;
}

#[tokio::test]
async fn sqlite_zero_config_file_boot_under_100ms_and_wal_pragmas() {
    let dir = TempDirGuard::new("boot-speed");
    let db_path = dir.path().join("nested").join("data").join("opending.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    assert!(!db_path.parent().unwrap().exists());

    let started = Instant::now();
    let repo = SqliteRepository::connect(&url, 4)
        .await
        .expect("zero-config boot should auto-create parent dir and migrate");
    let elapsed = started.elapsed();

    assert!(db_path.exists(), "SQLite file must exist after boot");
    assert!(
        elapsed < Duration::from_millis(100),
        "zero-config SQLite boot + migration took {:?}, expected < 100ms",
        elapsed
    );

    // Verify required pragmas on writer connection
    let (journal_mode,): (String,) = sqlx::query_as("PRAGMA journal_mode")
        .fetch_one(repo.writer_pool())
        .await
        .unwrap();
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let (synchronous,): (i64,) = sqlx::query_as("PRAGMA synchronous")
        .fetch_one(repo.writer_pool())
        .await
        .unwrap();
    assert_eq!(synchronous, 1, "synchronous must be NORMAL (1)");

    let (busy_timeout,): (i64,) = sqlx::query_as("PRAGMA busy_timeout")
        .fetch_one(repo.writer_pool())
        .await
        .unwrap();
    assert_eq!(busy_timeout, 5000);

    let (foreign_keys,): (i64,) = sqlx::query_as("PRAGMA foreign_keys")
        .fetch_one(repo.writer_pool())
        .await
        .unwrap();
    assert_eq!(foreign_keys, 1);

    let (temp_store,): (i64,) = sqlx::query_as("PRAGMA temp_store")
        .fetch_one(repo.writer_pool())
        .await
        .unwrap();
    assert_eq!(temp_store, 2, "temp_store must be MEMORY (2)");

    // Verify reader pool enforces query_only=ON and foreign_keys=ON
    let (query_only,): (i64,) = sqlx::query_as("PRAGMA query_only")
        .fetch_one(repo.reader_pool())
        .await
        .unwrap();
    assert_eq!(query_only, 1);

    let write_on_reader = sqlx::query("DELETE FROM users")
        .execute(repo.reader_pool())
        .await;
    assert!(
        write_on_reader.is_err(),
        "reader pool must reject write statements"
    );

    // Re-connecting via connect_repository is idempotent
    let cfg = ServerConfig::with_database_url(url).expect("valid config");
    let dyn_repo = connect_repository(&cfg).await.expect("idempotent reopen");
    dyn_repo.health_check().await.expect("health check");

    // Verify required entity_field_clocks table name exists
    let (clocks_table,): (String,) = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'entity_field_clocks'",
    )
    .fetch_one(repo.reader_pool())
    .await
    .expect("entity_field_clocks table must exist");
    assert_eq!(clocks_table, "entity_field_clocks");

    // Verify calendar dates are persisted strictly as TEXT ISO YYYY-MM-DD (never epoch seconds)
    let user = make_user("iso_date", UserRole::Member);
    repo.create_user(&user).await.unwrap();
    let mut task = make_task(user.id, "ISO date check", "");
    task.deadline = Some(CalendarDate::new(2026, 12, 25).unwrap());
    repo.upsert_task(user.id, &task).await.unwrap();
    let plan = UserTaskPlan {
        user_id: user.id,
        task_id: task.id,
        planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 12, 24).unwrap()),
        evening_intent: false,
        today_order: None,
        updated_at: ts(1_000),
    };
    repo.upsert_user_task_plan(&plan).await.unwrap();

    let (deadline_type, deadline_val): (String, String) =
        sqlx::query_as("SELECT typeof(deadline), deadline FROM tasks WHERE id = ?")
            .bind(task.id.to_string())
            .fetch_one(repo.reader_pool())
            .await
            .unwrap();
    assert_eq!(deadline_type, "text");
    assert_eq!(deadline_val, "2026-12-25");

    let (start_type, start_val): (String, String) = sqlx::query_as(
        "SELECT typeof(start_date), start_date FROM user_task_plans WHERE user_id = ? AND task_id = ?",
    )
    .bind(user.id.to_string())
    .bind(task.id.to_string())
    .fetch_one(repo.reader_pool())
    .await
    .unwrap();
    assert_eq!(start_type, "text");
    assert_eq!(start_val, "2026-12-24");

    // Concurrent reads across split reader pool succeed without stalling
    let (r1, r2, r3, r4) = tokio::join!(
        repo.get_task(task.id),
        repo.get_task(task.id),
        repo.list_user_task_plans(user.id, None),
        repo.health_check(),
    );
    assert!(r1.unwrap().is_some());
    assert!(r2.unwrap().is_some());
    assert_eq!(r3.unwrap().len(), 1);
    r4.unwrap();
}

#[tokio::test]
async fn sqlite_idempotent_migrations_on_existing_populated_db() {
    use crate::db::SyncOpRepo;

    let dir = TempDirGuard::new("idempotent-migrate");
    let db_path = dir.path().join("opending.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    let user = make_user("persist", UserRole::Admin);
    let task = make_task(
        user.id,
        "Persistent WAL migration check",
        "FTS survives reopen tokenxyz",
    );
    let scope = format!("user:{}", user.id);
    let op = NewSyncOp {
        op_id: OpId::new(),
        scope_key: scope.clone(),
        entity_type: "task".to_string(),
        entity_id: task.id.to_string(),
        actor_id: ActorId::from_uuid(Uuid::from_u128(99)),
        actor_type: ActorType::Human,
        client_timestamp: ts(50_000),
        payload_json: r#"{"op":"create"}"#.to_string(),
        received_at: ts(50_001),
    };

    {
        let repo = SqliteRepository::connect(&url, 4)
            .await
            .expect("initial connect");
        repo.create_user(&user).await.unwrap();
        repo.upsert_task(user.id, &task).await.unwrap();
        let appended = repo
            .append_sync_ops(std::slice::from_ref(&op))
            .await
            .unwrap();
        assert_eq!(appended.len(), 1);
        assert_eq!(appended[0].status, SyncOpStatus::Applied);
    }

    let expected_migrations: Vec<_> = sqlx::migrate!("./migrations/sqlite")
        .iter()
        .filter(|migration| migration.migration_type.is_up_migration())
        .map(|migration| (migration.version, true))
        .collect();

    // Reopen the same file multiple times; migrations must be idempotent and preserve data + FTS
    for _ in 0..2 {
        let repo = SqliteRepository::connect(&url, 4)
            .await
            .expect("re-running migrations on populated DB must succeed");

        let applied_migrations: Vec<(i64, bool)> =
            sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
                .fetch_all(repo.reader_pool())
                .await
                .unwrap();
        assert_eq!(applied_migrations, expected_migrations);

        let loaded_task = repo
            .get_task(task.id)
            .await
            .unwrap()
            .expect("task must persist across reopen");
        assert_eq!(loaded_task.title, task.title);

        let hits = repo
            .search_tasks_fts(user.id, "tokenxyz", false, 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].task.id, task.id);

        // Re-submitting same op_id after reopen remains strictly idempotent
        let dup = repo
            .append_sync_ops(std::slice::from_ref(&op))
            .await
            .unwrap();
        assert_eq!(dup[0].status, SyncOpStatus::Duplicate);
        assert_eq!(repo.latest_server_seq().await.unwrap(), dup[0].server_seq);

        // VACUUM must not break standalone tasks_fts rowids
        sqlx::query("VACUUM")
            .execute(repo.writer_pool())
            .await
            .expect("VACUUM must succeed");
        let after_vacuum = repo
            .search_tasks_fts(user.id, "tokenxyz", false, 10)
            .await
            .expect("FTS search after VACUUM must succeed");
        assert_eq!(after_vacuum.len(), 1);
        assert_eq!(after_vacuum[0].task.id, task.id);
    }
}

#[tokio::test]
async fn sqlite_concurrent_read_write_pool_under_wal() {
    use std::sync::Arc;

    use crate::db::SyncOpRepo;

    let dir = TempDirGuard::new("wal-concurrency");
    let db_path = dir.path().join("opending.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    let repo = Arc::new(
        SqliteRepository::connect(&url, 4)
            .await
            .expect("connect file-backed WAL sqlite"),
    );

    let user = make_user("wal_stress", UserRole::Member);
    repo.create_user(&user).await.unwrap();

    // Seed initial task so concurrent readers always have matching data
    let seed = make_task(user.id, "Concurrency seed alpha", "walstressprobe");
    repo.upsert_task(user.id, &seed).await.unwrap();

    let scope = format!("user:{}", user.id);
    let mut handles = Vec::new();

    // Spawn 16 concurrent writers (tasks + sync ops + plans)
    for i in 0..16u32 {
        let repo = Arc::clone(&repo);
        let user_id = user.id;
        let scope = scope.clone();
        handles.push(tokio::spawn(async move {
            let t = make_task(
                user_id,
                &format!("Concurrent WAL task {i}"),
                "walstressprobe concurrent write",
            );
            repo.upsert_task(user_id, &t)
                .await
                .expect("concurrent upsert_task must not fail with SQLITE_BUSY");
            let plan = UserTaskPlan {
                user_id,
                task_id: t.id,
                planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
                evening_intent: false,
                today_order: None,
                updated_at: ts(100_000 + i64::from(i)),
            };
            repo.upsert_user_task_plan(&plan)
                .await
                .expect("concurrent upsert_user_task_plan must succeed");
            let op = NewSyncOp {
                op_id: OpId::new(),
                scope_key: scope,
                entity_type: "task".to_string(),
                entity_id: t.id.to_string(),
                actor_id: ActorId::from_uuid(Uuid::from_u128(u128::from(i) + 1)),
                actor_type: ActorType::Human,
                client_timestamp: ts(100_000 + i64::from(i)),
                payload_json: format!(r#"{{"idx":{i}}}"#),
                received_at: ts(100_000 + i64::from(i)),
            };
            let res = repo
                .append_sync_ops(&[op])
                .await
                .expect("concurrent append_sync_ops must succeed");
            assert_eq!(res[0].status, SyncOpStatus::Applied);
        }));
    }

    // Spawn 32 concurrent readers (list, FTS search, pull sync ops, health check)
    for _ in 0..32u32 {
        let repo = Arc::clone(&repo);
        let user_id = user.id;
        let scope = scope.clone();
        handles.push(tokio::spawn(async move {
            let tasks = repo
                .list_tasks_by_owner(user_id, false)
                .await
                .expect("concurrent list_tasks_by_owner must succeed");
            assert!(!tasks.is_empty());

            let hits = repo
                .search_tasks_fts(user_id, "walstressprobe", false, 50)
                .await
                .expect("concurrent search_tasks_fts must succeed");
            assert!(!hits.is_empty());

            let _ = repo
                .pull_sync_ops(0, std::slice::from_ref(&scope), 50)
                .await
                .expect("concurrent pull_sync_ops must succeed");

            repo.health_check()
                .await
                .expect("concurrent health_check must succeed");
        }));
    }

    for handle in handles {
        handle.await.expect("concurrent worker must not panic");
    }

    // Verify exact final state after all concurrent tasks finish
    let final_tasks = repo.list_tasks_by_owner(user.id, false).await.unwrap();
    assert_eq!(final_tasks.len(), 17);
    let final_hits = repo
        .search_tasks_fts(user.id, "walstressprobe", false, 50)
        .await
        .unwrap();
    assert_eq!(final_hits.len(), 17);
    let final_ops = repo.pull_sync_ops(0, &[scope], 50).await.unwrap();
    assert_eq!(final_ops.len(), 16);
    assert_eq!(repo.latest_server_seq().await.unwrap(), 16);
}

#[tokio::test]
async fn sqlite_parent_delete_keeps_child_tasks_readable_and_user_delete_cleans_fts() {
    let repo = SqliteRepository::connect("sqlite::memory:", 4)
        .await
        .expect("connect in-memory sqlite");

    let user = make_user("cascade_check", UserRole::Member);
    repo.create_user(&user).await.unwrap();

    let area = Area {
        id: AreaId::new(),
        name: "Area to delete".to_string(),
        tag_ids: Vec::new(),
        created_by: user.id,
        updated_by: user.id,
        created_at: ts(10),
        updated_at: ts(10),
    };
    repo.upsert_area(user.id, &area).await.unwrap();

    let project = Project {
        id: ProjectId::new(),
        title: "Project to delete".to_string(),
        notes: String::new(),
        area_id: Some(area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: user.id,
        updated_by: user.id,
        created_at: ts(11),
        updated_at: ts(11),
    };
    repo.upsert_project(user.id, &project).await.unwrap();

    let heading = Heading {
        id: HeadingId::new(),
        project_id: project.id,
        title: "Heading to delete".to_string(),
        archived_at: None,
        trashed_at: None,
        created_at: ts(12),
        updated_at: ts(12),
    };
    repo.upsert_heading(&heading).await.unwrap();

    let mut heading_task = make_task(user.id, "Task under heading", "cascadeftstoken");
    heading_task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    repo.upsert_task(user.id, &heading_task).await.unwrap();

    let mut proj_task = make_task(user.id, "Task under project", "cascadeftstoken");
    proj_task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: Some(heading.id),
    });
    repo.upsert_task(user.id, &proj_task).await.unwrap();

    let mut area_task = make_task(user.id, "Task under area", "cascadeftstoken");
    area_task.parent = Some(TaskParent::Area(area.id));
    repo.upsert_task(user.id, &area_task).await.unwrap();

    // Deleting heading sets heading_id = NULL while keeping project_id intact
    assert!(repo.delete_heading(heading.id).await.unwrap());
    let after_heading = repo.get_task(heading_task.id).await.unwrap().unwrap();
    assert_eq!(
        after_heading.parent,
        Some(TaskParent::Project {
            project_id: project.id,
            heading_id: None
        })
    );

    // Deleting project sets project_id = NULL (and heading_id = NULL) cleanly
    assert!(repo.delete_project(project.id).await.unwrap());
    let after_project = repo.get_task(proj_task.id).await.unwrap().unwrap();
    assert_eq!(after_project.parent, None);

    // Deleting area sets area_id = NULL cleanly
    assert!(repo.delete_area(area.id).await.unwrap());
    let after_area = repo.get_task(area_task.id).await.unwrap().unwrap();
    assert_eq!(after_area.parent, None);

    // Deleting user cascades tasks and fires trg_tasks_fts_delete so no stale FTS rows remain
    assert!(repo.delete_user(user.id).await.unwrap());
    let (fts_remaining,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM tasks_fts")
        .fetch_one(repo.reader_pool())
        .await
        .unwrap();
    assert_eq!(
        fts_remaining, 0,
        "tasks_fts must have no orphaned rows after user cascade delete"
    );
}

#[tokio::test]
async fn sqlite_fts5_nul_byte_query_must_not_error() {
    let repo = SqliteRepository::connect("sqlite::memory:", 4)
        .await
        .expect("connect in-memory sqlite");
    let user = make_user("fts_nul", UserRole::Member);
    repo.create_user(&user).await.unwrap();
    let task = make_task(user.id, "NUL safety probe", "alpha beta");
    repo.upsert_task(user.id, &task).await.unwrap();

    for query in ["foo\0bar", "\0", "alpha\0"] {
        repo.search_tasks_fts(user.id, query, false, 10)
            .await
            .unwrap_or_else(|err| {
                panic!("FTS5 query {query:?} must not fail parser: {err}");
            });
    }
}

#[tokio::test]
async fn sqlite_delete_checklist_item_and_tag_cleans_order_entries() {
    let repo = SqliteRepository::connect("sqlite::memory:", 4)
        .await
        .expect("connect in-memory sqlite");
    let user = make_user("poly_leaf", UserRole::Member);
    repo.create_user(&user).await.unwrap();

    let task = make_task(user.id, "Task with checklist", "");
    repo.upsert_task(user.id, &task).await.unwrap();

    let step = ChecklistItem {
        id: ChecklistItemId::new(),
        task_id: task.id,
        text: "Step to delete".to_string(),
        completed: false,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.upsert_checklist_item(&step).await.unwrap();
    repo.upsert_order_entry(
        user.id,
        &OrderEntry {
            context: OrderContext::Checklist(task.id),
            item_id: step.id.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
            updated_at: ts(101),
        },
    )
    .await
    .unwrap();

    assert!(repo.delete_checklist_item(step.id).await.unwrap());
    let checklist_orphans = repo
        .list_order_entries(user.id, OrderContext::Checklist(task.id))
        .await
        .unwrap();

    let tag = Tag {
        id: TagId::new(),
        name: "TagToDelete".to_string(),
        parent_id: None,
        shortcut_slot: None,
        created_at: ts(102),
        updated_at: ts(102),
    };
    repo.upsert_tag(user.id, &tag).await.unwrap();
    repo.upsert_order_entry(
        user.id,
        &OrderEntry {
            context: OrderContext::Tags,
            item_id: tag.id.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
            updated_at: ts(103),
        },
    )
    .await
    .unwrap();

    assert!(repo.delete_tag(tag.id).await.unwrap());
    let tag_orphans = repo
        .list_order_entries(user.id, OrderContext::Tags)
        .await
        .unwrap();

    assert!(
        checklist_orphans.is_empty() && tag_orphans.is_empty(),
        "polymorphic order_entries leaked: checklist_orphans={}, tag_orphans={}",
        checklist_orphans.len(),
        tag_orphans.len()
    );
}

#[cfg(not(feature = "postgres"))]
#[tokio::test]
async fn postgres_url_without_feature_returns_clear_error() {
    let cfg = ServerConfig::with_database_url("postgres://localhost/opending").unwrap();
    let err = connect_repository(&cfg).await.unwrap_err();
    assert!(matches!(err, DbError::Connection(_)));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_contract_suite_when_env_set() {
    let Ok(url) = std::env::var("TEST_POSTGRES_URL") else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }

    let cfg = ServerConfig::with_database_url(url).expect("valid postgres URL");
    let repo = connect_repository(&cfg)
        .await
        .expect("connect postgres repository");
    run_repository_contract_suite(repo.as_ref()).await;
}
