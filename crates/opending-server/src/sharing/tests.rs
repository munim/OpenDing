//! Exhaustive unit and HTTP integration tests for the sharing & ACL engine.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opending_core::{
    Area, AreaId, CalendarDate, Heading, HeadingId, IanaTz, LifecycleState, LocalWallTime,
    OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, Reminder, ReminderId,
    ReminderState, ShareGrant, ShareRole, ShareScope, Task, TaskId, TaskParent, Timestamp, UserId,
    UserTaskPlan,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use crate::db::{Repository, ShareRepo, SqliteRepository, User, UserRepo, UserRole, WorkspaceRepo};
use crate::sharing::{
    AclService, AssigneeResource, AttributionAction, CreateInviteInput, CreateInviteResult,
    EntityRef, ResourceType, ScopeRevokedEvent, ShareError, SharingActor, SharingService,
    area_scope_key, hash_invite_token, max_role, project_scope_key, sharing_router,
    stamp_area_attribution, stamp_attribution, stamp_project_attribution, user_scope_key,
};

fn ts(ms: i64) -> Timestamp {
    Timestamp::from_millis(ms)
}

async fn setup_repo() -> Arc<SqliteRepository> {
    // Serialize in-memory SQLite migration startup across concurrent sharing tests so they
    // don't stampede the shared lib test binary's SQLite boot-time test under parallel load.
    static CONNECT_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = CONNECT_GUARD.lock().await;
    let repo = SqliteRepository::connect("sqlite::memory:", 1)
        .await
        .expect("in-memory sqlite connect");
    Arc::new(repo)
}

async fn create_user(repo: &SqliteRepository, tag: &str) -> User {
    let suffix = Uuid::now_v7().simple().to_string();
    let user = User {
        id: UserId::new(),
        email: format!("{tag}-{suffix}@example.com"),
        username: format!("{tag}_{suffix}"),
        display_name: format!("User {tag}"),
        password_hash: Some("$argon2id$v=19$m=19456,t=2,p=1$salt$hash".to_string()),
        role: UserRole::Member,
        disabled_at: None,
        created_at: ts(1_700_000_000_000),
        updated_at: ts(1_700_000_000_000),
    };
    repo.create_user(&user).await.expect("create user");
    user
}

async fn create_area(repo: &SqliteRepository, owner: UserId, name: &str) -> Area {
    let area = Area {
        id: AreaId::new(),
        name: name.to_string(),
        tag_ids: Vec::new(),
        created_by: owner,
        updated_by: owner,
        created_at: ts(1_700_000_001_000),
        updated_at: ts(1_700_000_001_000),
    };
    repo.upsert_area(owner, &area).await.expect("upsert area");
    area
}

async fn create_project(
    repo: &SqliteRepository,
    owner: UserId,
    area_id: Option<AreaId>,
    title: &str,
) -> Project {
    let project = Project {
        id: ProjectId::new(),
        title: title.to_string(),
        notes: String::new(),
        area_id,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: owner,
        updated_by: owner,
        created_at: ts(1_700_000_002_000),
        updated_at: ts(1_700_000_002_000),
    };
    repo.upsert_project(owner, &project)
        .await
        .expect("upsert project");
    project
}

async fn create_heading(repo: &SqliteRepository, project_id: ProjectId, title: &str) -> Heading {
    let heading = Heading {
        id: HeadingId::new(),
        project_id,
        title: title.to_string(),
        archived_at: None,
        trashed_at: None,
        created_at: ts(1_700_000_002_500),
        updated_at: ts(1_700_000_002_500),
    };
    repo.upsert_heading(&heading).await.expect("upsert heading");
    heading
}

async fn create_task(
    repo: &SqliteRepository,
    owner: UserId,
    creator: UserId,
    parent: Option<TaskParent>,
    title: &str,
) -> Task {
    let task = Task {
        id: TaskId::new(),
        title: title.to_string(),
        notes: String::new(),
        processing: if parent.is_none() {
            ProcessingState::Inbox
        } else {
            ProcessingState::Processed
        },
        parent,
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: creator,
        updated_by: creator,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: ts(1_700_000_003_000),
        updated_at: ts(1_700_000_003_000),
    };
    repo.upsert_task(owner, &task).await.expect("upsert task");
    task
}

async fn create_reminder(repo: &SqliteRepository, task_id: TaskId) -> Reminder {
    let reminder = Reminder {
        id: ReminderId::new(),
        task_id,
        time: LocalWallTime::new(9, 30).expect("valid wall time"),
        timezone: IanaTz::new("UTC").expect("valid tz"),
        state: ReminderState::Pending,
        updated_at: ts(1_700_000_003_500),
    };
    repo.upsert_reminder(&reminder)
        .await
        .expect("upsert reminder");
    reminder
}

fn make_plan(user_id: UserId, task_id: TaskId, evening: bool, order: &str) -> UserTaskPlan {
    let today = CalendarDate::new(2026, 11, 28).expect("valid date");
    UserTaskPlan {
        user_id,
        task_id,
        planning: PlanningBucket::Scheduled(today),
        evening_intent: evening,
        today_order: Some(OrderKey::new(order).expect("valid order key")),
        updated_at: ts(1_700_000_004_000),
    }
}

async fn grant_direct(
    repo: &SqliteRepository,
    scope: ShareScope,
    user_id: UserId,
    role: ShareRole,
    granted_by: UserId,
) {
    repo.upsert_share(&ShareGrant {
        scope,
        user_id,
        role,
        granted_by,
        created_at: ts(1_700_000_003_000),
        updated_at: ts(1_700_000_003_000),
    })
    .await
    .expect("upsert share");
}

// ============================================================================
// 1. Exhaustive 5-Role ACL Matrix
// ============================================================================

