mod common;

use common::{TestServer, WS_TIMEOUT, make_op, make_op_with_type};
use opending_core::{
    ActorType, AreaId, CalendarDate, ChecklistItemId, DomainAction, FieldPatch, HeadingId,
    OrderContext, OrderKey, PlanningBucket, ProcessingState, ProjectId, PurgeTarget, ShareRole,
    TaskId, TaskParent, Timestamp,
};
use opending_server::realtime::LiveDeltaEvent;
use opending_server::sharing::{CreateInviteInput, ResourceType};
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, COOKIE, ORIGIN};
use serde_json::json;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[tokio::test]
async fn viewer_blocked_from_shared_mutations_but_allowed_personal_today_plan() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let viewer = server.register_user("viewer").await;
    let ts = 1_750_100_000_000_i64;

    let project_id = ProjectId::new();
    let heading_id = HeadingId::new();
    let task_id = TaskId::new();
    let checklist_id = ChecklistItemId::new();

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Viewer Guard Project".to_string(),
                        notes: "Owner notes".to_string(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateHeading {
                        heading_id,
                        project_id,
                        title: "Archived Section".to_string(),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 2,
                    3,
                    DomainAction::ArchiveHeading { heading_id },
                ),
                make_op(
                    alice.id,
                    ts + 3,
                    4,
                    DomainAction::CreateTask {
                        task_id,
                        title: "Read-only shared task".to_string(),
                        notes: "Original notes".to_string(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: Some(30),
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 4,
                    5,
                    DomainAction::UpsertChecklistItem {
                        item_id: checklist_id,
                        task_id,
                        text: "Existing step".to_string(),
                        completed: false,
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    let (inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: Some(viewer.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);

    // Viewer attempts shared task title, notes, trash, checklist upsert/toggle/delete, and new task in project.
    let hostile_ops = vec![
        make_op(
            viewer.id,
            ts + 10,
            1,
            DomainAction::UpdateTaskContent {
                task_id,
                title: Some("Hijacked title".to_string()),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
        ),
        make_op(
            viewer.id,
            ts + 11,
            2,
            DomainAction::UpdateTaskContent {
                task_id,
                title: None,
                notes: Some("Hijacked notes".to_string()),
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
        ),
        make_op(viewer.id, ts + 12, 3, DomainAction::TrashTask { task_id }),
        make_op(
            viewer.id,
            ts + 13,
            4,
            DomainAction::UpsertChecklistItem {
                item_id: ChecklistItemId::new(),
                task_id,
                text: "Viewer injected step".to_string(),
                completed: false,
            },
        ),
        make_op(
            viewer.id,
            ts + 14,
            5,
            DomainAction::ToggleChecklistItem {
                item_id: checklist_id,
                completed: true,
            },
        ),
        make_op(
            viewer.id,
            ts + 15,
            6,
            DomainAction::DeleteChecklistItem {
                item_id: checklist_id,
            },
        ),
        make_op(
            viewer.id,
            ts + 16,
            7,
            DomainAction::CreateTask {
                task_id: TaskId::new(),
                title: "Unauthorized viewer task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_op(
            viewer.id,
            ts + 17,
            8,
            DomainAction::UnarchiveHeading { heading_id },
        ),
    ];

    let resp = server.push(&viewer.pat, "viewer-dev", hostile_ops).await;
    assert!(resp.accepted_op_ids.is_empty());
    assert_eq!(resp.rejected.len(), 8);
    assert!(resp.rejected.iter().all(|r| r.code == "permission_denied"));

    // Viewer cannot invite or manage shares.
    let (viewer_inv, _) = server
        .create_invite(
            &viewer.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
        )
        .await;
    assert_eq!(viewer_inv, StatusCode::FORBIDDEN);

    // Viewer CAN schedule the shared task into their own Personal Today plan!
    let today = CalendarDate::new(2026, 11, 28).unwrap();
    let plan_resp = server
        .push(
            &viewer.pat,
            "viewer-dev",
            vec![
                make_op(
                    viewer.id,
                    ts + 20,
                    8,
                    DomainAction::AssignPersonalPlan {
                        user_id: viewer.id,
                        task_id,
                        planning: PlanningBucket::Scheduled(today),
                        evening_intent: true,
                        today_order: FieldPatch::Set(OrderKey::new("m").unwrap()),
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 21,
                    9,
                    DomainAction::ReorderItem {
                        context: OrderContext::PersonalToday(viewer.id),
                        item_id: task_id.as_uuid(),
                        position: OrderKey::new("m").unwrap(),
                    },
                ),
            ],
        )
        .await;
    assert_eq!(plan_resp.accepted_op_ids.len(), 2);
    assert!(plan_resp.rejected.is_empty());

    // Confirm shared task was completely untouched.
    let alice_snap = server.snapshot(&alice.pat).await;
    let task = alice_snap
        .entities
        .tasks
        .iter()
        .find(|t| t.id == task_id)
        .unwrap();
    assert_eq!(task.title, "Read-only shared task");
    assert_eq!(task.notes, "Original notes");
    assert!(task.trashed_at.is_none());
    let heading = alice_snap
        .entities
        .headings
        .iter()
        .find(|h| h.id == heading_id)
        .unwrap();
    assert!(heading.archived_at.is_some());
}

#[tokio::test]
async fn editor_blocked_from_share_admin_and_shared_container_delete() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let editor = server.register_user("editor").await;
    let outsider = server.register_user("outsider").await;
    let ts = 1_750_110_000_000_i64;

    let area_id = AreaId::new();
    let project_id = ProjectId::new();
    let task_id = TaskId::new();

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateArea {
                        area_id,
                        name: "Shared Area".to_string(),
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Shared Project".to_string(),
                        notes: String::new(),
                        area_id: Some(area_id),
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 2,
                    3,
                    DomainAction::CreateTask {
                        task_id,
                        title: "Collaborative task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    // Grant Editor role on both the Area and Project.
    let (area_inv, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Area,
            area_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(editor.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(area_inv, StatusCode::CREATED);

    let (proj_inv, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(editor.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(proj_inv, StatusCode::CREATED);

    // Sanity check: Editor CAN edit shared task content.
    let ok_edit = server
        .push(
            &editor.pat,
            "editor-dev",
            vec![make_op(
                editor.id,
                ts + 10,
                1,
                DomainAction::UpdateTaskContent {
                    task_id,
                    title: Some("Editor updated task".to_string()),
                    notes: None,
                    assignee_id: FieldPatch::Unchanged,
                    source_url: FieldPatch::Unchanged,
                },
            )],
        )
        .await;
    assert_eq!(ok_edit.accepted_op_ids.len(), 1);

    // 1) Editor cannot invite new members to Project or Area.
    let (inv_proj_status, _) = server
        .create_invite(
            &editor.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: Some(outsider.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_proj_status, StatusCode::FORBIDDEN);

    let (inv_area_status, _) = server
        .create_invite(
            &editor.pat,
            ResourceType::Area,
            area_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: Some(outsider.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_area_status, StatusCode::FORBIDDEN);

    // 2) Editor cannot change roles (self-escalation or demoting Owner).
    let (escalate_status, _) = server
        .change_member_role(
            &editor.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            editor.id,
            ShareRole::Owner,
        )
        .await;
    assert_eq!(escalate_status, StatusCode::FORBIDDEN);

    let (demote_status, _) = server
        .change_member_role(
            &editor.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            alice.id,
            ShareRole::Viewer,
        )
        .await;
    assert_eq!(demote_status, StatusCode::FORBIDDEN);

    // 3) Editor cannot remove another member (Owner) from Project or Area.
    let (rm_proj_status, _) = server
        .remove_member(
            &editor.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            alice.id,
        )
        .await;
    assert_eq!(rm_proj_status, StatusCode::FORBIDDEN);

    let (rm_area_status, _) = server
        .remove_member(&editor.pat, ResourceType::Area, area_id.as_uuid(), alice.id)
        .await;
    assert_eq!(rm_area_status, StatusCode::FORBIDDEN);

    // 4) Editor cannot move shared Project out of shared Area OR purge/delete shared Project!
    // Mark project trashed in repo to test PurgeTrashed::Project owner-only guard.
    let mut trashed_proj = server
        .repo
        .get_project(project_id)
        .await
        .unwrap()
        .expect("project exists");
    trashed_proj.trashed_at = Some(Timestamp::from_millis(ts + 15));
    server
        .repo
        .upsert_project(alice.id, &trashed_proj)
        .await
        .unwrap();

    let editor_container_attacks = server
        .push(
            &editor.pat,
            "editor-dev",
            vec![
                make_op(
                    editor.id,
                    ts + 20,
                    2,
                    DomainAction::UpdateProject {
                        project_id,
                        title: None,
                        notes: None,
                        area_id: FieldPatch::Clear,
                        planning: None,
                        deadline: FieldPatch::Unchanged,
                        evening_intent: None,
                    },
                ),
                make_op(
                    editor.id,
                    ts + 21,
                    3,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Project(project_id),
                    },
                ),
            ],
        )
        .await;
    assert!(editor_container_attacks.accepted_op_ids.is_empty());
    assert_eq!(editor_container_attacks.rejected.len(), 2);
    assert!(
        editor_container_attacks
            .rejected
            .iter()
            .all(|r| r.code == "permission_denied")
    );
    assert!(
        server.repo.get_project(project_id).await.unwrap().is_some(),
        "shared project must still exist after Editor purge attempt"
    );
}

#[tokio::test]
async fn revoked_member_cached_op_replay_and_ws_reconnect_blocked() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;
    let ts = 1_750_120_000_000_i64;

    let project_id = ProjectId::new();
    let task_id = TaskId::new();

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Revocation Replay Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateTask {
                        task_id,
                        title: "Sensitive task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    let (inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(bob.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);

    // Bob prepares a cached OpEnvelope while still a member, before being revoked.
    let cached_bob_op = make_op(
        bob.id,
        ts + 50,
        1,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Replayed after revocation".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );

    // Alice removes Bob.
    let (rm_status, _) = server
        .remove_member(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            bob.id,
        )
        .await;
    assert_eq!(rm_status, StatusCode::OK);

    // 1) Replaying cached OpEnvelope is rejected.
    let replay = server.push(&bob.pat, "bob-dev", vec![cached_bob_op]).await;
    assert!(replay.accepted_op_ids.is_empty());
    assert_eq!(replay.rejected.len(), 1);
    assert_eq!(replay.rejected[0].code, "permission_denied");

    // 2) Listing members of the revoked project is 403 Forbidden.
    let (list_status, _) = server
        .list_members(&bob.pat, ResourceType::Project, project_id.as_uuid())
        .await;
    assert_eq!(list_status, StatusCode::FORBIDDEN);

    // 3) Reconnecting WebSocket does NOT resubscribe Bob to the revoked project.
    let mut bob_ws = server.connect_ws_bearer(&bob.pat).await;

    let alice_private_edit = make_op(
        alice.id,
        ts + 100,
        3,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Confidential post-revocation title".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let alice_edit_op_id = alice_private_edit.op_id;
    let _ = server
        .push(&alice.pat, "alice-dev", vec![alice_private_edit])
        .await;

    let bob_sentinel = make_op(
        bob.id,
        ts + 101,
        2,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Bob WS sentinel".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let bob_sentinel_id = bob_sentinel.op_id;
    let _ = server.push(&bob.pat, "bob-dev", vec![bob_sentinel]).await;

    let frames = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == bob_sentinel_id))
        })
        .await;
    for ev in &frames {
        if let LiveDeltaEvent::OpsAvailable { ops, .. } = ev {
            assert!(
                !ops.iter().any(|r| r.envelope.op_id == alice_edit_op_id),
                "reconnected WS for revoked member must never receive project deltas"
            );
        }
    }
}

#[tokio::test]
async fn pat_scope_enforcement_capture_inbox_and_mcp_forbid_hard_delete() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let ts = 1_750_130_000_000_i64;

    let project_id = ProjectId::new();
    let task_id = TaskId::new();

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "PAT Scope Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateTask {
                        task_id,
                        title: "Trashable task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    // 1) capture_inbox-only PAT blocked from /sync/pull, /sync/snapshot, /shares/*, /sync/push (PurgeTrashed), and WS!
    let capture_pat = server
        .create_pat(&alice, "quick-capture", &["capture_inbox"])
        .await
        .token;

    let (pull_status, pull_body) = server.pull_raw(&capture_pat, 0, 50).await;
    assert_eq!(pull_status, StatusCode::FORBIDDEN);
    assert_eq!(pull_body["code"], "insufficient_scope");

    let (snap_status, snap_body) = server.snapshot_raw(&capture_pat).await;
    assert_eq!(snap_status, StatusCode::FORBIDDEN);
    assert_eq!(snap_body["code"], "insufficient_scope");

    let (share_post_status, share_post_body) = server
        .create_invite(
            &capture_pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
        )
        .await;
    assert_eq!(share_post_status, StatusCode::FORBIDDEN);
    assert_eq!(share_post_body["code"], "insufficient_scope");

    let (share_get_status, _) = server
        .list_members(&capture_pat, ResourceType::Project, project_id.as_uuid())
        .await;
    assert_eq!(share_get_status, StatusCode::FORBIDDEN);

    let (purge_status, purge_body) = server
        .push_raw(
            &capture_pat,
            vec![make_op(
                alice.id,
                ts + 10,
                3,
                DomainAction::PurgeTrashed {
                    target: PurgeTarget::Task(task_id),
                },
            )],
        )
        .await;
    assert_eq!(purge_status, StatusCode::FORBIDDEN);
    assert_eq!(purge_body["code"], "insufficient_scope");

    // capture_inbox-only PAT also blocked from WS realtime upgrade (403).
    let mut ws_req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    ws_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {capture_pat}").parse().unwrap(),
    );
    let ws_err = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect_err("capture_inbox PAT must not upgrade WS");
    match ws_err {
        WsError::Http(resp) => assert_eq!(resp.status().as_u16(), 403),
        other => panic!("expected HTTP 403 WS rejection, got: {other:?}"),
    }

    // 2) mcp-scoped PAT enforces `forbid_hard_delete`: soft Trash succeeds, PurgeTrashed is rejected!
    let mcp_pat = server
        .create_pat(&alice, "agent-mcp", &["read", "write_tasks", "sync", "mcp"])
        .await
        .token;

    let me_resp = server
        .client
        .get(server.url("/api/v1/auth/me"))
        .header(AUTHORIZATION, format!("Bearer {mcp_pat}"))
        .send()
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me_json: serde_json::Value = me_resp.json().await.unwrap();
    assert_eq!(me_json["forbid_hard_delete"], true);
    assert_eq!(me_json["actor_type"], "agent");

    // Soft-delete (TrashTask) is allowed for MCP agent.
    let trash_resp = server
        .push(
            &mcp_pat,
            "mcp-agent",
            vec![make_op_with_type(
                alice.id,
                ActorType::Agent,
                ts + 20,
                1,
                DomainAction::TrashTask { task_id },
            )],
        )
        .await;
    assert_eq!(trash_resp.accepted_op_ids.len(), 1);
    assert!(trash_resp.rejected.is_empty());

    // Permanent hard-delete (PurgeTrashed) is strictly FORBIDDEN for MCP agent!
    let hard_delete_resp = server
        .push(
            &mcp_pat,
            "mcp-agent",
            vec![make_op_with_type(
                alice.id,
                ActorType::Agent,
                ts + 21,
                2,
                DomainAction::PurgeTrashed {
                    target: PurgeTarget::Task(task_id),
                },
            )],
        )
        .await;
    assert!(hard_delete_resp.accepted_op_ids.is_empty());
    assert_eq!(hard_delete_resp.rejected.len(), 1);
    assert_eq!(hard_delete_resp.rejected[0].code, "hard_delete_forbidden");

    // Verify task is still safely recoverable in Trash (never purged!).
    let persisted = server
        .repo
        .get_task(task_id)
        .await
        .unwrap()
        .expect("task must remain recoverable in Trash after blocked MCP purge");
    assert!(persisted.trashed_at.is_some());
}

#[tokio::test]
async fn cross_tenant_id_guessing_blocked() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let mallory = server.register_user("mallory").await;
    let ts = 1_750_140_000_000_i64;

    let area_id = AreaId::new();
    let project_id = ProjectId::new();
    let task_id = TaskId::new();
    let checklist_id = ChecklistItemId::new();

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateArea {
                        area_id,
                        name: "Alice Private Area".to_string(),
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Alice Private Project".to_string(),
                        notes: "Top secret".to_string(),
                        area_id: Some(area_id),
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 2,
                    3,
                    DomainAction::CreateTask {
                        task_id,
                        title: "Alice Private Task".to_string(),
                        notes: "Confidential".to_string(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 3,
                    4,
                    DomainAction::UpsertChecklistItem {
                        item_id: checklist_id,
                        task_id,
                        text: "Private step".to_string(),
                        completed: false,
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    // 1) Sharing endpoints reject cross-tenant UUID probing with 403/404.
    let (list_proj, _) = server
        .list_members(&mallory.pat, ResourceType::Project, project_id.as_uuid())
        .await;
    assert!(matches!(
        list_proj,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));

    let (list_area, _) = server
        .list_members(&mallory.pat, ResourceType::Area, area_id.as_uuid())
        .await;
    assert!(matches!(
        list_area,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));

    let (inv_proj, _) = server
        .create_invite(
            &mallory.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Owner,
                email: Some(mallory.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert!(matches!(
        inv_proj,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));

    // 2) Sync push rejects every cross-tenant mutation & actor spoofing attempt.
    let attacks = vec![
        make_op(
            mallory.id,
            ts + 20,
            1,
            DomainAction::UpdateTaskContent {
                task_id,
                title: Some("Pwned".to_string()),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
        ),
        make_op(
            mallory.id,
            ts + 21,
            2,
            DomainAction::AssignPersonalPlan {
                user_id: mallory.id,
                task_id,
                planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
                evening_intent: false,
                today_order: FieldPatch::Unchanged,
            },
        ),
        make_op(mallory.id, ts + 22, 3, DomainAction::TrashTask { task_id }),
        make_op(
            mallory.id,
            ts + 23,
            4,
            DomainAction::UpdateProject {
                project_id,
                title: Some("Pwned Project".to_string()),
                notes: None,
                area_id: FieldPatch::Unchanged,
                planning: None,
                deadline: FieldPatch::Unchanged,
                evening_intent: None,
            },
        ),
        make_op(
            mallory.id,
            ts + 24,
            5,
            DomainAction::UpdateArea {
                area_id,
                name: "Pwned Area".to_string(),
            },
        ),
        make_op(
            mallory.id,
            ts + 25,
            6,
            DomainAction::CreateTask {
                task_id: TaskId::new(),
                title: "Injected task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_op(
            mallory.id,
            ts + 26,
            7,
            DomainAction::UpsertChecklistItem {
                item_id: ChecklistItemId::new(),
                task_id,
                text: "Injected checklist".to_string(),
                completed: false,
            },
        ),
        // Actor ID spoofing attempt: Mallory authenticates as Mallory but sets actor_id = Alice!
        make_op(
            alice.id,
            ts + 27,
            8,
            DomainAction::UpdateTaskContent {
                task_id,
                title: Some("Spoofed actor".to_string()),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
        ),
    ];

    let push_res = server.push(&mallory.pat, "mallory-dev", attacks).await;
    assert!(push_res.accepted_op_ids.is_empty());
    assert_eq!(push_res.rejected.len(), 8);
    assert_eq!(push_res.rejected[7].code, "actor_mismatch");
    assert!(
        push_res.rejected[..7]
            .iter()
            .all(|r| r.code == "permission_denied")
    );

    // 3) Mallory's snapshot and pull contain ZERO of Alice's private entities.
    let mallory_snap = server.snapshot(&mallory.pat).await;
    assert!(mallory_snap.entities.areas.is_empty());
    assert!(mallory_snap.entities.projects.is_empty());
    assert!(mallory_snap.entities.tasks.is_empty());
    assert!(mallory_snap.entities.checklist_items.is_empty());

    let mallory_pull = server.pull(&mallory.pat, 0, 100).await;
    assert!(mallory_pull.ops.is_empty());
}

#[tokio::test]
async fn cookie_csrf_and_cswsh_cross_origin_rejected() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let ts = 1_750_150_000_000_i64;
    let evil_origin = "https://evil.attacker.test";

    let valid_op = make_op(
        alice.id,
        ts,
        1,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Same-origin cookie op".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );

    // 1) Cross-origin cookie POST to /api/v1/sync/push -> 403 csrf_origin_mismatch.
    let csrf_push = server
        .client
        .post(server.url("/api/v1/sync/push"))
        .header(COOKIE, &alice.session_cookie)
        .header(ORIGIN, evil_origin)
        .json(&json!({ "ops": [valid_op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_push.status(), StatusCode::FORBIDDEN);
    let csrf_push_body: serde_json::Value = csrf_push.json().await.unwrap();
    assert_eq!(csrf_push_body["code"], "csrf_origin_mismatch");

    // 2) Missing Origin/Referer on cookie POST -> 403 csrf_origin_missing.
    let missing_origin_push = server
        .client
        .post(server.url("/api/v1/sync/push"))
        .header(COOKIE, &alice.session_cookie)
        .json(&json!({ "ops": [valid_op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_origin_push.status(), StatusCode::FORBIDDEN);
    let missing_body: serde_json::Value = missing_origin_push.json().await.unwrap();
    assert_eq!(missing_body["code"], "csrf_origin_missing");

    // 3) Cross-origin cookie POST to /api/v1/tokens -> 403 csrf_origin_mismatch.
    let csrf_tokens = server
        .client
        .post(server.url("/api/v1/tokens"))
        .header(COOKIE, &alice.session_cookie)
        .header(ORIGIN, evil_origin)
        .json(&json!({ "name": "evil-pat", "scopes": ["read", "sync"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_tokens.status(), StatusCode::FORBIDDEN);

    // 4) Same-origin cookie POST to /api/v1/sync/push -> 200 OK.
    let ok_push = server
        .client
        .post(server.url("/api/v1/sync/push"))
        .header(COOKIE, &alice.session_cookie)
        .header(ORIGIN, &server.origin)
        .json(&json!({ "ops": [valid_op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_push.status(), StatusCode::OK);

    // 5) CSWSH: Cross-origin cookie WebSocket upgrade -> 403 Forbidden!
    let cswsh_err = server
        .try_connect_ws_cookie(&alice.session_cookie, Some(evil_origin))
        .await
        .err()
        .expect("cross-origin WS cookie upgrade must be rejected");
    match cswsh_err {
        WsError::Http(resp) => assert_eq!(resp.status().as_u16(), 403),
        other => panic!("expected HTTP 403 for CSWSH, got: {other:?}"),
    }

    // 6) Same-origin cookie WebSocket upgrade -> succeeds cleanly!
    let _ok_ws = server
        .try_connect_ws_cookie(&alice.session_cookie, Some(&server.origin))
        .await
        .expect("same-origin WS cookie upgrade should succeed");
}

#[tokio::test]
async fn heading_trash_restore_and_purge_acl_enforced_for_viewer_outsider_and_agent() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let editor = server.register_user("editor").await;
    let viewer = server.register_user("viewer").await;
    let outsider = server.register_user("outsider").await;
    let ts = 1_750_250_000_000_i64;

    let project_id = ProjectId::new();
    let trashed_project_id = ProjectId::new();
    let h_active = HeadingId::new();
    let h_trashed = HeadingId::new();
    let h_in_trashed_proj = HeadingId::new();
    let task_under_h = TaskId::new();

    // Seed active project + headings, plus a second project that is trashed.
    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Shared Heading ACL Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateHeading {
                        heading_id: h_active,
                        project_id,
                        title: "Active Heading".to_string(),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 2,
                    3,
                    DomainAction::CreateHeading {
                        heading_id: h_trashed,
                        project_id,
                        title: "Trashed Heading".to_string(),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 3,
                    4,
                    DomainAction::CreateTask {
                        task_id: task_under_h,
                        title: "Linked Task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: Some(h_trashed),
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 4,
                    5,
                    DomainAction::TrashHeading {
                        heading_id: h_trashed,
                        trash_open_tasks: true,
                    },
                ),
                make_op(
                    alice.id,
                    ts + 5,
                    6,
                    DomainAction::CreateProject {
                        project_id: trashed_project_id,
                        title: "Trashed Shared Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 6,
                    7,
                    DomainAction::CreateHeading {
                        heading_id: h_in_trashed_proj,
                        project_id: trashed_project_id,
                        title: "Heading inside trashed project".to_string(),
                    },
                ),
            ],
        )
        .await;
    assert_eq!(seed.accepted_op_ids.len(), 7);

    // Mark second project trashed directly in repo to verify ACL still holds on trashed projects.
    let mut tp = server
        .repo
        .get_project(trashed_project_id)
        .await
        .unwrap()
        .expect("trashed_project exists");
    tp.trashed_at = Some(Timestamp::from_millis(ts + 7));
    server.repo.upsert_project(alice.id, &tp).await.unwrap();

    // Share both projects with Editor and Viewer.
    for pid in [project_id, trashed_project_id] {
        let (ed_st, ed_body) = server
            .create_invite(
                &alice.pat,
                ResourceType::Project,
                pid.as_uuid(),
                CreateInviteInput {
                    role: ShareRole::Editor,
                    email: None,
                    username: None,
                    max_uses: Some(1),
                    expires_in_secs: Some(3600),
                    expires_at: None,
                },
            )
            .await;
        assert_eq!(ed_st, StatusCode::CREATED);
        let (acc_ed, _) = server
            .accept_invite(&editor.pat, ed_body["token"].as_str().unwrap())
            .await;
        assert_eq!(acc_ed, StatusCode::OK);

        let (vw_st, vw_body) = server
            .create_invite(
                &alice.pat,
                ResourceType::Project,
                pid.as_uuid(),
                CreateInviteInput {
                    role: ShareRole::Viewer,
                    email: None,
                    username: None,
                    max_uses: Some(1),
                    expires_in_secs: Some(3600),
                    expires_at: None,
                },
            )
            .await;
        assert_eq!(vw_st, StatusCode::CREATED);
        let (acc_vw, _) = server
            .accept_invite(&viewer.pat, vw_body["token"].as_str().unwrap())
            .await;
        assert_eq!(acc_vw, StatusCode::OK);
    }

    // 1) Viewer MUST be rejected for TrashHeading, RestoreHeading, and PurgeTarget::Heading
    //    (on both active and trashed projects).
    let viewer_attacks = server
        .push(
            &viewer.pat,
            "viewer-dev",
            vec![
                make_op(
                    viewer.id,
                    ts + 20,
                    1,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 21,
                    2,
                    DomainAction::RestoreHeading {
                        heading_id: h_trashed,
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 22,
                    3,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_trashed),
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 23,
                    4,
                    DomainAction::TrashHeading {
                        heading_id: h_in_trashed_proj,
                        trash_open_tasks: true,
                    },
                ),
            ],
        )
        .await;
    assert!(viewer_attacks.accepted_op_ids.is_empty());
    assert_eq!(viewer_attacks.rejected.len(), 4);
    assert!(
        viewer_attacks
            .rejected
            .iter()
            .all(|r| r.code == "permission_denied")
    );

    // 2) Outsider MUST be rejected for TrashHeading, RestoreHeading, and PurgeTarget::Heading.
    let outsider_attacks = server
        .push(
            &outsider.pat,
            "outsider-dev",
            vec![
                make_op(
                    outsider.id,
                    ts + 30,
                    1,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: true,
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 31,
                    2,
                    DomainAction::RestoreHeading {
                        heading_id: h_trashed,
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 32,
                    3,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_trashed),
                    },
                ),
            ],
        )
        .await;
    assert!(outsider_attacks.accepted_op_ids.is_empty());
    assert_eq!(outsider_attacks.rejected.len(), 3);
    assert!(
        outsider_attacks
            .rejected
            .iter()
            .all(|r| r.code == "permission_denied")
    );

    // Verify zero state corruption after viewer + outsider attacks.
    assert!(
        server
            .repo
            .get_heading(h_active)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_none()
    );
    assert!(
        server
            .repo
            .get_heading(h_trashed)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_some()
    );
    assert_eq!(
        server
            .repo
            .list_heading_trash_links(h_trashed)
            .await
            .unwrap(),
        vec![task_under_h]
    );

    // 3) Agent/MCP PAT (`forbid_hard_delete`) MUST be blocked from PurgeTarget::Heading (ADR 0006).
    let mcp_pat = server
        .create_pat(&alice, "mcp-heading-guard", &["sync", "mcp"])
        .await;
    let mcp_purge = server
        .push(
            &mcp_pat.token,
            "mcp-agent",
            vec![make_op_with_type(
                alice.id,
                ActorType::Agent,
                ts + 35,
                1,
                DomainAction::PurgeTrashed {
                    target: PurgeTarget::Heading(h_trashed),
                },
            )],
        )
        .await;
    assert!(mcp_purge.accepted_op_ids.is_empty());
    assert_eq!(mcp_purge.rejected.len(), 1);
    assert_eq!(mcp_purge.rejected[0].code, "hard_delete_forbidden");
    assert!(server.repo.get_heading(h_trashed).await.unwrap().is_some());

    // 4) Editor IS authorized to TrashHeading, RestoreHeading, and PurgeTarget::Heading on shared project.
    let editor_ops = server
        .push(
            &editor.pat,
            "editor-dev",
            vec![
                make_op(
                    editor.id,
                    ts + 40,
                    1,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    editor.id,
                    ts + 41,
                    2,
                    DomainAction::RestoreHeading {
                        heading_id: h_trashed,
                    },
                ),
                make_op(
                    editor.id,
                    ts + 42,
                    3,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_active),
                    },
                ),
            ],
        )
        .await;
    assert_eq!(editor_ops.accepted_op_ids.len(), 3);
    assert!(editor_ops.rejected.is_empty());
    assert!(server.repo.get_heading(h_active).await.unwrap().is_none());
    assert!(
        server
            .repo
            .get_heading(h_trashed)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_none()
    );
    assert!(
        server
            .repo
            .get_task(task_under_h)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_none()
    );

    // 5) Post-purge ACL oracle closure: `h_active` is now permanently purged (`__purged_at` exists).
    //    Outsider and Viewer MUST receive the exact same `not_found` rejection as an unknown heading
    //    — NEVER `Applied` and NEVER `tombstone_conflict`.
    let unknown_heading = HeadingId::new();
    let outsider_post_purge = server
        .push(
            &outsider.pat,
            "outsider-dev",
            vec![
                make_op(
                    outsider.id,
                    ts + 50,
                    1,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_active),
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 51,
                    2,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 52,
                    3,
                    DomainAction::RestoreHeading {
                        heading_id: h_active,
                    },
                ),
            ],
        )
        .await;
    let outsider_unknown = server
        .push(
            &outsider.pat,
            "outsider-dev",
            vec![
                make_op(
                    outsider.id,
                    ts + 53,
                    4,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(unknown_heading),
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 54,
                    5,
                    DomainAction::TrashHeading {
                        heading_id: unknown_heading,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    outsider.id,
                    ts + 55,
                    6,
                    DomainAction::RestoreHeading {
                        heading_id: unknown_heading,
                    },
                ),
            ],
        )
        .await;
    assert!(outsider_post_purge.accepted_op_ids.is_empty());
    assert_eq!(outsider_post_purge.rejected.len(), 3);
    assert!(
        outsider_post_purge
            .rejected
            .iter()
            .all(|r| r.code == "not_found"),
        "outsider must get uniform not_found on purged heading, got: {:?}",
        outsider_post_purge.rejected
    );
    assert_eq!(
        outsider_post_purge
            .rejected
            .iter()
            .map(|r| r.code.as_str())
            .collect::<Vec<_>>(),
        outsider_unknown
            .rejected
            .iter()
            .map(|r| r.code.as_str())
            .collect::<Vec<_>>(),
    );

    let viewer_post_purge = server
        .push(
            &viewer.pat,
            "viewer-dev",
            vec![
                make_op(
                    viewer.id,
                    ts + 56,
                    1,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_active),
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 57,
                    2,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    viewer.id,
                    ts + 58,
                    3,
                    DomainAction::RestoreHeading {
                        heading_id: h_active,
                    },
                ),
            ],
        )
        .await;
    assert!(viewer_post_purge.accepted_op_ids.is_empty());
    assert_eq!(viewer_post_purge.rejected.len(), 3);
    assert!(
        viewer_post_purge
            .rejected
            .iter()
            .all(|r| r.code == "not_found"),
        "viewer must not get Applied or tombstone_conflict on purged heading, got: {:?}",
        viewer_post_purge.rejected
    );

    // 6) Authorized Owner and Editor retain idempotent `PurgeTarget::Heading` and `tombstone_conflict`.
    for (actor, dev, offset) in [(&alice, "alice-dev", 60), (&editor, "editor-dev", 70)] {
        let member_post_purge = server
            .push(
                &actor.pat,
                dev,
                vec![
                    make_op(
                        actor.id,
                        ts + offset,
                        1,
                        DomainAction::PurgeTrashed {
                            target: PurgeTarget::Heading(h_active),
                        },
                    ),
                    make_op(
                        actor.id,
                        ts + offset + 1,
                        2,
                        DomainAction::TrashHeading {
                            heading_id: h_active,
                            trash_open_tasks: false,
                        },
                    ),
                    make_op(
                        actor.id,
                        ts + offset + 2,
                        3,
                        DomainAction::RestoreHeading {
                            heading_id: h_active,
                        },
                    ),
                ],
            )
            .await;
        assert_eq!(member_post_purge.accepted_op_ids.len(), 1);
        assert_eq!(member_post_purge.rejected.len(), 2);
        assert!(
            member_post_purge
                .rejected
                .iter()
                .all(|r| r.code == "tombstone_conflict"),
            "authorized member should get tombstone_conflict on Trash/Restore of purged heading, got: {:?}",
            member_post_purge.rejected
        );
    }

    // 7) Once Editor's access is revoked, even the actor who originally purged `h_active`
    //    loses post-purge access and receives uniform `not_found`.
    let (rm_status, _) = server
        .remove_member(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            editor.id,
        )
        .await;
    assert_eq!(rm_status, StatusCode::OK);
    let revoked_post_purge = server
        .push(
            &editor.pat,
            "editor-dev",
            vec![
                make_op(
                    editor.id,
                    ts + 80,
                    1,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(h_active),
                    },
                ),
                make_op(
                    editor.id,
                    ts + 81,
                    2,
                    DomainAction::TrashHeading {
                        heading_id: h_active,
                        trash_open_tasks: false,
                    },
                ),
                make_op(
                    editor.id,
                    ts + 82,
                    3,
                    DomainAction::RestoreHeading {
                        heading_id: h_active,
                    },
                ),
            ],
        )
        .await;
    assert!(revoked_post_purge.accepted_op_ids.is_empty());
    assert_eq!(revoked_post_purge.rejected.len(), 3);
    assert!(
        revoked_post_purge
            .rejected
            .iter()
            .all(|r| r.code == "not_found"),
        "revoked former editor must get uniform not_found on purged heading, got: {:?}",
        revoked_post_purge.rejected
    );
}
