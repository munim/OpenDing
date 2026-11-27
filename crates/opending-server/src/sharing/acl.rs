//! Authorization policy engine (`AclService`) resolving effective permissions
//! across personal ownership, direct Project shares, and inherited Area shares.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use opending_core::{
    AreaId, HeadingId, Project, ProjectId, ReminderId, ShareRole, ShareScope, TaskId, TaskParent,
    UserId,
};
use serde::{Deserialize, Serialize};

use crate::db::Repository;
use crate::sharing::error::{ShareError, ShareResult};

/// Returns the privilege rank of a [`ShareRole`] (`Owner > Editor > Viewer`).
#[must_use]
pub const fn role_rank(role: ShareRole) -> u8 {
    match role {
        ShareRole::Viewer => 1,
        ShareRole::Editor => 2,
        ShareRole::Owner => 3,
    }
}

/// Returns the higher-privilege role between `a` and `b` (`Owner > Editor > Viewer`).
#[must_use]
pub const fn max_role(a: Option<ShareRole>, b: Option<ShareRole>) -> Option<ShareRole> {
    match (a, b) {
        (Some(ra), Some(rb)) => Some(if role_rank(ra) >= role_rank(rb) {
            ra
        } else {
            rb
        }),
        (Some(r), None) | (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

/// Formats the canonical sync/WS scope key for a personal user scope.
#[must_use]
pub fn user_scope_key(user_id: UserId) -> String {
    format!("user:{user_id}")
}

/// Formats the canonical sync/WS scope key for an Area scope.
#[must_use]
pub fn area_scope_key(area_id: AreaId) -> String {
    format!("area:{area_id}")
}

/// Formats the canonical sync/WS scope key for a Project scope.
#[must_use]
pub fn project_scope_key(project_id: ProjectId) -> String {
    format!("project:{project_id}")
}

/// Formats the canonical sync/WS scope key for a [`ShareScope`].
#[must_use]
pub fn share_scope_key(scope: ShareScope) -> String {
    match scope {
        ShareScope::Area(area_id) => area_scope_key(area_id),
        ShareScope::Project(project_id) => project_scope_key(project_id),
    }
}

/// Reference to a domain entity for ACL read/write authorization checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "entity_type", content = "entity_id", rename_all = "snake_case")]
pub enum EntityRef {
    /// Area container.
    Area(AreaId),
    /// Project container.
    Project(ProjectId),
    /// Project section heading (inherits its parent project's ACL).
    Heading(HeadingId),
    /// Task (inherits from Project -> Area, Area, or personal `created_by` for loose/Inbox tasks).
    Task(TaskId),
    /// Checklist item attached to a task (inherits its parent task's ACL).
    ChecklistItem {
        /// Owning task identifier.
        task_id: TaskId,
    },
    /// Reminder attached to a task (inherits its parent task's ACL).
    Reminder(ReminderId),
}

/// Owning resource boundary against which a task's `assignee_id` is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssigneeResource {
    /// Task belongs directly to an Area.
    Area {
        /// Target area identifier.
        area_id: AreaId,
    },
    /// Task belongs to a Project (direct or Area-inherited members allowed).
    Project {
        /// Target project identifier.
        project_id: ProjectId,
    },
    /// Loose / Inbox task with no shared container parent.
    Personal {
        /// Owner of the personal task.
        owner_id: UserId,
    },
}

/// Container and entity authorization policy engine backed by [`Repository`].
pub struct AclService<R: Repository + ?Sized> {
    repo: Arc<R>,
}

impl<R: Repository + ?Sized> Clone for AclService<R> {
    fn clone(&self) -> Self {
        Self {
            repo: Arc::clone(&self.repo),
        }
    }
}

impl<R: Repository + ?Sized> fmt::Debug for AclService<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AclService")
            .field("repo", &self.repo)
            .finish()
    }
}

impl<R: Repository + ?Sized> AclService<R> {
    /// Constructs a new [`AclService`] backed by the given repository.
    #[must_use]
    pub fn new(repo: Arc<R>) -> Self {
        Self { repo }
    }