#[tokio::test]
async fn five_role_acl_matrix_personal_project_and_area() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));
    let acl = svc.acl();

    let owner = create_user(&repo, "owner").await;
    let editor = create_user(&repo, "editor").await;
    let viewer = create_user(&repo, "viewer").await;
    let non_member = create_user(&repo, "outsider").await;
    let revoked = create_user(&repo, "revoked").await;

    // --- Personal loose / Inbox task ---
    let personal_task = create_task(&repo, owner.id, owner.id, None, "Private inbox item").await;
    for (uid, expected_role, can_read, can_write, can_plan) in [
        (owner.id, Some(ShareRole::Owner), true, true, true),
        (editor.id, None, false, false, false),
        (viewer.id, None, false, false, false),
        (non_member.id, None, false, false, false),
        (revoked.id, None, false, false, false),
    ] {
        assert_eq!(
            acl.effective_task_role(uid, personal_task.id)
                .await
                .unwrap(),
            expected_role
        );
        assert_eq!(
            acl.can_read(uid, EntityRef::Task(personal_task.id))
                .await
                .unwrap(),
            can_read
        );
        assert_eq!(
            acl.can_write_shared(uid, EntityRef::Task(personal_task.id))
                .await
                .unwrap(),
            can_write
        );
        assert_eq!(
            acl.can_write_personal_plan(uid, personal_task.id)
                .await
                .unwrap(),
            can_plan
        );
    }

    // --- Shared Project (standalone, no Area) ---
    let project = create_project(&repo, owner.id, None, "Shared Launch").await;
    let heading = create_heading(&repo, project.id, "Backend").await;
    let proj_task = create_task(
        &repo,
        owner.id,
        revoked.id, // Created by a collaborator who will later be revoked!
        Some(TaskParent::Project {
            project_id: project.id,
            heading_id: Some(heading.id),
        }),
        "Ship API",
    )
    .await;
    let reminder = create_reminder(&repo, proj_task.id).await;

    let proj_scope = ShareScope::Project(project.id);
    grant_direct(&repo, proj_scope, owner.id, ShareRole::Owner, owner.id).await;
    grant_direct(&repo, proj_scope, editor.id, ShareRole::Editor, owner.id).await;
    grant_direct(&repo, proj_scope, viewer.id, ShareRole::Viewer, owner.id).await;
    grant_direct(&repo, proj_scope, revoked.id, ShareRole::Editor, owner.id).await;

    // Revoke `revoked` via SharingService so they transition into Revoked Member state.
    let revoked_evts = svc
        .remove_member_or_leave(
            owner.id,
            ResourceType::Project,
            project.id.as_uuid(),
            revoked.id,
        )
        .await
        .unwrap();
    assert_eq!(
        revoked_evts,
        vec![ScopeRevokedEvent {
            user_id: revoked.id,
            resource_type: ResourceType::Project,
            resource_id: project.id.as_uuid(),
        }]
    );

    let matrix = [
        // (user_id, effective_role, can_read, can_write_shared, can_manage_share, can_trash, can_plan)
        (
            owner.id,
            Some(ShareRole::Owner),
            true,
            true,
            true,
            true,
            true,
        ),
        (
            editor.id,
            Some(ShareRole::Editor),
            true,
            true,
            false,
            false,
            true,
        ),
        (
            viewer.id,
            Some(ShareRole::Viewer),
            true,
            false,
            false,
            false,
            true,
        ),
        (non_member.id, None, false, false, false, false, false),
        (revoked.id, None, false, false, false, false, false),
    ];

    for (uid, role, read, write_shared, manage, trash, plan) in matrix {
        assert_eq!(
            acl.effective_project_role(uid, project.id).await.unwrap(),
            role
        );
        assert_eq!(
            acl.effective_task_role(uid, proj_task.id).await.unwrap(),
            role
        );

        for entity in [
            EntityRef::Project(project.id),
            EntityRef::Heading(heading.id),
            EntityRef::Task(proj_task.id),
            EntityRef::ChecklistItem {
                task_id: proj_task.id,
            },
            EntityRef::Reminder(reminder.id),
        ] {
            assert_eq!(
                acl.can_read(uid, entity).await.unwrap(),
                read,
                "read {entity:?}"
            );
            assert_eq!(
                acl.can_write_shared(uid, entity).await.unwrap(),
                write_shared,
                "write_shared {entity:?}"
            );
        }
        assert_eq!(acl.can_manage_share(uid, proj_scope).await.unwrap(), manage);
        assert_eq!(
            acl.can_trash_resource(uid, proj_scope).await.unwrap(),
            trash
        );
        assert_eq!(
            acl.can_write_personal_plan(uid, proj_task.id)
                .await
                .unwrap(),
            plan
        );
    }

    // --- Shared Area (with direct Area task AND child Project + Task) ---
    let area = create_area(&repo, owner.id, "Household").await;
    let area_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Area(area.id)),
        "Pay utility bill",
    )
    .await;
    let child_project = create_project(&repo, owner.id, Some(area.id), "Kitchen Remodel").await;
    let child_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Project {
            project_id: child_project.id,
            heading_id: None,
        }),
        "Order tiles",
    )
    .await;

    let area_scope = ShareScope::Area(area.id);
    grant_direct(&repo, area_scope, owner.id, ShareRole::Owner, owner.id).await;
    grant_direct(&repo, area_scope, editor.id, ShareRole::Editor, owner.id).await;
    grant_direct(&repo, area_scope, viewer.id, ShareRole::Viewer, owner.id).await;
    grant_direct(&repo, area_scope, revoked.id, ShareRole::Viewer, owner.id).await;
    svc.remove_member_or_leave(owner.id, ResourceType::Area, area.id.as_uuid(), revoked.id)
        .await
        .unwrap();

    for (uid, role, read, write_shared, manage, trash, plan) in matrix {
        assert_eq!(acl.effective_area_role(uid, area.id).await.unwrap(), role);
        assert_eq!(
            acl.effective_project_role(uid, child_project.id)
                .await
                .unwrap(),
            role
        );
        assert_eq!(
            acl.effective_task_role(uid, area_task.id).await.unwrap(),
            role
        );
        assert_eq!(
            acl.effective_task_role(uid, child_task.id).await.unwrap(),
            role
        );

        for entity in [
            EntityRef::Area(area.id),
            EntityRef::Task(area_task.id),
            EntityRef::Project(child_project.id),
            EntityRef::Task(child_task.id),
        ] {
            assert_eq!(acl.can_read(uid, entity).await.unwrap(), read);
            assert_eq!(
                acl.can_write_shared(uid, entity).await.unwrap(),
                write_shared
            );
        }
        assert_eq!(acl.can_manage_share(uid, area_scope).await.unwrap(), manage);
        assert_eq!(
            acl.can_trash_resource(uid, area_scope).await.unwrap(),
            trash
        );
        assert_eq!(
            acl.can_write_personal_plan(uid, area_task.id)
                .await
                .unwrap(),
            plan
        );
        assert_eq!(
            acl.can_write_personal_plan(uid, child_task.id)
                .await
                .unwrap(),
            plan
        );
    }
}

// ============================================================================
// 2. Area -> Project Role Inheritance, Move-In & Move-Out Revocation
// ============================================================================

