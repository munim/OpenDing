//! Container sharing lifecycle service: member management, direct and token invites,
//! last-owner protection, Personal Today cleanup on revocation, Area->Project move
//! revocation, trash notification deltas, and attribution stamping.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use opending_core::{
    Area, AreaId, LifecycleState, Project, ProjectId, ShareGrant, ShareRole, ShareScope, Task,
    TaskId, Timestamp, UserId, UserTaskPlan,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db::{DbError, Repository, ShareInvite};
use crate::sharing::acl::{AclService, EntityRef, role_rank, share_scope_key};
use crate::sharing::error::{ShareError, ShareResult};

/// Default invite token lifetime (7 days) when caller does not specify an expiry.
pub const DEFAULT_INVITE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Default maximum acceptances for a token invite when caller omits `max_uses`.
pub const DEFAULT_INVITE_MAX_USES: u32 = 1;

/// Container resource type supporting sharing grants (`area` or `project`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    /// Area container.
    Area,
    /// Project container.
    Project,
}

impl ResourceType {
    /// Returns the canonical lowercase string representation (`"area"` or `"project"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Area => "area",
            Self::Project => "project",
        }
    }

    /// Combines this resource type with a UUID into a strongly typed [`ShareScope`].
    #[must_use]
    pub const fn to_scope(self, resource_id: Uuid) -> ShareScope {
        match self {
            Self::Area => ShareScope::Area(AreaId::from_uuid(resource_id)),
            Self::Project => ShareScope::Project(ProjectId::from_uuid(resource_id)),
        }
    }

    /// Splits a [`ShareScope`] into its [`ResourceType`] and raw UUID.
    #[must_use]
    pub const fn from_scope(scope: ShareScope) -> (Self, Uuid) {
        match scope {
            ShareScope::Area(area_id) => (Self::Area, area_id.as_uuid()),
            ShareScope::Project(project_id) => (Self::Project, project_id.as_uuid()),
        }
    }
}

impl fmt::Display for ResourceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ResourceType {
    type Err = ShareError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "area" => Ok(Self::Area),
            "project" => Ok(Self::Project),
            other => Err(ShareError::BadRequest(format!(
                "invalid resource_type '{other}': expected 'area' or 'project'"
            ))),
        }
    }
}

/// Effective member view returned by [`SharingService::list_members`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    /// Member user identifier.
    pub user_id: UserId,
    /// User's email address, if user record exists.
    pub email: Option<String>,
    /// User's unique username, if user record exists.
    pub username: Option<String>,
    /// User's human-readable display name, if user record exists.
    pub display_name: Option<String>,
    /// Effective RBAC role on the resource.
    pub role: ShareRole,
    /// Set when the effective role is inherited from a parent Area.
    pub inherited_from_area: Option<AreaId>,
    /// User who granted or last updated the winning membership.
    pub granted_by: UserId,
    /// Grant creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Grant last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Input payload for [`SharingService::create_invite`].
///
/// Provide either `email` or `username` for an immediate direct share grant on this server,
/// or omit both to mint an expiring, bounded-use invite token (plaintext returned once;
/// SHA-256 hash stored in `share_invites`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateInviteInput {
    /// Role to grant (`owner`, `editor`, or `viewer`).
    pub role: ShareRole,
    /// Direct-invite target email address (mutually exclusive with `username`).
    #[serde(default)]
    pub email: Option<String>,
    /// Direct-invite target username (mutually exclusive with `email`).
    #[serde(default)]
    pub username: Option<String>,
    /// Maximum acceptances for a token invite (defaults to `1`, must be `>= 1`).
    #[serde(default)]
    pub max_uses: Option<u32>,
    /// Relative expiry in seconds for a token invite (defaults to 7 days if `expires_at` omitted).
    #[serde(default)]
    pub expires_in_secs: Option<u64>,
    /// Explicit UTC epoch ms expiry timestamp (takes precedence over `expires_in_secs`).
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
}

/// Outcome returned by [`SharingService::create_invite`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CreateInviteResult {
    /// Target server user was immediately granted access.
    DirectGrant {
        /// Resulting share grant (never downgrades an existing higher role).
        grant: ShareGrant,
    },
    /// Expiring invite token was persisted (hash only) and plaintext token returned once.
    TokenInvite {
        /// Persisted invite record containing the SHA-256 `token_hash`.
        invite: ShareInvite,
        /// One-time plaintext invite secret to share with invitees.
        token: String,
    },
}