    /// Returns a reference to the underlying repository.
    #[must_use]
    pub fn repo(&self) -> &Arc<R> {
        &self.repo
    }

    /// Resolves a user's direct role on a container (`Area` or `Project`), accounting for
    /// implicit creator ownership when no explicit `Owner` grant has been seeded yet.
    pub(crate) async fn direct_resource_role(
        &self,
        scope: ShareScope,
        created_by: UserId,
        user_id: UserId,
    ) -> ShareResult<Option<ShareRole>> {
        let shares = self.repo.list_resource_shares(scope).await?;
        let direct = shares
            .iter()
            .find(|grant| grant.user_id == user_id)
            .map(|grant| grant.role);
        let has_explicit_owner = shares.iter().any(|grant| grant.role == ShareRole::Owner);

        if has_explicit_owner {
            Ok(direct)
        } else if user_id == created_by {
            Ok(Some(ShareRole::Owner))
        } else {
            Ok(direct)
        }
    }

    /// Resolves a user's direct (non-inherited) role on an already loaded [`Project`].
    pub(crate) async fn direct_project_role(
        &self,
        project: &Project,
        user_id: UserId,
    ) -> ShareResult<Option<ShareRole>> {
        self.direct_resource_role(ShareScope::Project(project.id), project.created_by, user_id)
            .await
    }

    /// Resolves a user's effective role on an Area (`Owner > Editor > Viewer`, or `None`).
    pub async fn effective_area_role(
        &self,
        user_id: UserId,
        area_id: AreaId,
    ) -> ShareResult<Option<ShareRole>> {
        let Some(area) = self.repo.get_area(area_id).await? else {
            return Ok(None);
        };
        self.direct_resource_role(ShareScope::Area(area_id), area.created_by, user_id)
            .await
    }

    /// Resolves a user's effective role on a Project as the highest privilege between any
    /// direct project role and any inherited parent Area role (`Owner > Editor > Viewer`).
    ///
    /// Moving a personal project into a shared Area immediately grants Area members access;
    /// moving it out immediately revokes inherited non-owner access.
    pub async fn effective_project_role(
        &self,
        user_id: UserId,
        project_id: ProjectId,
    ) -> ShareResult<Option<ShareRole>> {
        let Some(project) = self.repo.get_project(project_id).await? else {
            return Ok(None);
        };
        let direct = self.direct_project_role(&project, user_id).await?;
        let inherited = match project.area_id {
            Some(area_id) => self.effective_area_role(user_id, area_id).await?,
            None => None,
        };
        Ok(max_role(direct, inherited))
    }

    /// Resolves a user's effective role on a [`ShareScope`] (`Area` or `Project`).
    pub async fn effective_resource_role(
        &self,
        user_id: UserId,
        resource: ShareScope,
    ) -> ShareResult<Option<ShareRole>> {
        match resource {
            ShareScope::Area(area_id) => self.effective_area_role(user_id, area_id).await,
            ShareScope::Project(project_id) => {
                self.effective_project_role(user_id, project_id).await
            }
        }
    }