#[tokio::test]
async fn area_project_inheritance_and_move_in_move_out_revocation() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));
    let acl = svc.acl();

    let alice = create_user(&repo, "alice").await;
    let bob = create_user(&repo, "bob").await;
    let carol = create_user(&repo, "carol").await;
    let dave = create_user(&repo, "dave").await;

    // Shared Area A: alice=Owner, bob=Editor, carol=Viewer, dave=Viewer
    let area_a = create_area(&repo, alice.id, "Team Alpha").await;
    let area_a_scope = ShareScope::Area(area_a.id);
    grant_direct(&repo, area_a_scope, alice.id, ShareRole::Owner, alice.id).await;
    grant_direct(&repo, area_a_scope, bob.id, ShareRole::Editor, alice.id).await;
    grant_direct(&repo, area_a_scope, carol.id, ShareRole::Viewer, alice.id).await;
    grant_direct(&repo, area_a_scope, dave.id, ShareRole::Viewer, alice.id).await;

    // Personal project owned by alice (not in any Area yet)
    let mut project = create_project(&repo, alice.id, None, "Roadmap Q4").await;
    let task = create_task(
        &repo,
        alice.id,
        alice.id,
        Some(TaskParent::Project {
            project_id: project.id,
            heading_id: None,
        }),
        "Finalize milestones",
    )
    .await;

    // Before moving into Area A: only alice can access; bob/carol/dave have None.
    assert_eq!(
        acl.effective_project_role(alice.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Owner)
    );
    assert_eq!(
        acl.effective_project_role(bob.id, project.id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        acl.effective_project_role(carol.id, project.id)
            .await
            .unwrap(),
        None
    );

    // Give dave a direct Viewer share on the project before moving into Area A.
    grant_direct(
        &repo,
        ShareScope::Project(project.id),
        dave.id,
        ShareRole::Viewer,
        alice.id,
    )
    .await;
    // Give bob a direct Viewer share while Area A gives bob Editor -> max(Viewer, Editor) == Editor.
    grant_direct(
        &repo,
        ShareScope::Project(project.id),
        bob.id,
        ShareRole::Viewer,
        alice.id,
    )
    .await;
    // Give carol NO direct project share (only Area A Viewer).

    // Move personal project INTO shared Area A!
    project.area_id = Some(area_a.id);
    repo.upsert_project(alice.id, &project).await.unwrap();

    // Immediately visible to Area A members with max(direct, area) role!
    assert_eq!(
        acl.effective_project_role(alice.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Owner)
    );
    assert_eq!(
        acl.effective_project_role(bob.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Editor)
    );
    assert_eq!(
        acl.effective_project_role(carol.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Viewer)
    );
    assert_eq!(
        acl.effective_project_role(dave.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Viewer)
    );

    // Also test direct Owner + Area Viewer -> max(Owner, Viewer) == Owner.
    assert_eq!(
        max_role(Some(ShareRole::Owner), Some(ShareRole::Viewer)),
        Some(ShareRole::Owner)
    );
    assert_eq!(
        max_role(Some(ShareRole::Viewer), Some(ShareRole::Editor)),
        Some(ShareRole::Editor)
    );

    // Verify resolve_authorized_scopes includes the inherited project for carol!
    let carol_scopes = acl.resolve_authorized_scopes(carol.id).await.unwrap();
    assert!(carol_scopes.contains(&user_scope_key(carol.id)));
    assert!(carol_scopes.contains(&area_scope_key(area_a.id)));
    assert!(carol_scopes.contains(&project_scope_key(project.id)));

    // Carol and Alice and Dave all set personal Today plans on the task.
    svc.upsert_personal_task_plan(alice.id, &make_plan(alice.id, task.id, false, "a"))
        .await
        .unwrap();
    svc.upsert_personal_task_plan(carol.id, &make_plan(carol.id, task.id, true, "b"))
        .await
        .unwrap();
    svc.upsert_personal_task_plan(dave.id, &make_plan(dave.id, task.id, false, "c"))
        .await
        .unwrap();

    // Move project OUT of Area A back to personal (`area_id = None`).
    project.area_id = None;
    repo.upsert_project(alice.id, &project).await.unwrap();

    let revoked_events = svc
        .handle_project_area_change(project.id, Some(area_a.id), None)
        .await
        .unwrap();

    // Only Carol lost effective access (Alice owns it; Bob & Dave retain their direct Viewer grants).
    assert_eq!(
        revoked_events,
        vec![ScopeRevokedEvent {
            user_id: carol.id,
            resource_type: ResourceType::Project,
            resource_id: project.id.as_uuid(),
        }]
    );

    // Carol immediately lost access & her UserTaskPlan was purged!
    assert_eq!(
        acl.effective_project_role(carol.id, project.id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        acl.effective_task_role(carol.id, task.id).await.unwrap(),
        None
    );
    assert!(
        repo.get_user_task_plan(carol.id, task.id)
            .await
            .unwrap()
            .is_none()
    );

    // Bob fell back to his direct Viewer role; Alice and Dave still have their plans intact!
    assert_eq!(
        acl.effective_project_role(bob.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Viewer)
    );
    assert!(
        repo.get_user_task_plan(alice.id, task.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        repo.get_user_task_plan(dave.id, task.id)
            .await
            .unwrap()
            .is_some()
    );

    // Carol's authorized scopes no longer contain the moved-out project.
    let carol_scopes_after = acl.resolve_authorized_scopes(carol.id).await.unwrap();
    assert!(carol_scopes_after.contains(&area_scope_key(area_a.id)));
    assert!(!carol_scopes_after.contains(&project_scope_key(project.id)));

    // Also test moving a project from Area A -> Area B (overlap member kept, A-only member revoked).
    let area_b = create_area(&repo, alice.id, "Team Beta").await;
    grant_direct(
        &repo,
        ShareScope::Area(area_b.id),
        alice.id,
        ShareRole::Owner,
        alice.id,
    )
    .await;
    grant_direct(
        &repo,
        ShareScope::Area(area_b.id),
        bob.id,
        ShareRole::Viewer,
        alice.id,
    )
    .await;

    let mut project2 = create_project(&repo, alice.id, Some(area_a.id), "Migration").await;
    let task2 = create_task(
        &repo,
        alice.id,
        alice.id,
        Some(TaskParent::Project {
            project_id: project2.id,
            heading_id: None,
        }),
        "Cutover",
    )
    .await;
    svc.upsert_personal_task_plan(bob.id, &make_plan(bob.id, task2.id, false, "a"))
        .await
        .unwrap();
    svc.upsert_personal_task_plan(carol.id, &make_plan(carol.id, task2.id, true, "b"))
        .await
        .unwrap();

    project2.area_id = Some(area_b.id);
    repo.upsert_project(alice.id, &project2).await.unwrap();
    let move_ab_revoked = svc
        .handle_project_area_change(project2.id, Some(area_a.id), Some(area_b.id))
        .await
        .unwrap();

    // Carol and Dave were only in Area A; Bob is also in Area B so Bob is NOT revoked!
    let revoked_users: Vec<UserId> = move_ab_revoked.iter().map(|e| e.user_id).collect();
    assert!(revoked_users.contains(&carol.id));
    assert!(revoked_users.contains(&dave.id));
    assert!(!revoked_users.contains(&bob.id));
    assert!(!revoked_users.contains(&alice.id));
    assert_eq!(
        acl.effective_project_role(bob.id, project2.id)
            .await
            .unwrap(),
        Some(ShareRole::Viewer)
    );
    assert!(
        repo.get_user_task_plan(bob.id, task2.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        repo.get_user_task_plan(carol.id, task2.id)
            .await
            .unwrap()
            .is_none()
    );
}

// ============================================================================
// 3. Last-Owner Invariant & Second-Owner Succession
// ============================================================================

#[tokio::test]
async fn last_owner_invariant_and_second_owner_succession() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));
    let acl = svc.acl();

    let alice = create_user(&repo, "alice").await;
    let bob = create_user(&repo, "bob").await;

    let project = create_project(&repo, alice.id, None, "Core Platform").await;
    let pid = project.id.as_uuid();

    // Invite Bob as Editor via direct email invite.
    let res = svc
        .create_invite(
            alice.id,
            ResourceType::Project,
            pid,
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(bob.email.to_uppercase()), // case-insensitive
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await
        .unwrap();
    assert!(
        matches!(res, CreateInviteResult::DirectGrant { grant } if grant.role == ShareRole::Editor)
    );

    // Alice is the ONLY Owner: cannot demote herself.
    let err = svc
        .change_member_role(
            alice.id,
            ResourceType::Project,
            pid,
            alice.id,
            ShareRole::Editor,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::LastOwnerViolation));

    // Alice cannot self-leave while she is the last Owner.
    let err = svc
        .remove_member_or_leave(alice.id, ResourceType::Project, pid, alice.id)
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::LastOwnerViolation));

    // Promote Bob to a second Owner.
    let promoted = svc
        .change_member_role(
            alice.id,
            ResourceType::Project,
            pid,
            bob.id,
            ShareRole::Owner,
        )
        .await
        .unwrap();
    assert_eq!(promoted.role, ShareRole::Owner);

    // Now Alice CAN demote herself to Editor (Bob remains Owner).
    let demoted = svc
        .change_member_role(
            alice.id,
            ResourceType::Project,
            pid,
            alice.id,
            ShareRole::Editor,
        )
        .await
        .unwrap();
    assert_eq!(demoted.role, ShareRole::Editor);
    assert_eq!(
        acl.effective_project_role(alice.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Editor)
    );

    // Promote Alice back to Owner, then have Alice self-leave!
    svc.change_member_role(
        bob.id,
        ResourceType::Project,
        pid,
        alice.id,
        ShareRole::Owner,
    )
    .await
    .unwrap();
    let leave_evts = svc
        .remove_member_or_leave(alice.id, ResourceType::Project, pid, alice.id)
        .await
        .unwrap();
    assert_eq!(
        leave_evts,
        vec![ScopeRevokedEvent {
            user_id: alice.id,
            resource_type: ResourceType::Project,
            resource_id: pid,
        }]
    );
    assert_eq!(
        acl.effective_project_role(alice.id, project.id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        acl.effective_project_role(bob.id, project.id)
            .await
            .unwrap(),
        Some(ShareRole::Owner)
    );

    // Now Bob is the last remaining Owner -> cannot leave or demote himself.
    let err = svc
        .remove_member_or_leave(bob.id, ResourceType::Project, pid, bob.id)
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::LastOwnerViolation));
}