/// Event emitted whenever a user loses effective access to a shared container.
///
/// Consumed by the sync/WebSocket hub (M2-5) to push immediate revocation frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScopeRevokedEvent {
    /// User whose access was revoked.
    pub user_id: UserId,
    /// Container type (`area` or `project`).
    pub resource_type: ResourceType,
    /// Container identifier.
    pub resource_id: Uuid,
}

impl ScopeRevokedEvent {
    /// Returns the strongly typed [`ShareScope`] for this revocation event.
    #[must_use]
    pub const fn scope(&self) -> ShareScope {
        self.resource_type.to_scope(self.resource_id)
    }

    /// Returns the canonical sync/WS scope key (`area:{id}` or `project:{id}`).
    #[must_use]
    pub fn scope_key(&self) -> String {
        share_scope_key(self.scope())
    }
}

/// Member notification delta emitted when an Owner trashes a shared Area or Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedResourceTrashedEvent {
    /// Trashed container type (`area` or `project`).
    pub resource_type: ResourceType,
    /// Trashed container identifier.
    pub resource_id: Uuid,
    /// Canonical sync/WS scope key (`area:{id}` or `project:{id}`).
    pub scope_key: String,
    /// Owner who performed the trash action.
    pub actor_id: UserId,
    /// Collaborators (excluding the actor) who should receive the trash notification.
    pub notified_user_ids: Vec<UserId>,
    /// Timestamp when the trash event was emitted (UTC epoch ms).
    pub trashed_at: Timestamp,
}

/// Lifecycle mutation kind for [`stamp_attribution`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttributionAction {
    /// Initial entity creation (stamps `created_by`, `updated_by`, `created_at`, `updated_at`).
    Create,
    /// Content edit (stamps `updated_by`, `updated_at`; preserves `created_by`).
    Update,
    /// Task completion (stamps `lifecycle = Completed`, `updated_by`, `completed_by`, `updated_at`).
    Complete,
    /// Reopening a task (stamps `lifecycle = Open`, `updated_by`, clears `completed_by`, `updated_at`).
    Reopen,
    /// Canceling a task (stamps `lifecycle = Canceled`, `updated_by`, clears `completed_by`, `updated_at`).
    Cancel,
}

/// Stamps `created_by`, `updated_by`, and `completed_by` (plus timestamps) on a [`Task`].
pub fn stamp_attribution(
    task: &mut Task,
    actor_id: UserId,
    now: Timestamp,
    action: AttributionAction,
) {
    match action {
        AttributionAction::Create => {
            task.created_by = actor_id;
            task.updated_by = actor_id;
            task.created_at = now;
            task.updated_at = now;
            if matches!(task.lifecycle, LifecycleState::Completed { .. }) {
                task.completed_by = Some(actor_id);
            }
        }
        AttributionAction::Update => {
            task.updated_by = actor_id;
            task.updated_at = now;
        }
        AttributionAction::Complete => {
            task.lifecycle = LifecycleState::Completed { at: now };
            task.updated_by = actor_id;
            task.completed_by = Some(actor_id);
            task.updated_at = now;
        }
        AttributionAction::Reopen => {
            task.lifecycle = LifecycleState::Open;
            task.updated_by = actor_id;
            task.completed_by = None;
            task.updated_at = now;
        }
        AttributionAction::Cancel => {
            task.lifecycle = LifecycleState::Canceled { at: now };
            task.updated_by = actor_id;
            task.completed_by = None;
            task.updated_at = now;
        }
    }
}

/// Stamps creator/editor attribution fields on a [`Project`].
pub fn stamp_project_attribution(
    project: &mut Project,
    actor_id: UserId,
    now: Timestamp,
    is_create: bool,
) {
    if is_create {
        project.created_by = actor_id;
        project.created_at = now;
    }
    project.updated_by = actor_id;
    project.updated_at = now;
}

/// Stamps creator/editor attribution fields on an [`Area`].
pub fn stamp_area_attribution(area: &mut Area, actor_id: UserId, now: Timestamp, is_create: bool) {
    if is_create {
        area.created_by = actor_id;
        area.created_at = now;
    }
    area.updated_by = actor_id;
    area.updated_at = now;
}