    /// Resolves a user's effective role on a Task through:
    /// - `Task -> Project -> Area`
    /// - `Task -> Area`
    /// - Personal `created_by` ownership for loose / Inbox tasks (`parent == None`).
    pub async fn effective_task_role(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<Option<ShareRole>> {
        let Some(task) = self.repo.get_task(task_id).await? else {
            return Ok(None);
        };
        match task.parent {
            Some(TaskParent::Project { project_id, .. }) => {
                self.effective_project_role(user_id, project_id).await
            }
            Some(TaskParent::Area(area_id)) => self.effective_area_role(user_id, area_id).await,
            None => {
                if task.created_by == user_id {
                    Ok(Some(ShareRole::Owner))
                } else {
                    Ok(None)
                }
            }
        }
    }

    /// Resolves a user's effective role on any [`EntityRef`].
    pub async fn effective_entity_role(
        &self,
        user_id: UserId,
        entity: EntityRef,
    ) -> ShareResult<Option<ShareRole>> {
        match entity {
            EntityRef::Area(area_id) => self.effective_area_role(user_id, area_id).await,
            EntityRef::Project(project_id) => {
                self.effective_project_role(user_id, project_id).await
            }
            EntityRef::Heading(heading_id) => {
                let Some(heading) = self.repo.get_heading(heading_id).await? else {
                    return Ok(None);
                };
                self.effective_project_role(user_id, heading.project_id)
                    .await
            }
            EntityRef::Task(task_id) | EntityRef::ChecklistItem { task_id } => {
                self.effective_task_role(user_id, task_id).await
            }
            EntityRef::Reminder(reminder_id) => {
                let Some(reminder) = self.repo.get_reminder(reminder_id).await? else {
                    return Ok(None);
                };
                self.effective_task_role(user_id, reminder.task_id).await
            }
        }
    }

    /// Returns `true` if `user_id` is authorized to read `entity` (`Owner`, `Editor`, or `Viewer`).
    pub async fn can_read(&self, user_id: UserId, entity: EntityRef) -> ShareResult<bool> {
        Ok(self.effective_entity_role(user_id, entity).await?.is_some())
    }

    /// Returns `true` if `user_id` is authorized to mutate shared fields/content of `entity`
    /// (`Owner` or `Editor`). Strictly `false` for `Viewer` and non-members.
    pub async fn can_write_shared(&self, user_id: UserId, entity: EntityRef) -> ShareResult<bool> {
        Ok(matches!(
            self.effective_entity_role(user_id, entity).await?,
            Some(ShareRole::Owner | ShareRole::Editor)
        ))
    }

    /// Returns `true` if `user_id` is authorized to manage sharing, invites, member roles,
    /// or trash/restore/delete the shared container (`Owner` only).
    pub async fn can_manage_share(
        &self,
        user_id: UserId,
        resource: ShareScope,
    ) -> ShareResult<bool> {
        Ok(matches!(
            self.effective_resource_role(user_id, resource).await?,
            Some(ShareRole::Owner)
        ))
    }

    /// Returns `true` if `user_id` is authorized to trash, restore, or delete the container
    /// (`Owner` only).
    pub async fn can_trash_resource(
        &self,
        user_id: UserId,
        resource: ShareScope,
    ) -> ShareResult<bool> {
        self.can_manage_share(user_id, resource).await
    }

    /// Returns `true` if `user_id` is authorized to maintain their own Personal Today Overlay
    /// (`UserTaskPlan`) for `task_id`.
    ///
    /// Per ADR 0003, `Viewer`s may maintain their own personal plan on any task they can read,
    /// without ever mutating shared `Task` fields or accessing another user's `UserTaskPlan`.
    pub async fn can_write_personal_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<bool> {
        Ok(self.effective_task_role(user_id, task_id).await?.is_some())
    }

    /// Returns `true` if `actor_id` may read `plan_owner_id`'s `UserTaskPlan` for `task_id`.
    ///
    /// Strictly enforces user isolation (`actor_id == plan_owner_id`) in addition to task read access.
    pub async fn can_read_personal_plan(
        &self,
        actor_id: UserId,
        plan_owner_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<bool> {
        if actor_id != plan_owner_id {
            return Ok(false);
        }
        self.can_write_personal_plan(actor_id, task_id).await
    }

    /// Returns `true` if `actor_id` may write `plan_owner_id`'s `UserTaskPlan` for `task_id`.
    ///
    /// Strictly enforces user isolation (`actor_id == plan_owner_id`) in addition to task read access.
    pub async fn can_write_personal_plan_for(
        &self,
        actor_id: UserId,
        plan_owner_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<bool> {
        if actor_id != plan_owner_id {
            return Ok(false);
        }
        self.can_write_personal_plan(actor_id, task_id).await
    }

    /// Validates that `assignee_id` is a current member (`Owner`, `Editor`, or `Viewer`)
    /// of the task's owning resource.
    pub async fn validate_assignee(
        &self,
        resource: AssigneeResource,
        assignee_id: UserId,
    ) -> ShareResult<()> {
        let is_member = match resource {
            AssigneeResource::Area { area_id } => {
                if self.repo.get_area(area_id).await?.is_none() {
                    return Err(ShareError::NotFound(format!("area {area_id} not found")));
                }
                self.effective_area_role(assignee_id, area_id)
                    .await?
                    .is_some()
            }
            AssigneeResource::Project { project_id } => {
                if self.repo.get_project(project_id).await?.is_none() {
                    return Err(ShareError::NotFound(format!(
                        "project {project_id} not found"
                    )));
                }
                self.effective_project_role(assignee_id, project_id)
                    .await?
                    .is_some()
            }
            AssigneeResource::Personal { owner_id } => assignee_id == owner_id,
        };

        if is_member {
            Ok(())
        } else {
            Err(ShareError::InvalidAssignee {
                user_id: assignee_id,
            })
        }
    }

    /// Validates that `assignee_id` is a current member of `task_id`'s owning resource.
    pub async fn validate_task_assignee(
        &self,
        task_id: TaskId,
        assignee_id: UserId,
    ) -> ShareResult<()> {
        let task = self
            .repo
            .get_task(task_id)
            .await?
            .ok_or_else(|| ShareError::NotFound(format!("task {task_id} not found")))?;
        let resource = match task.parent {
            Some(TaskParent::Project { project_id, .. }) => {
                AssigneeResource::Project { project_id }
            }
            Some(TaskParent::Area(area_id)) => AssigneeResource::Area { area_id },
            None => AssigneeResource::Personal {
                owner_id: task.created_by,
            },
        };
        self.validate_assignee(resource, assignee_id).await
    }

    /// Resolves all sync/WS authorization scope keys (`user:{uid}`, `area:{aid}`, `project:{pid}`)
    /// that `user_id` is currently authorized to read or subscribe to.
    ///
    /// Includes projects inherited through shared Areas so `/pull` and WS fan-out deliver
    /// project-scoped deltas cleanly without requiring redundant direct project shares.
    pub async fn resolve_authorized_scopes(&self, user_id: UserId) -> ShareResult<Vec<String>> {
        let mut authorized_areas = BTreeSet::new();
        let mut authorized_projects = BTreeSet::new();

        for area in self.repo.list_areas_by_owner(user_id).await? {
            if self.effective_area_role(user_id, area.id).await?.is_some() {
                authorized_areas.insert(area.id);
            }
        }

        for project in self.repo.list_projects_by_owner(user_id, true).await? {
            if self
                .effective_project_role(user_id, project.id)
                .await?
                .is_some()
            {
                authorized_projects.insert(project.id);
            }
        }

        for share in self.repo.list_user_shares(user_id).await? {
            match share.scope {
                ShareScope::Area(area_id) => {
                    if self.effective_area_role(user_id, area_id).await?.is_some() {
                        authorized_areas.insert(area_id);
                    }
                }
                ShareScope::Project(project_id) => {
                    if self
                        .effective_project_role(user_id, project_id)
                        .await?
                        .is_some()
                    {
                        authorized_projects.insert(project_id);
                    }
                }
            }
        }

        // Discover projects residing inside any authorized Area.
        if !authorized_areas.is_empty() {
            let mut candidate_owners = BTreeSet::new();
            for &area_id in &authorized_areas {
                if let Some(area) = self.repo.get_area(area_id).await? {
                    candidate_owners.insert(area.created_by);
                }
                for share in self
                    .repo
                    .list_resource_shares(ShareScope::Area(area_id))
                    .await?
                {
                    candidate_owners.insert(share.user_id);
                }
            }

            for owner_id in candidate_owners {
                for project in self.repo.list_projects_by_owner(owner_id, true).await? {
                    if let Some(area_id) = project.area_id
                        && authorized_areas.contains(&area_id)
                    {
                        authorized_projects.insert(project.id);
                    }
                }
            }
        }

        let mut scopes = BTreeSet::new();
        scopes.insert(user_scope_key(user_id));
        for area_id in authorized_areas {
            scopes.insert(area_scope_key(area_id));
        }
        for project_id in authorized_projects {
            scopes.insert(project_scope_key(project_id));
        }
        Ok(scopes.into_iter().collect())
    }
}