// ============================================================================
// 4. Invite Lifecycle: Hashing, Expiry, Max Uses, Revocation, Never-Downgrade
// ============================================================================

#[tokio::test]
async fn invite_lifecycle_expiry_max_uses_revocation_and_never_downgrade() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));

    let owner = create_user(&repo, "owner").await;
    let u1 = create_user(&repo, "u1").await;
    let u2 = create_user(&repo, "u2").await;
    let u3 = create_user(&repo, "u3").await;

    let area = create_area(&repo, owner.id, "Engineering").await;
    let aid = area.id.as_uuid();
    let t0 = ts(1_700_000_000_000);

    // Non-owner cannot create invites.
    let err = svc
        .create_invite_at(
            u1.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::Forbidden(_)));

    // Create a 2-use invite expiring in 60 seconds.
    let created = svc
        .create_invite_at(
            owner.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Editor,
                email: None,
                username: None,
                max_uses: Some(2),
                expires_in_secs: Some(60),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap();

    let (invite, plaintext_token) = match created {
        CreateInviteResult::TokenInvite { invite, token } => (invite, token),
        CreateInviteResult::DirectGrant { .. } => panic!("expected token invite"),
    };

    // SHA-256 hash stored, NOT plaintext token.
    assert_ne!(invite.token_hash, plaintext_token);
    assert_eq!(invite.token_hash, hash_invite_token(&plaintext_token));

    // Invalid token rejected.
    let err = svc
        .accept_invite_at(
            u1.id,
            "od_inv_invalid_token_xyz",
            ts(t0.as_millis() + 1_000),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::NotFound(_)));

    // 1st accept succeeds (u1 -> Editor).
    let g1 = svc
        .accept_invite_at(u1.id, &plaintext_token, ts(t0.as_millis() + 1_000))
        .await
        .unwrap();
    assert_eq!(g1.role, ShareRole::Editor);

    // 2nd accept succeeds (u2 -> Editor).
    let g2 = svc
        .accept_invite_at(u2.id, &plaintext_token, ts(t0.as_millis() + 2_000))
        .await
        .unwrap();
    assert_eq!(g2.role, ShareRole::Editor);

    // 3rd accept fails because max_uses (2) is exhausted!
    let err = svc
        .accept_invite_at(u3.id, &plaintext_token, ts(t0.as_millis() + 3_000))
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::InviteInvalid(_)));

    // Create a Viewer invite with expiry of 10 seconds to test expiry AND never-downgrade.
    let created_viewer = svc
        .create_invite_at(
            owner.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(5),
                expires_in_secs: Some(10),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap();
    let (_, viewer_token) = match created_viewer {
        CreateInviteResult::TokenInvite { invite, token } => (invite, token),
        _ => panic!("expected token invite"),
    };

    // u1 is already Editor; accepting a Viewer invite MUST NOT downgrade u1!
    let preserved = svc
        .accept_invite_at(u1.id, &viewer_token, ts(t0.as_millis() + 5_000))
        .await
        .unwrap();
    assert_eq!(preserved.role, ShareRole::Editor);
    assert_eq!(
        svc.acl().effective_area_role(u1.id, area.id).await.unwrap(),
        Some(ShareRole::Editor)
    );

    // After expiry (t0 + 11s > t0 + 10s), invite is rejected!
    let err = svc
        .accept_invite_at(u3.id, &viewer_token, ts(t0.as_millis() + 11_000))
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::InviteInvalid(_)));

    // Revoked invite is rejected.
    let created_rev = svc
        .create_invite_at(
            owner.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(5),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap();
    let (rev_inv, rev_token) = match created_rev {
        CreateInviteResult::TokenInvite { invite, token } => (invite, token),
        _ => panic!("expected token invite"),
    };
    assert!(
        svc.revoke_invite(owner.id, ResourceType::Area, aid, rev_inv.id)
            .await
            .unwrap()
    );
    let err = svc
        .accept_invite_at(u3.id, &rev_token, ts(t0.as_millis() + 1_000))
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::InviteInvalid(_)));
}

// ============================================================================
// 5. Assignee Validation & Personal Today Overlay (`UserTaskPlan`) Isolation
// ============================================================================