/// Computes the lowercase hex SHA-256 digest of a plaintext share invite token.
#[must_use]
pub fn hash_invite_token(plaintext_token: &str) -> String {
    let digest = Sha256::digest(plaintext_token.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Generates a high-entropy CSPRNG plaintext invite token (244 bits of OS randomness).
#[must_use]
pub fn generate_invite_token() -> String {
    format!(
        "od_inv_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

fn current_timestamp() -> Timestamp {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    Timestamp::from_millis(ms)
}

/// Domain service managing shared Area/Project membership, invites, revocations,
/// and Personal Today Overlay isolation.
pub struct SharingService<R: Repository + ?Sized> {
    repo: Arc<R>,
    acl: AclService<R>,
}

impl<R: Repository + ?Sized> Clone for SharingService<R> {
    fn clone(&self) -> Self {
        Self {
            repo: Arc::clone(&self.repo),
            acl: self.acl.clone(),
        }
    }
}

impl<R: Repository + ?Sized> fmt::Debug for SharingService<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharingService")
            .field("acl", &self.acl)
            .finish()
    }
}

struct ResourceOwnerMeta {
    created_by: UserId,
    created_at: Timestamp,
    updated_at: Timestamp,
    parent_area_id: Option<AreaId>,
}

impl<R: Repository + ?Sized> SharingService<R> {
    /// Constructs a new [`SharingService`] backed by the given repository.
    #[must_use]
    pub fn new(repo: Arc<R>) -> Self {
        let acl = AclService::new(Arc::clone(&repo));
        Self { repo, acl }
    }

    /// Returns a reference to the underlying [`AclService`].
    #[must_use]
    pub fn acl(&self) -> &AclService<R> {
        &self.acl
    }

    /// Returns a reference to the underlying repository.
    #[must_use]
    pub fn repo(&self) -> &Arc<R> {
        &self.repo
    }

    async fn load_resource_meta(&self, scope: ShareScope) -> ShareResult<ResourceOwnerMeta> {
        match scope {
            ShareScope::Area(area_id) => {
                let area = self
                    .repo
                    .get_area(area_id)
                    .await?
                    .ok_or_else(|| ShareError::NotFound(format!("area {area_id} not found")))?;
                Ok(ResourceOwnerMeta {
                    created_by: area.created_by,
                    created_at: area.created_at,
                    updated_at: area.updated_at,
                    parent_area_id: None,
                })
            }
            ShareScope::Project(project_id) => {
                let project = self.repo.get_project(project_id).await?.ok_or_else(|| {
                    ShareError::NotFound(format!("project {project_id} not found"))
                })?;
                Ok(ResourceOwnerMeta {
                    created_by: project.created_by,
                    created_at: project.created_at,
                    updated_at: project.updated_at,
                    parent_area_id: project.area_id,
                })
            }
        }
    }

    /// Ensures the container creator is materialized as an explicit `Owner` row in
    /// `resource_shares` before mutating membership so last-owner invariants always hold.
    async fn ensure_owner_seeded(
        &self,
        scope: ShareScope,
        meta: &ResourceOwnerMeta,
        now: Timestamp,
    ) -> ShareResult<()> {
        let shares = self.repo.list_resource_shares(scope).await?;
        let has_explicit_owner = shares.iter().any(|s| s.role == ShareRole::Owner);
        if !has_explicit_owner {
            let owner_grant = ShareGrant {
                scope,
                user_id: meta.created_by,
                role: ShareRole::Owner,
                granted_by: meta.created_by,
                created_at: meta.created_at,
                updated_at: now,
            };
            self.repo.upsert_share(&owner_grant).await?;
        }
        Ok(())
    }

    async fn effective_member_grants(
        &self,
        scope: ShareScope,
        meta: &ResourceOwnerMeta,
    ) -> ShareResult<Vec<(ShareGrant, Option<AreaId>)>> {
        let mut by_user: BTreeMap<UserId, (ShareGrant, Option<AreaId>)> = BTreeMap::new();

        let direct_shares = self.repo.list_resource_shares(scope).await?;
        let direct_has_owner = direct_shares.iter().any(|g| g.role == ShareRole::Owner);

        if !direct_has_owner {
            by_user.insert(
                meta.created_by,
                (
                    ShareGrant {
                        scope,
                        user_id: meta.created_by,
                        role: ShareRole::Owner,
                        granted_by: meta.created_by,
                        created_at: meta.created_at,
                        updated_at: meta.updated_at,
                    },
                    None,
                ),
            );
        }

        for grant in direct_shares {
            by_user.insert(grant.user_id, (grant, None));
        }

        if let Some(area_id) = meta.parent_area_id
            && let Some(area) = self.repo.get_area(area_id).await?
        {
            let area_scope = ShareScope::Area(area_id);
            let mut area_grants = self.repo.list_resource_shares(area_scope).await?;
            if !area_grants.iter().any(|g| g.role == ShareRole::Owner) {
                area_grants.push(ShareGrant {
                    scope: area_scope,
                    user_id: area.created_by,
                    role: ShareRole::Owner,
                    granted_by: area.created_by,
                    created_at: area.created_at,
                    updated_at: area.updated_at,
                });
            }

            for area_grant in area_grants {
                match by_user.get(&area_grant.user_id) {
                    Some((existing, _))
                        if role_rank(existing.role) >= role_rank(area_grant.role) =>
                    {
                        // Existing direct grant has equal or higher privilege.
                    }
                    _ => {
                        by_user.insert(area_grant.user_id, (area_grant, Some(area_id)));
                    }
                }
            }
        }

        let mut list: Vec<(ShareGrant, Option<AreaId>)> = by_user.into_values().collect();
        list.sort_by(|(a, _), (b, _)| {
            role_rank(b.role)
                .cmp(&role_rank(a.role))
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
        Ok(list)
    }

    /// Lists effective members of a shared Area or Project.
    ///
    /// Readable by any member (`Owner`, `Editor`, or `Viewer`); non-members are rejected
    /// with [`ShareError::Forbidden`].
    pub async fn list_members(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
    ) -> ShareResult<Vec<MemberInfo>> {
        let scope = resource_type.to_scope(resource_id);
        let meta = self.load_resource_meta(scope).await?;

        if self
            .acl
            .effective_resource_role(actor_id, scope)
            .await?
            .is_none()
        {
            return Err(ShareError::Forbidden(
                "only members may list collaborators on this resource".to_string(),
            ));
        }

        let grants = self.effective_member_grants(scope, &meta).await?;
        let mut members = Vec::with_capacity(grants.len());
        for (grant, inherited_from_area) in grants {
            let user = self.repo.get_user_by_id(grant.user_id).await?;
            members.push(MemberInfo {
                user_id: grant.user_id,
                email: user.as_ref().map(|u| u.email.clone()),
                username: user.as_ref().map(|u| u.username.clone()),
                display_name: user.as_ref().map(|u| u.display_name.clone()),
                role: grant.role,
                inherited_from_area,
                granted_by: grant.granted_by,
                created_at: grant.created_at,
                updated_at: grant.updated_at,
            });
        }
        Ok(members)
    }

    /// Creates either a direct share grant (by email or username) or an expiring hashed
    /// invite token with bounded max uses. **Owner only**.
    pub async fn create_invite(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
        input: CreateInviteInput,
    ) -> ShareResult<CreateInviteResult> {
        self.create_invite_at(
            actor_id,
            resource_type,
            resource_id,
            input,
            current_timestamp(),
        )
        .await
    }

    /// Deterministic-clock variant of [`Self::create_invite`].
    pub async fn create_invite_at(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
        input: CreateInviteInput,
        now: Timestamp,
    ) -> ShareResult<CreateInviteResult> {
        let scope = resource_type.to_scope(resource_id);
        let meta = self.load_resource_meta(scope).await?;

        if !self.acl.can_manage_share(actor_id, scope).await? {
            return Err(ShareError::Forbidden(
                "only an owner may invite members to this resource".to_string(),
            ));
        }

        if input.email.is_some() && input.username.is_some() {
            return Err(ShareError::BadRequest(
                "specify either email or username for a direct invite, not both".to_string(),
            ));
        }

        self.ensure_owner_seeded(scope, &meta, now).await?;

        // Direct invite by email or username on this server.
        if input.email.is_some() || input.username.is_some() {
            let target_user = if let Some(email) = input.email.as_deref() {
                let normalized = email.trim().to_lowercase();
                if normalized.is_empty() {
                    return Err(ShareError::BadRequest(
                        "email must not be empty".to_string(),
                    ));
                }
                self.repo
                    .get_user_by_email(&normalized)
                    .await?
                    .ok_or_else(|| ShareError::NotFound(format!("user '{normalized}' not found")))?
            } else {
                let username = input.username.as_deref().unwrap_or_default().trim();
                if username.is_empty() {
                    return Err(ShareError::BadRequest(
                        "username must not be empty".to_string(),
                    ));
                }
                self.repo
                    .get_user_by_username(username)
                    .await?
                    .ok_or_else(|| ShareError::NotFound(format!("user '{username}' not found")))?
            };

            if target_user.disabled_at.is_some() {
                return Err(ShareError::BadRequest(
                    "cannot invite a disabled user account".to_string(),
                ));
            }

            let existing = self.repo.get_share(scope, target_user.id).await?;
            let (effective_role, created_at) = match existing {
                Some(prev) if role_rank(prev.role) >= role_rank(input.role) => {
                    (prev.role, prev.created_at)
                }
                Some(prev) => (input.role, prev.created_at),
                None => (input.role, now),
            };

            let grant = ShareGrant {
                scope,
                user_id: target_user.id,
                role: effective_role,
                granted_by: actor_id,
                created_at,
                updated_at: now,
            };
            self.repo.upsert_share(&grant).await?;
            return Ok(CreateInviteResult::DirectGrant { grant });
        }

        // Token invite with bounded max uses + expiry; plaintext returned once, SHA-256 stored.
        let max_uses = input.max_uses.unwrap_or(DEFAULT_INVITE_MAX_USES);
        if max_uses == 0 {
            return Err(ShareError::BadRequest(
                "max_uses must be at least 1".to_string(),
            ));
        }

        let expires_at = if let Some(explicit) = input.expires_at {
            if explicit <= now {
                return Err(ShareError::BadRequest(
                    "expires_at must be in the future".to_string(),
                ));
            }
            explicit
        } else {
            let ttl_secs = input.expires_in_secs.unwrap_or(DEFAULT_INVITE_TTL_SECS);
            if ttl_secs == 0 {
                return Err(ShareError::BadRequest(
                    "expires_in_secs must be greater than 0".to_string(),
                ));
            }
            let ttl_ms = i64::try_from(ttl_secs)
                .ok()
                .and_then(|s| s.checked_mul(1000))
                .ok_or_else(|| ShareError::BadRequest("expires_in_secs overflow".to_string()))?;
            let exp_ms = now
                .as_millis()
                .checked_add(ttl_ms)
                .ok_or_else(|| ShareError::BadRequest("expiry timestamp overflow".to_string()))?;
            Timestamp::from_millis(exp_ms)
        };

        let token = generate_invite_token();
        let token_hash = hash_invite_token(&token);
        let invite = ShareInvite {
            id: Uuid::now_v7(),
            scope,
            role: input.role,
            token_hash,
            created_by: actor_id,
            max_uses: Some(max_uses),
            use_count: 0,
            expires_at: Some(expires_at),
            revoked_at: None,
            created_at: now,
        };
        self.repo.create_share_invite(&invite).await?;

        Ok(CreateInviteResult::TokenInvite { invite, token })
    }

    /// Revokes an active share invite token. **Owner only**.
    pub async fn revoke_invite(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
        invite_id: Uuid,
    ) -> ShareResult<bool> {
        let scope = resource_type.to_scope(resource_id);
        let _ = self.load_resource_meta(scope).await?;
        if !self.acl.can_manage_share(actor_id, scope).await? {
            return Err(ShareError::Forbidden(
                "only an owner may revoke invites for this resource".to_string(),
            ));
        }
        let invites = self.repo.list_share_invites(scope).await?;
        if !invites.iter().any(|inv| inv.id == invite_id) {
            return Err(ShareError::NotFound(format!(
                "invite {invite_id} not found on this resource"
            )));
        }
        Ok(self
            .repo
            .revoke_share_invite(invite_id, current_timestamp())
            .await?)
    }

    /// Accepts a plaintext invite token for `actor_id`.
    ///
    /// Validates token hash, expiry, max uses, and revoked state, then upserts the
    /// `resource_shares` grant with the invited role while **never downgrading** an
    /// existing higher direct role.
    pub async fn accept_invite(
        &self,
        actor_id: UserId,
        plaintext_token: &str,
    ) -> ShareResult<ShareGrant> {
        self.accept_invite_at(actor_id, plaintext_token, current_timestamp())
            .await
    }

    /// Deterministic-clock variant of [`Self::accept_invite`].
    pub async fn accept_invite_at(
        &self,
        actor_id: UserId,
        plaintext_token: &str,
        now: Timestamp,
    ) -> ShareResult<ShareGrant> {
        let trimmed = plaintext_token.trim();
        if trimmed.is_empty() {
            return Err(ShareError::BadRequest(
                "invite token must not be empty".to_string(),
            ));
        }

        let token_hash = hash_invite_token(trimmed);
        let invite = self
            .repo
            .get_share_invite_by_token_hash(&token_hash)
            .await?
            .ok_or_else(|| ShareError::NotFound("invalid invite token".to_string()))?;

        // Validate invite state before any membership checks or mutations.
        if invite.revoked_at.is_some() {
            return Err(ShareError::InviteInvalid(
                "share invite has been revoked".to_string(),
            ));
        }
        if let Some(expires_at) = invite.expires_at
            && now > expires_at
        {
            return Err(ShareError::InviteInvalid(
                "share invite has expired".to_string(),
            ));
        }
        if let Some(max_uses) = invite.max_uses
            && invite.use_count >= max_uses
        {
            return Err(ShareError::InviteInvalid(
                "share invite max uses reached".to_string(),
            ));
        }

        // Ensure target resource still exists.
        let meta = self.load_resource_meta(invite.scope).await?;

        // If actor already holds an equal or higher direct role (including implicit creator
        // ownership), return the preserved grant without calling `accept_share_invite` so
        // `resource_shares` is never transiently downgraded or left without an owner.
        if let Some(prev) = self.repo.get_share(invite.scope, actor_id).await?
            && role_rank(prev.role) >= role_rank(invite.role)
        {
            return Ok(prev);
        }
        if let Some(direct_role) = self
            .acl
            .direct_resource_role(invite.scope, meta.created_by, actor_id)
            .await?
            && role_rank(direct_role) >= role_rank(invite.role)
        {
            self.ensure_owner_seeded(invite.scope, &meta, now).await?;
            if let Some(seeded) = self.repo.get_share(invite.scope, actor_id).await? {
                return Ok(seeded);
            }
            return Ok(ShareGrant {
                scope: invite.scope,
                user_id: actor_id,
                role: direct_role,
                granted_by: meta.created_by,
                created_at: meta.created_at,
                updated_at: now,
            });
        }

        // Ensure creator owner row is seeded before adding/upgrading another member.
        self.ensure_owner_seeded(invite.scope, &meta, now).await?;

        let accepted_grant = self
            .repo
            .accept_share_invite(&token_hash, actor_id, now)
            .await
            .map_err(|err| match err {
                DbError::NotFound(msg) => ShareError::NotFound(msg),
                DbError::Conflict(msg) => ShareError::InviteInvalid(msg),
                other => ShareError::from(other),
            })?;

        Ok(accepted_grant)
    }

    /// Changes an existing direct member's role on a shared resource. **Owner only**.
    ///
    /// Forbids demoting the last remaining `Owner` ([`ShareError::LastOwnerViolation`]).
    pub async fn change_member_role(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
        target_user_id: UserId,
        new_role: ShareRole,
    ) -> ShareResult<ShareGrant> {
        let scope = resource_type.to_scope(resource_id);
        let meta = self.load_resource_meta(scope).await?;

        if !self.acl.can_manage_share(actor_id, scope).await? {
            return Err(ShareError::Forbidden(
                "only an owner may change member roles on this resource".to_string(),
            ));
        }

        let now = current_timestamp();
        self.ensure_owner_seeded(scope, &meta, now).await?;

        let shares = self.repo.list_resource_shares(scope).await?;
        let existing = shares
            .iter()
            .find(|s| s.user_id == target_user_id)
            .ok_or_else(|| {
                ShareError::NotFound(format!("member {target_user_id} not found on resource"))
            })?;

        if existing.role == ShareRole::Owner && new_role != ShareRole::Owner {
            let owner_count = shares.iter().filter(|s| s.role == ShareRole::Owner).count();
            if owner_count <= 1 {
                return Err(ShareError::LastOwnerViolation);
            }
        }

        let updated = ShareGrant {
            scope,
            user_id: target_user_id,
            role: new_role,
            granted_by: actor_id,
            created_at: existing.created_at,
            updated_at: now,
        };
        self.repo.upsert_share(&updated).await?;
        Ok(updated)
    }

    /// Removes a member from a shared resource or allows a member to self-leave.
    ///
    /// - An `Owner` may remove any member except the last remaining `Owner`.
    /// - Any member may self-leave unless they are the last remaining `Owner`.
    /// - Purges the target user's `user_task_plans` rows only for tasks they can no longer read
    ///   (preserving plans on child projects where direct access remains).
    /// - Returns [`ScopeRevokedEvent`]s strictly for scopes the user truly lost effective access to.
    pub async fn remove_member_or_leave(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
        target_user_id: UserId,
    ) -> ShareResult<Vec<ScopeRevokedEvent>> {
        let scope = resource_type.to_scope(resource_id);
        let meta = self.load_resource_meta(scope).await?;
        let is_self_leave = actor_id == target_user_id;

        if is_self_leave {
            if self
                .acl
                .effective_resource_role(actor_id, scope)
                .await?
                .is_none()
            {
                return Err(ShareError::Forbidden(
                    "non-members cannot leave this resource".to_string(),
                ));
            }
        } else if !self.acl.can_manage_share(actor_id, scope).await? {
            return Err(ShareError::Forbidden(
                "only an owner may remove other members from this resource".to_string(),
            ));
        }

        let now = current_timestamp();
        self.ensure_owner_seeded(scope, &meta, now).await?;

        let shares = self.repo.list_resource_shares(scope).await?;
        let existing = shares
            .iter()
            .find(|s| s.user_id == target_user_id)
            .ok_or_else(|| {
                ShareError::NotFound(format!("member {target_user_id} not found on resource"))
            })?;

        if existing.role == ShareRole::Owner {
            let remaining_owners: Vec<UserId> = shares
                .iter()
                .filter(|s| s.role == ShareRole::Owner && s.user_id != target_user_id)
                .map(|s| s.user_id)
                .collect();
            if remaining_owners.is_empty() {
                return Err(ShareError::LastOwnerViolation);
            }

            // Reassign storage `owner_id` to a remaining owner so owner-scoped queries stay accurate.
            let next_owner = remaining_owners[0];
            match scope {
                ShareScope::Area(area_id) => {
                    if let Some(area) = self.repo.get_area(area_id).await? {
                        self.repo.upsert_area(next_owner, &area).await?;
                    }
                }
                ShareScope::Project(project_id) => {
                    if let Some(project) = self.repo.get_project(project_id).await? {
                        self.repo.upsert_project(next_owner, &project).await?;
                    }
                }
            }
        }

        // Collect candidate scopes that could be lost by revoking this share.
        let mut candidate_scopes = vec![scope];
        if let ShareScope::Area(area_id) = scope {
            let mut child_projects = BTreeSet::new();
            for user in self.repo.list_users().await? {
                for project in self.repo.list_projects_by_owner(user.id, true).await? {
                    if project.area_id == Some(area_id) {
                        child_projects.insert(project.id);
                    }
                }
            }
            for project_id in child_projects {
                candidate_scopes.push(ShareScope::Project(project_id));
            }
        }

        self.repo.delete_share(scope, target_user_id).await?;

        // Delete personal task plans only for tasks the user can no longer read so plans
        // on directly-shared or personally-owned child projects remain intact.
        for plan in self.repo.list_user_task_plans(target_user_id, None).await? {
            if !self
                .acl
                .can_read(target_user_id, EntityRef::Task(plan.task_id))
                .await?
            {
                self.repo
                    .delete_user_task_plan(target_user_id, plan.task_id)
                    .await?;
            }
        }

        // Emit ScopeRevokedEvent strictly for scopes the user truly lost effective access to.
        let mut revoked_events = Vec::new();
        for cand_scope in candidate_scopes {
            if self
                .acl
                .effective_resource_role(target_user_id, cand_scope)
                .await?
                .is_none()
            {
                let (rt, rid) = ResourceType::from_scope(cand_scope);
                revoked_events.push(ScopeRevokedEvent {
                    user_id: target_user_id,
                    resource_type: rt,
                    resource_id: rid,
                });
            }
        }

        Ok(revoked_events)
    }

    /// Identifies all users who lost effective access to `project_id` when it moved from
    /// `old_area_id` to `new_area_id`, purges their `user_task_plans` for tasks in that
    /// project, and returns [`ScopeRevokedEvent`]s for sync/WS broadcast.
    pub async fn handle_project_area_change(
        &self,
        project_id: ProjectId,
        old_area_id: Option<AreaId>,
        new_area_id: Option<AreaId>,
    ) -> ShareResult<Vec<ScopeRevokedEvent>> {
        if old_area_id == new_area_id {
            return Ok(Vec::new());
        }
        let Some(old_aid) = old_area_id else {
            return Ok(Vec::new());
        };

        let project = self
            .repo
            .get_project(project_id)
            .await?
            .ok_or_else(|| ShareError::NotFound(format!("project {project_id} not found")))?;

        let mut candidates = BTreeSet::new();
        let old_area_shares = self
            .repo
            .list_resource_shares(ShareScope::Area(old_aid))
            .await?;
        let old_area_has_owner = old_area_shares.iter().any(|g| g.role == ShareRole::Owner);
        for grant in old_area_shares {
            candidates.insert(grant.user_id);
        }
        if !old_area_has_owner && let Some(old_area) = self.repo.get_area(old_aid).await? {
            candidates.insert(old_area.created_by);
        }

        let mut revoked = Vec::new();
        for user_id in candidates {
            let direct = self.acl.direct_project_role(&project, user_id).await?;
            let new_inherited = match new_area_id {
                Some(new_aid) => self.acl.effective_area_role(user_id, new_aid).await?,
                None => None,
            };

            if direct.is_none() && new_inherited.is_none() {
                self.repo
                    .purge_user_task_plans_for_resource(user_id, ShareScope::Project(project_id))
                    .await?;
                revoked.push(ScopeRevokedEvent {
                    user_id,
                    resource_type: ResourceType::Project,
                    resource_id: project_id.as_uuid(),
                });
            }
        }

        Ok(revoked)
    }

    /// Validates `Owner` role before trashing a shared Project or Area and emits a
    /// [`SharedResourceTrashedEvent`] notification delta for all other collaborators.
    pub async fn notify_shared_resource_trashed(
        &self,
        actor_id: UserId,
        resource_type: ResourceType,
        resource_id: Uuid,
    ) -> ShareResult<SharedResourceTrashedEvent> {
        let scope = resource_type.to_scope(resource_id);
        let meta = self.load_resource_meta(scope).await?;

        if !self.acl.can_trash_resource(actor_id, scope).await? {
            return Err(ShareError::Forbidden(
                "only an owner may trash a shared project or area".to_string(),
            ));
        }

        let grants = self.effective_member_grants(scope, &meta).await?;
        let notified_user_ids: Vec<UserId> = grants
            .into_iter()
            .map(|(grant, _)| grant.user_id)
            .filter(|uid| *uid != actor_id)
            .collect();

        Ok(SharedResourceTrashedEvent {
            resource_type,
            resource_id,
            scope_key: share_scope_key(scope),
            actor_id,
            notified_user_ids,
            trashed_at: current_timestamp(),
        })
    }

    /// Writes a user's Personal Today Overlay (`UserTaskPlan`) with strict per-user isolation
    /// and task read-access validation (including allowing `Viewer`s to plan their own Today).
    pub async fn upsert_personal_task_plan(
        &self,
        actor_id: UserId,
        plan: &UserTaskPlan,
    ) -> ShareResult<()> {
        if !self
            .acl
            .can_write_personal_plan_for(actor_id, plan.user_id, plan.task_id)
            .await?
        {
            return Err(ShareError::Forbidden(
                "not authorized to modify this personal task plan".to_string(),
            ));
        }
        self.repo.upsert_user_task_plan(plan).await?;
        Ok(())
    }

    /// Reads a user's Personal Today Overlay (`UserTaskPlan`) with strict per-user isolation.
    pub async fn get_personal_task_plan(
        &self,
        actor_id: UserId,
        plan_owner_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<Option<UserTaskPlan>> {
        if !self
            .acl
            .can_read_personal_plan(actor_id, plan_owner_id, task_id)
            .await?
        {
            return Err(ShareError::Forbidden(
                "not authorized to read this personal task plan".to_string(),
            ));
        }
        Ok(self.repo.get_user_task_plan(plan_owner_id, task_id).await?)
    }

    /// Deletes a user's Personal Today Overlay (`UserTaskPlan`) with strict per-user isolation.
    pub async fn delete_personal_task_plan(
        &self,
        actor_id: UserId,
        plan_owner_id: UserId,
        task_id: TaskId,
    ) -> ShareResult<bool> {
        if actor_id != plan_owner_id
            || !self
                .acl
                .can_read(actor_id, EntityRef::Task(task_id))
                .await?
        {
            return Err(ShareError::Forbidden(
                "not authorized to delete this personal task plan".to_string(),
            ));
        }
        Ok(self
            .repo
            .delete_user_task_plan(plan_owner_id, task_id)
            .await?)
    }
}