#[tokio::test]
async fn assignee_validation_and_user_task_plan_isolation() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));
    let acl = svc.acl();

    let owner = create_user(&repo, "owner").await;
    let editor = create_user(&repo, "editor").await;
    let viewer = create_user(&repo, "viewer").await;
    let outsider = create_user(&repo, "outsider").await;

    let area = create_area(&repo, owner.id, "Operations").await;
    grant_direct(
        &repo,
        ShareScope::Area(area.id),
        owner.id,
        ShareRole::Owner,
        owner.id,
    )
    .await;
    grant_direct(
        &repo,
        ShareScope::Area(area.id),
        editor.id,
        ShareRole::Editor,
        owner.id,
    )
    .await;
    grant_direct(
        &repo,
        ShareScope::Area(area.id),
        viewer.id,
        ShareRole::Viewer,
        owner.id,
    )
    .await;

    let project = create_project(&repo, owner.id, Some(area.id), "On-Call").await;
    let shared_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Project {
            project_id: project.id,
            heading_id: None,
        }),
        "Rotate certificates",
    )
    .await;
    let personal_task = create_task(&repo, owner.id, owner.id, None, "Buy groceries").await;

    // Valid assignees: Owner, Editor, AND Viewer (inherited from Area).
    for valid_uid in [owner.id, editor.id, viewer.id] {
        acl.validate_assignee(
            AssigneeResource::Project {
                project_id: project.id,
            },
            valid_uid,
        )
        .await
        .unwrap();
        acl.validate_task_assignee(shared_task.id, valid_uid)
            .await
            .unwrap();
    }

    // Non-member rejected as assignee.
    let err = acl
        .validate_task_assignee(shared_task.id, outsider.id)
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::InvalidAssignee { user_id } if user_id == outsider.id));

    // Personal Inbox task: only owner is valid assignee.
    acl.validate_task_assignee(personal_task.id, owner.id)
        .await
        .unwrap();
    let err = acl
        .validate_task_assignee(personal_task.id, editor.id)
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::InvalidAssignee { user_id } if user_id == editor.id));

    // --- UserTaskPlan Isolation ---
    // Viewer CANNOT write shared task fields, CAN write their own personal Today/Evening plan!
    assert!(
        !acl.can_write_shared(viewer.id, EntityRef::Task(shared_task.id))
            .await
            .unwrap()
    );
    assert!(
        acl.can_write_personal_plan(viewer.id, shared_task.id)
            .await
            .unwrap()
    );

    let owner_plan = make_plan(owner.id, shared_task.id, false, "0001");
    let viewer_plan = make_plan(viewer.id, shared_task.id, true, "0009");

    svc.upsert_personal_task_plan(owner.id, &owner_plan)
        .await
        .unwrap();
    svc.upsert_personal_task_plan(viewer.id, &viewer_plan)
        .await
        .unwrap();

    // Each user sees only their own plan (independent evening_intent and today_order).
    let read_owner = svc
        .get_personal_task_plan(owner.id, owner.id, shared_task.id)
        .await
        .unwrap()
        .unwrap();
    let read_viewer = svc
        .get_personal_task_plan(viewer.id, viewer.id, shared_task.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!read_owner.evening_intent);
    assert!(read_viewer.evening_intent);

    // Owner CANNOT read, overwrite, or delete Viewer's personal plan!
    assert!(matches!(
        svc.get_personal_task_plan(owner.id, viewer.id, shared_task.id)
            .await,
        Err(ShareError::Forbidden(_))
    ));
    assert!(matches!(
        svc.upsert_personal_task_plan(owner.id, &viewer_plan).await,
        Err(ShareError::Forbidden(_))
    ));
    assert!(matches!(
        svc.delete_personal_task_plan(owner.id, viewer.id, shared_task.id)
            .await,
        Err(ShareError::Forbidden(_))
    ));

    // Viewer CANNOT read or overwrite Owner's personal plan!
    assert!(matches!(
        svc.get_personal_task_plan(viewer.id, owner.id, shared_task.id)
            .await,
        Err(ShareError::Forbidden(_))
    ));
    assert!(matches!(
        svc.upsert_personal_task_plan(viewer.id, &owner_plan).await,
        Err(ShareError::Forbidden(_))
    ));

    // Outsider CANNOT write their own plan on the shared task.
    let outsider_plan = make_plan(outsider.id, shared_task.id, false, "0002");
    assert!(matches!(
        svc.upsert_personal_task_plan(outsider.id, &outsider_plan)
            .await,
        Err(ShareError::Forbidden(_))
    ));

    // Removing Viewer from Area immediately purges Viewer's UserTaskPlan while keeping Owner's!
    svc.remove_member_or_leave(owner.id, ResourceType::Area, area.id.as_uuid(), viewer.id)
        .await
        .unwrap();
    assert!(
        repo.get_user_task_plan(viewer.id, shared_task.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.get_user_task_plan(owner.id, shared_task.id)
            .await
            .unwrap()
            .is_some()
    );
}

// ============================================================================
// 6. Trash Notification, Attribution Stamping, & Trait Object Compatibility
// ============================================================================

#[tokio::test]
async fn trash_notification_attribution_and_dyn_repository() {
    let repo: Arc<dyn Repository> = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));

    let owner = User {
        id: UserId::new(),
        email: "owner-dyn@example.com".to_string(),
        username: "owner_dyn".to_string(),
        display_name: "Owner".to_string(),
        password_hash: None,
        role: UserRole::Member,
        disabled_at: None,
        created_at: ts(100),
        updated_at: ts(100),
    };
    let editor = User {
        id: UserId::new(),
        email: "editor-dyn@example.com".to_string(),
        username: "editor_dyn".to_string(),
        display_name: "Editor".to_string(),
        password_hash: None,
        role: UserRole::Member,
        disabled_at: None,
        created_at: ts(100),
        updated_at: ts(100),
    };
    repo.create_user(&owner).await.unwrap();
    repo.create_user(&editor).await.unwrap();

    let mut area = Area {
        id: AreaId::new(),
        name: "Product".to_string(),
        tag_ids: Vec::new(),
        created_by: owner.id,
        updated_by: owner.id,
        created_at: ts(100),
        updated_at: ts(100),
    };
    stamp_area_attribution(&mut area, editor.id, ts(200), false);
    assert_eq!(area.created_by, owner.id);
    assert_eq!(area.updated_by, editor.id);
    repo.upsert_area(owner.id, &area).await.unwrap();

    let mut project = Project {
        id: ProjectId::new(),
        title: "v2.0".to_string(),
        notes: String::new(),
        area_id: Some(area.id),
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
    stamp_project_attribution(&mut project, owner.id, ts(150), true);
    assert_eq!(project.created_by, owner.id);
    assert_eq!(project.created_at, ts(150));
    repo.upsert_project(owner.id, &project).await.unwrap();

    svc.create_invite(
        owner.id,
        ResourceType::Area,
        area.id.as_uuid(),
        CreateInviteInput {
            role: ShareRole::Editor,
            email: None,
            username: Some(editor.username.clone()),
            max_uses: None,
            expires_in_secs: None,
            expires_at: None,
        },
    )
    .await
    .unwrap();

    // Editor cannot trash shared project.
    let err = svc
        .notify_shared_resource_trashed(editor.id, ResourceType::Project, project.id.as_uuid())
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::Forbidden(_)));

    // Owner CAN trash shared project; emits notification for editor.
    let trashed = svc
        .notify_shared_resource_trashed(owner.id, ResourceType::Project, project.id.as_uuid())
        .await
        .unwrap();
    assert_eq!(trashed.actor_id, owner.id);
    assert_eq!(trashed.notified_user_ids, vec![editor.id]);
    assert_eq!(trashed.scope_key, project_scope_key(project.id));

    // Task attribution stamping lifecycle.
    let mut task = Task {
        id: TaskId::new(),
        title: "Write release notes".to_string(),
        notes: String::new(),
        processing: ProcessingState::Processed,
        parent: Some(TaskParent::Project {
            project_id: project.id,
            heading_id: None,
        }),
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: UserId::new(),
        updated_by: UserId::new(),
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: ts(0),
        updated_at: ts(0),
    };
    stamp_attribution(&mut task, owner.id, ts(1_000), AttributionAction::Create);
    assert_eq!(task.created_by, owner.id);
    assert_eq!(task.updated_by, owner.id);
    assert_eq!(task.completed_by, None);

    stamp_attribution(&mut task, editor.id, ts(2_000), AttributionAction::Update);
    assert_eq!(task.created_by, owner.id);
    assert_eq!(task.updated_by, editor.id);

    stamp_attribution(&mut task, editor.id, ts(3_000), AttributionAction::Complete);
    assert_eq!(task.lifecycle, LifecycleState::Completed { at: ts(3_000) });
    assert_eq!(task.completed_by, Some(editor.id));
    assert_eq!(task.updated_by, editor.id);

    stamp_attribution(&mut task, owner.id, ts(4_000), AttributionAction::Reopen);
    assert_eq!(task.lifecycle, LifecycleState::Open);
    assert_eq!(task.completed_by, None);
    assert_eq!(task.updated_by, owner.id);

    // Ensure AclService<dyn Repository> also compiles and resolves scopes.
    let dyn_acl = AclService::new(Arc::clone(&repo));
    let scopes = dyn_acl.resolve_authorized_scopes(editor.id).await.unwrap();
    assert!(scopes.contains(&area_scope_key(area.id)));
    assert!(scopes.contains(&project_scope_key(project.id)));
}

// ============================================================================
// 7. Axum 0.8 HTTP Route Tests (`tower::ServiceExt::oneshot`)
// ============================================================================

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    actor: Option<UserId>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(json_body) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&json_body).unwrap())
    } else {
        Body::empty()
    };
    let mut req = builder.body(req_body).unwrap();
    if let Some(user_id) = actor {
        req.extensions_mut().insert(SharingActor { user_id });
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, parsed)
}

#[tokio::test]
async fn axum_sharing_routes_end_to_end() {
    let repo = setup_repo().await;
    let svc = Arc::new(SharingService::new(Arc::clone(&repo)));
    let app = sharing_router(Arc::clone(&svc));

    let owner = create_user(&repo, "http_owner").await;
    let bob = create_user(&repo, "http_bob").await;
    let outsider = create_user(&repo, "http_outsider").await;

    let project = create_project(&repo, owner.id, None, "HTTP Shared Project").await;
    let pid = project.id.as_uuid();

    // 1. Missing SharingActor extension -> 401 Unauthorized.
    let (status, body) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{pid}/members"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthenticated");

    // 2. Non-member listing members -> 403 Forbidden.
    let (status, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{pid}/members"),
        Some(outsider.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 3. Invalid resource_type -> 400 Bad Request.
    let (status, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/task/{pid}/members"),
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 4. Owner creates a 1-use token invite -> 201 Created.
    let (status, invite_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/project/{pid}/invites"),
        Some(owner.id),
        Some(json!({
            "role": "editor",
            "max_uses": 1,
            "expires_in_secs": 3600
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(invite_resp["kind"], "token_invite");
    let token = invite_resp["token"].as_str().unwrap().to_string();

    // 5. Bob accepts the invite -> 200 OK.
    let (status, accept_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/invites/{token}/accept"),
        Some(bob.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accept_resp["grant"]["role"], "editor");

    // 6. Reusing exhausted 1-use token -> 409 Conflict.
    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/invites/{token}/accept"),
        Some(outsider.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 7. Bob (Editor) can list members -> 200 OK (2 members).
    let (status, list_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{pid}/members"),
        Some(bob.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_resp["members"].as_array().unwrap().len(), 2);

    // 8. Bob (Editor) cannot create invites or change roles -> 403 Forbidden.
    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/project/{pid}/invites"),
        Some(bob.id),
        Some(json!({ "role": "viewer", "email": outsider.email })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/shares/project/{pid}/members/{}", owner.id),
        Some(bob.id),
        Some(json!({ "role": "viewer" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 9. Owner cannot demote last Owner -> 409 Conflict.
    let (status, err_resp) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/shares/project/{pid}/members/{}", owner.id),
        Some(owner.id),
        Some(json!({ "role": "editor" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err_resp["error"]["code"], "last_owner_violation");

    // 10. Owner changes Bob from Editor -> Viewer -> 200 OK.
    let (status, patch_resp) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/shares/project/{pid}/members/{}", bob.id),
        Some(owner.id),
        Some(json!({ "role": "viewer" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patch_resp["grant"]["role"], "viewer");

    // 10b. Viewer cannot remove Owner -> 403 Forbidden; Owner cannot remove last Owner -> 409 Conflict.
    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/project/{pid}/members/{}", owner.id),
        Some(bob.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/project/{pid}/members/{}", owner.id),
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 11. Bob self-leaves -> 200 OK with ScopeRevokedEvent list.
    let (status, del_resp) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/project/{pid}/members/{}", bob.id),
        Some(bob.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revoked_arr = del_resp["revoked"].as_array().unwrap();
    assert_eq!(revoked_arr.len(), 1);
    assert_eq!(revoked_arr[0]["user_id"], bob.id.to_string());
    assert_eq!(revoked_arr[0]["resource_type"], "project");
    assert_eq!(revoked_arr[0]["resource_id"], pid.to_string());

    // 12. Bob can no longer list members -> 403 Forbidden.
    let (status, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{pid}/members"),
        Some(bob.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// ============================================================================
// 8. Regression Tests for Review Findings
// ============================================================================

#[tokio::test]
async fn resolve_authorized_scopes_includes_projects_owned_by_former_area_member() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));
    let acl = svc.acl();

    let owner = create_user(&repo, "area_owner").await;
    let former_member = create_user(&repo, "former_editor").await;
    let new_member = create_user(&repo, "new_viewer").await;

    let area = create_area(&repo, owner.id, "Shared Ops").await;
    let area_scope = ShareScope::Area(area.id);
    grant_direct(&repo, area_scope, owner.id, ShareRole::Owner, owner.id).await;
    grant_direct(
        &repo,
        area_scope,
        former_member.id,
        ShareRole::Editor,
        owner.id,
    )
    .await;

    // Former member creates a project inside the shared Area (DB `owner_id = former_member`).
    let project = create_project(&repo, former_member.id, Some(area.id), "Runbooks").await;

    // Former member leaves the Area; project stays in the Area.
    svc.remove_member_or_leave(
        former_member.id,
        ResourceType::Area,
        area.id.as_uuid(),
        former_member.id,
    )
    .await
    .unwrap();

    // New member joins the Area later.
    grant_direct(
        &repo,
        area_scope,
        new_member.id,
        ShareRole::Viewer,
        owner.id,
    )
    .await;

    // Both the remaining Owner AND the new Viewer MUST discover `project:{id}` in authorized scopes!
    let owner_scopes = acl.resolve_authorized_scopes(owner.id).await.unwrap();
    let new_member_scopes = acl.resolve_authorized_scopes(new_member.id).await.unwrap();
    assert!(owner_scopes.contains(&project_scope_key(project.id)));
    assert!(new_member_scopes.contains(&project_scope_key(project.id)));
}

#[tokio::test]
async fn area_removal_preserves_plans_and_scopes_for_directly_accessible_child_projects() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));

    let owner = create_user(&repo, "owner").await;
    let bob = create_user(&repo, "bob").await;

    let area = create_area(&repo, owner.id, "Product").await;
    let area_scope = ShareScope::Area(area.id);
    grant_direct(&repo, area_scope, owner.id, ShareRole::Owner, owner.id).await;
    grant_direct(&repo, area_scope, bob.id, ShareRole::Editor, owner.id).await;

    // 1) Task directly inside Area (Bob loses access on Area removal).
    let area_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Area(area.id)),
        "Area-level task",
    )
    .await;
    // 2) Child project accessible ONLY via Area (Bob loses access on Area removal).
    let inherited_proj = create_project(&repo, owner.id, Some(area.id), "Inherited Only").await;
    let inherited_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Project {
            project_id: inherited_proj.id,
            heading_id: None,
        }),
        "Inherited project task",
    )
    .await;
    // 3) Child project where Bob ALSO has a direct Project ShareGrant (Bob keeps access!).
    let direct_proj = create_project(&repo, owner.id, Some(area.id), "Direct Shared Child").await;
    grant_direct(
        &repo,
        ShareScope::Project(direct_proj.id),
        bob.id,
        ShareRole::Viewer,
        owner.id,
    )
    .await;
    let direct_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Project {
            project_id: direct_proj.id,
            heading_id: None,
        }),
        "Direct shared project task",
    )
    .await;
    // 4) Child project created/owned by Bob (`created_by == bob`, Bob keeps access!).
    let owned_child_proj = create_project(&repo, bob.id, Some(area.id), "Bob Owned Child").await;
    let owned_child_task = create_task(
        &repo,
        bob.id,
        bob.id,
        Some(TaskParent::Project {
            project_id: owned_child_proj.id,
            heading_id: None,
        }),
        "Bob owned project task",
    )
    .await;

    for t in [
        area_task.id,
        inherited_task.id,
        direct_task.id,
        owned_child_task.id,
    ] {
        svc.upsert_personal_task_plan(bob.id, &make_plan(bob.id, t, true, "0001"))
            .await
            .unwrap();
    }

    // Remove Bob from the Area.
    let revoked = svc
        .remove_member_or_leave(owner.id, ResourceType::Area, area.id.as_uuid(), bob.id)
        .await
        .unwrap();

    // Revoked scopes MUST include Area and inherited_proj, and MUST NOT include direct_proj or owned_child_proj!
    assert!(revoked.contains(&ScopeRevokedEvent {
        user_id: bob.id,
        resource_type: ResourceType::Area,
        resource_id: area.id.as_uuid(),
    }));
    assert!(revoked.contains(&ScopeRevokedEvent {
        user_id: bob.id,
        resource_type: ResourceType::Project,
        resource_id: inherited_proj.id.as_uuid(),
    }));
    assert!(
        !revoked
            .iter()
            .any(|e| e.resource_id == direct_proj.id.as_uuid())
    );
    assert!(
        !revoked
            .iter()
            .any(|e| e.resource_id == owned_child_proj.id.as_uuid())
    );

    // Plans on lost tasks are purged; plans on directly-accessible child projects are preserved!
    assert!(
        repo.get_user_task_plan(bob.id, area_task.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.get_user_task_plan(bob.id, inherited_task.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.get_user_task_plan(bob.id, direct_task.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        repo.get_user_task_plan(bob.id, owned_child_task.id)
            .await
            .unwrap()
            .is_some()
    );

    // Conversely, removing a direct Project share while Area access remains emits NO revocation and keeps plans!
    let carol = create_user(&repo, "carol").await;
    grant_direct(&repo, area_scope, carol.id, ShareRole::Editor, owner.id).await;
    grant_direct(
        &repo,
        ShareScope::Project(direct_proj.id),
        carol.id,
        ShareRole::Viewer,
        owner.id,
    )
    .await;
    svc.upsert_personal_task_plan(
        carol.id,
        &make_plan(carol.id, direct_task.id, false, "0002"),
    )
    .await
    .unwrap();

    let carol_revoked = svc
        .remove_member_or_leave(
            owner.id,
            ResourceType::Project,
            direct_proj.id.as_uuid(),
            carol.id,
        )
        .await
        .unwrap();
    assert!(carol_revoked.is_empty());
    assert!(
        repo.get_user_task_plan(carol.id, direct_task.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn owner_accepting_viewer_invite_never_downgrades_or_consumes_use() {
    let repo = setup_repo().await;
    let svc = SharingService::new(Arc::clone(&repo));

    let owner = create_user(&repo, "sole_owner").await;
    let project = create_project(&repo, owner.id, None, "Sole Owner Project").await;
    let pid = project.id.as_uuid();
    let t0 = ts(1_700_000_000_000);

    // Create a 1-use Viewer invite.
    let created = svc
        .create_invite_at(
            owner.id,
            ResourceType::Project,
            pid,
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(60),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap();
    let (invite, token) = match created {
        CreateInviteResult::TokenInvite { invite, token } => (invite, token),
        _ => panic!("expected token invite"),
    };

    let before_grant = repo
        .get_share(ShareScope::Project(project.id), owner.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before_grant.role, ShareRole::Owner);

    // Sole Owner accepts the Viewer invite: role remains Owner, row untouched, use_count unconsumed!
    let returned = svc
        .accept_invite_at(owner.id, &token, ts(t0.as_millis() + 1_000))
        .await
        .unwrap();
    assert_eq!(returned, before_grant);

    let after_grant = repo
        .get_share(ShareScope::Project(project.id), owner.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_grant, before_grant);

    let stored_invite = repo
        .get_share_invite_by_token_hash(&invite.token_hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored_invite.use_count, 0);

    // Invite validity is STILL enforced for Owner (expired invite rejected!).
    let expired_err = svc
        .accept_invite_at(owner.id, &token, ts(t0.as_millis() + 61_000))
        .await
        .unwrap_err();
    assert!(matches!(expired_err, ShareError::InviteInvalid(_)));
}

// ============================================================================
// 9. QA Edge-Case Coverage (Direct Invites, Self-Leave, Revoked Tokens, Guards)
// ============================================================================

#[tokio::test]
async fn direct_invite_email_username_validation_and_role_preservation() {
    let repo = setup_repo().await;
    let svc = Arc::new(SharingService::new(Arc::clone(&repo)));
    let app = sharing_router(Arc::clone(&svc));

    let owner = create_user(&repo, "qa_owner").await;
    let by_email = create_user(&repo, "qa_email").await;
    let by_username = create_user(&repo, "qa_uname").await;
    let mut disabled = create_user(&repo, "qa_disabled").await;
    disabled.disabled_at = Some(ts(1_700_000_000_500));
    repo.update_user(&disabled).await.unwrap();

    let area = create_area(&repo, owner.id, "QA Direct Invite Area").await;
    let aid = area.id.as_uuid();
    let invites_uri = format!("/api/v1/shares/area/{aid}/invites");

    // 1. Direct invite by email (mixed case + surrounding whitespace) -> 201 Created.
    let (status, resp) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "editor",
            "email": format!("  {}  ", by_email.email.to_uppercase())
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(resp["kind"], "direct_grant");
    assert_eq!(resp["grant"]["user_id"], by_email.id.to_string());
    assert_eq!(resp["grant"]["role"], "editor");

    // 2. Direct invite by username (surrounding whitespace) -> 201 Created.
    let (status, resp) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "viewer",
            "username": format!("  {}  ", by_username.username)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(resp["kind"], "direct_grant");
    assert_eq!(resp["grant"]["user_id"], by_username.id.to_string());
    assert_eq!(resp["grant"]["role"], "viewer");

    // 3. Direct invite MUST NOT downgrade existing Editor or Owner.
    let (status, resp) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "viewer",
            "email": by_email.email
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(resp["grant"]["role"], "editor");

    let (status, resp) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "viewer",
            "username": owner.username
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(resp["grant"]["role"], "owner");

    // 4. Direct invite upgrades Viewer -> Editor.
    let (status, resp) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "editor",
            "username": by_username.username
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(resp["grant"]["role"], "editor");

    // 5. Validation failures: both email+username, blank inputs, unknown user, disabled user.
    let (status, err) = send_json(
        &app,
        Method::POST,
        &invites_uri,
        Some(owner.id),
        Some(json!({
            "role": "viewer",
            "email": by_email.email,
            "username": by_username.username
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"]["code"], "bad_request");

    for payload in [
        json!({ "role": "viewer", "email": "   " }),
        json!({ "role": "viewer", "username": "   " }),
        json!({ "role": "viewer", "email": disabled.email }),
        json!({ "role": "viewer", "max_uses": 0 }),
        json!({ "role": "viewer", "expires_in_secs": 0 }),
    ] {
        let (status, err) = send_json(
            &app,
            Method::POST,
            &invites_uri,
            Some(owner.id),
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(err["error"]["code"], "bad_request");
    }

    for payload in [
        json!({ "role": "viewer", "email": "missing@example.com" }),
        json!({ "role": "viewer", "username": "missing_user" }),
    ] {
        let (status, err) = send_json(
            &app,
            Method::POST,
            &invites_uri,
            Some(owner.id),
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(err["error"]["code"], "not_found");
    }

    // 6. Explicit past/equal expires_at rejected at service layer.
    let t0 = ts(1_700_000_000_000);
    let err = svc
        .create_invite_at(
            owner.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: None,
                expires_at: Some(t0),
            },
            t0,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ShareError::BadRequest(_)));

    // 7. Token invite upgrades existing Viewer -> Editor and consumes 1 use.
    let viewer = create_user(&repo, "qa_upgrade_viewer").await;
    grant_direct(
        &repo,
        ShareScope::Area(area.id),
        viewer.id,
        ShareRole::Viewer,
        owner.id,
    )
    .await;
    let created = svc
        .create_invite_at(
            owner.id,
            ResourceType::Area,
            aid,
            CreateInviteInput {
                role: ShareRole::Editor,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(60),
                expires_at: None,
            },
            t0,
        )
        .await
        .unwrap();
    let (inv, token) = match created {
        CreateInviteResult::TokenInvite { invite, token } => (invite, token),
        CreateInviteResult::DirectGrant { .. } => panic!("expected token invite"),
    };
    let upgraded = svc
        .accept_invite_at(viewer.id, &token, ts(t0.as_millis() + 1_000))
        .await
        .unwrap();
    assert_eq!(upgraded.role, ShareRole::Editor);
    let stored = repo
        .get_share_invite_by_token_hash(&inv.token_hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.use_count, 1);
}

#[tokio::test]
async fn http_edge_cases_self_leave_revoked_token_and_non_member_guards() {
    let repo = setup_repo().await;
    let svc = Arc::new(SharingService::new(Arc::clone(&repo)));
    let app = sharing_router(Arc::clone(&svc));

    let owner = create_user(&repo, "edge_owner").await;
    let editor = create_user(&repo, "edge_editor").await;
    let viewer = create_user(&repo, "edge_viewer").await;
    let outsider = create_user(&repo, "edge_outsider").await;

    let area = create_area(&repo, owner.id, "Edge Ops").await;
    let other_area = create_area(&repo, owner.id, "Other Ops").await;
    let child_project = create_project(&repo, owner.id, Some(area.id), "Child Initiative").await;
    let child_task = create_task(
        &repo,
        owner.id,
        owner.id,
        Some(TaskParent::Project {
            project_id: child_project.id,
            heading_id: None,
        }),
        "Audit permissions",
    )
    .await;

    let aid = area.id.as_uuid();
    let pid = child_project.id.as_uuid();

    // Seed editor (by email) and viewer (by username) via HTTP.
    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/area/{aid}/invites"),
        Some(owner.id),
        Some(json!({ "role": "editor", "email": editor.email })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/area/{aid}/invites"),
        Some(owner.id),
        Some(json!({ "role": "viewer", "username": viewer.username })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Editor and Viewer create personal Today plans on the inherited child task.
    svc.upsert_personal_task_plan(
        editor.id,
        &make_plan(editor.id, child_task.id, false, "0001"),
    )
    .await
    .unwrap();
    svc.upsert_personal_task_plan(
        viewer.id,
        &make_plan(viewer.id, child_task.id, true, "0002"),
    )
    .await
    .unwrap();

    // Non-member calling GET /members and DELETE /members (both self and another member) -> 403.
    let (status, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/area/{aid}/members"),
        Some(outsider.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", outsider.id),
        Some(outsider.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", viewer.id),
        Some(outsider.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Viewer can list Area members and Child Project members (showing inherited_from_area).
    let (status, area_members) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/area/{aid}/members"),
        Some(viewer.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(area_members["members"].as_array().unwrap().len(), 3);

    let (status, proj_members) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{pid}/members"),
        Some(viewer.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let viewer_entry = proj_members["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user_id"] == viewer.id.to_string())
        .expect("viewer inherited on child project");
    assert_eq!(viewer_entry["inherited_from_area"], aid.to_string());

    // Editor cannot remove Viewer -> 403; Sole Owner cannot self-leave Area -> 409.
    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", viewer.id),
        Some(editor.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, err) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", owner.id),
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "last_owner_violation");

    // Editor self-leaves Area -> 200 OK, revokes both Area and Child Project, purges plan.
    let (status, del_editor) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", editor.id),
        Some(editor.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revoked_ids: Vec<&str> = del_editor["revoked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource_id"].as_str().unwrap())
        .collect();
    assert!(revoked_ids.contains(&aid.to_string().as_str()));
    assert!(revoked_ids.contains(&pid.to_string().as_str()));
    assert!(
        repo.get_user_task_plan(editor.id, child_task.id)
            .await
            .unwrap()
            .is_none()
    );
    let (status, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/area/{aid}/members"),
        Some(editor.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Viewer self-leaves Area -> 200 OK, revokes both Area and Child Project, purges plan.
    let (status, del_viewer) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/{}", viewer.id),
        Some(viewer.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(del_viewer["revoked"].as_array().unwrap().len(), 2);
    assert!(
        repo.get_user_task_plan(viewer.id, child_task.id)
            .await
            .unwrap()
            .is_none()
    );

    // Revoked invite token reuse via HTTP (for both outsider and owner) + cross-resource revoke guard.
    let (status, inv_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/shares/area/{aid}/invites"),
        Some(owner.id),
        Some(json!({ "role": "viewer", "max_uses": 3, "expires_in_secs": 3600 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let invite_id = Uuid::parse_str(inv_resp["invite"]["id"].as_str().unwrap()).unwrap();
    let token = inv_resp["token"].as_str().unwrap().to_string();

    // Non-owner cannot revoke; Owner cannot revoke via a different Area.
    assert!(matches!(
        svc.revoke_invite(outsider.id, ResourceType::Area, aid, invite_id)
            .await,
        Err(ShareError::Forbidden(_))
    ));
    assert!(matches!(
        svc.revoke_invite(
            owner.id,
            ResourceType::Area,
            other_area.id.as_uuid(),
            invite_id
        )
        .await,
        Err(ShareError::NotFound(_))
    ));

    // Owner revokes invite; idempotent second call returns false.
    assert!(
        svc.revoke_invite(owner.id, ResourceType::Area, aid, invite_id)
            .await
            .unwrap()
    );
    assert!(
        !svc.revoke_invite(owner.id, ResourceType::Area, aid, invite_id)
            .await
            .unwrap()
    );

    // Reusing revoked token via HTTP returns 409 Conflict (`invite_invalid`) for outsider AND owner.
    for actor in [outsider.id, owner.id] {
        let (status, err) = send_json(
            &app,
            Method::POST,
            &format!("/api/v1/shares/invites/{token}/accept"),
            Some(actor),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(err["error"]["code"], "invite_invalid");
    }

    // Malformed UUID path parameters -> 400 Bad Request; unknown resource -> 404 Not Found.
    let (status, err) = send_json(
        &app,
        Method::GET,
        "/api/v1/shares/area/not-a-uuid/members",
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"]["code"], "bad_request");

    let (status, err) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/shares/area/{aid}/members/not-a-uuid"),
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"]["code"], "bad_request");

    let missing_id = Uuid::now_v7();
    let (status, err) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/shares/project/{missing_id}/members"),
        Some(owner.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "not_found");
}
