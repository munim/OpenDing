//! Atomic server tag writes shared by REST and sync push.

use std::collections::{BTreeMap, BTreeSet};

use opending_core::TagId;

use super::{
    ActorId, ApiError, AuthContext, DomainAction, EntityKind, EntityRef, FieldClock, FieldKey,
    FieldStamp, NewSyncOp, OpEnvelope, OpId, PROTOCOL_VERSION, Scope, SyncApplyContext, SyncError,
    SyncOpStatus, SyncService, SyncState, TagSyncMetadata, Timestamp, UserId, WorkspaceState,
    apply_remote_op, area_scope_key, field_key_to_str, now_timestamp, parent_scope_key,
    parse_field_key, project_scope_key, user_scope_key,
};
use crate::db::models::{
    AppendSyncOpResult, TagParentSourceChange, TagReverseReferences, TagSyncPatch,
};
use crate::realtime::LiveDeltaEvent;
use crate::sharing::ShareError;

#[derive(serde::Serialize)]
struct SubmittedTagOp<'a> {
    #[serde(flatten)]
    envelope: &'a OpEnvelope,
    device_id: &'a str,
}

impl SyncService {
    /// Deletes an owned tag atomically, provided the actor can edit every affected association.
    pub(crate) async fn delete_tag(
        &self,
        auth: &AuthContext,
        tag_id: TagId,
    ) -> Result<(), SyncError> {
        auth.require_scope(Scope::WriteTasks)?;
        let _guard = self.write_guard().await;
        let envelope = OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id: ActorId::from_uuid(auth.user_id.as_uuid()),
            actor_type: auth.actor_type,
            timestamp_ms: now_timestamp(),
            client_seq: 1,
            action: DomainAction::DeleteTag { tag_id },
        };
        self.apply_tag_delete(auth, tag_id, &envelope, None).await?;
        Ok(())
    }

    /// Applies a delete with its original envelope. The caller holds the sync write guard.
    pub(super) async fn apply_tag_delete(
        &self,
        auth: &AuthContext,
        tag_id: TagId,
        envelope: &OpEnvelope,
        device_id: Option<&str>,
    ) -> Result<AppendSyncOpResult, SyncError> {
        let owner = auth.user_id;
        let before = self.hydrate_owned_tags(owner, tag_id).await?;
        if !before.workspace.tags.contains_key(&tag_id) {
            // A retry after restart no longer has a live tag to authorize. The owned
            // ancestry and matching deletion stamp prove this is an already-applied op.
            if device_id.is_some()
                && before.tag_parent_sources().contains_key(&tag_id)
                && before
                    .field_clocks
                    .get(&(EntityKind::Tag, tag_id.as_uuid(), FieldKey::Deleted))
                    .is_some_and(|stamp| stamp.op_id == envelope.op_id)
                && let Some(server_seq) = self.find_persisted_op_seq(owner, envelope.op_id).await?
            {
                return Ok(AppendSyncOpResult {
                    op_id: envelope.op_id,
                    server_seq: server_seq as i64,
                    status: SyncOpStatus::Duplicate,
                });
            }
            return Err(ShareError::NotFound("tag not found".into()).into());
        }
        if auth.forbid_hard_delete {
            return Err(
                ShareError::Forbidden("token cannot permanently delete tags".into()).into(),
            );
        }
        let refs = self.repo.list_tag_references(tag_id).await?;
        if refs
            .child_tag_ids
            .iter()
            .any(|id| !before.workspace.tags.contains_key(id))
        {
            return Err(tag_reference_denied());
        }
        let mut scopes = BTreeSet::from([user_scope_key(owner)]);
        self.collect_tag_reference_scopes(&refs, Some(owner), &mut scopes)
            .await?;

        let mut after = before.clone();
        let result = apply_remote_op(&mut after, envelope, SyncApplyContext::default());
        if let Some(err) = result.error {
            return Err(SyncError::Internal(format!(
                "tag deletion rejected: {}",
                err.message
            )));
        }
        let mut patch = tag_projection_patch(tag_id, &before, &after);
        patch.delete_tag = Some(refs);
        // If this tag already had a projected parent the override may be unchanged,
        // but the delete transaction requires the explicit declared ancestry.
        let parent = after
            .tag_parent_sources()
            .get(&tag_id)
            .copied()
            .ok_or_else(|| {
                SyncError::Internal("tag deletion did not retain the declared parent".into())
            })?;
        patch
            .parent_sources
            .insert(tag_id, TagParentSourceChange::Set(parent));
        let (committed, _) = self
            .commit_tag_projection(owner, tag_id, envelope, device_id, patch, Some(scopes))
            .await?;
        Ok(committed)
    }

    /// Applies a normal or late tag upsert with the same persisted ancestry as deletion.
    /// The caller holds the sync write guard.
    pub(super) async fn apply_tag_upsert(
        &self,
        owner: UserId,
        tag_id: TagId,
        parent_id: Option<TagId>,
        envelope: &OpEnvelope,
    ) -> Result<Result<(AppendSyncOpResult, Option<Timestamp>), ApiError>, SyncError> {
        let mut before = self.hydrate_owned_tags(owner, tag_id).await?;
        let deleted = before.is_purged(EntityKind::Tag, tag_id.as_uuid());
        if (!before.workspace.tags.contains_key(&tag_id)
            && self.repo.get_tag(tag_id).await?.is_some())
            || (deleted && !before.tag_parent_sources().contains_key(&tag_id))
        {
            return Ok(Err(ApiError::new(
                "permission_denied",
                "not authorized to mutate another user's tag",
            )));
        }
        if let Some(parent) =
            parent_id.filter(|id| *id != tag_id && !before.workspace.tags.contains_key(id))
        {
            self.load_entity_clocks(&mut before, EntityKind::Tag, parent.as_uuid())
                .await?;
            if !before.tag_parent_sources().contains_key(&parent)
                && self.repo.get_tag(parent).await?.is_none()
            {
                return Ok(Err(ApiError::new("not_found", "tag parent not found")));
            }
        }
        let mut after = before.clone();
        let result = apply_remote_op(&mut after, envelope, SyncApplyContext::default());
        if let Some(err) = result.error {
            return Ok(Err(err));
        }
        let mut patch = tag_projection_patch(tag_id, &before, &after);
        patch.upsert_tag = after.workspace.tags.get(&tag_id).cloned();
        // A v1 replica cannot project through a deleted ancestor, or see a late upsert
        // to the deleted tag at all. Hide these envelopes behind an atomic snapshot barrier.
        let needs_resync = deleted
            || before.tag_parent_sources().contains_key(&tag_id)
            || parent_id.is_some_and(|id| before.is_purged(EntityKind::Tag, id.as_uuid()));
        let scopes = needs_resync.then(|| BTreeSet::from([user_scope_key(owner)]));
        let (committed, received_at) = self
            .commit_tag_projection(owner, tag_id, envelope, None, patch, scopes)
            .await?;
        Ok(Ok((committed, (!needs_resync).then_some(received_at))))
    }

    /// Loads the owner's persisted tag merge state while the caller holds the snapshot guard.
    pub(super) async fn snapshot_tag_sync(
        &self,
        owner_id: UserId,
        live_tag_ids: impl Iterator<Item = TagId> + Send,
    ) -> Result<TagSyncMetadata, SyncError> {
        let parent_sources = self.repo.list_tag_parent_sources(owner_id).await?;
        // The source rows retain ownership after the materialized tag row is deleted.
        let targets: BTreeSet<_> = live_tag_ids.chain(parent_sources.keys().copied()).collect();
        let mut deletion_clocks = BTreeMap::new();
        let mut parent_clocks = BTreeMap::new();
        for id in targets {
            for clock in self
                .repo
                .get_field_clocks(EntityKind::Tag.as_str(), &id.to_string())
                .await?
            {
                let stamp = FieldStamp::new(clock.hlc_timestamp, 0, clock.actor_id, clock.op_id);
                match parse_field_key(&clock.field_name) {
                    Some(FieldKey::Deleted) => {
                        deletion_clocks.insert(id, stamp);
                    }
                    Some(FieldKey::ParentId) => {
                        parent_clocks.insert(id, stamp);
                    }
                    _ => {}
                }
            }
        }
        Ok(TagSyncMetadata {
            owner_id,
            deletion_clocks,
            parent_clocks,
            parent_sources,
        })
    }

    async fn hydrate_owned_tags(
        &self,
        owner: UserId,
        tag_id: TagId,
    ) -> Result<SyncState, SyncError> {
        let workspace = WorkspaceState {
            tags: self
                .repo
                .list_tags_by_owner(owner)
                .await?
                .into_iter()
                .map(|tag| (tag.id, tag))
                .collect(),
            ..WorkspaceState::default()
        };
        let sources = self.repo.list_tag_parent_sources(owner).await?;
        let targets: BTreeSet<_> = sources.keys().copied().chain([tag_id]).collect();
        let mut state = SyncState::from_workspace(workspace).with_tag_parent_sources(sources);
        for id in targets {
            self.load_entity_clocks(&mut state, EntityKind::Tag, id.as_uuid())
                .await?;
        }
        Ok(state)
    }

    async fn commit_tag_projection(
        &self,
        owner: UserId,
        tag_id: TagId,
        envelope: &OpEnvelope,
        device_id: Option<&str>,
        mut patch: TagSyncPatch,
        resync: Option<BTreeSet<String>>,
    ) -> Result<(AppendSyncOpResult, Timestamp), SyncError> {
        let scope_key = user_scope_key(owner);
        let received_at = now_timestamp();
        // Device identity belongs to the push batch, not the wire envelope. Keep it
        // alongside the original submitted delete in the private op-log payload.
        let payload_json = match device_id {
            Some(device_id) => serde_json::to_string(&SubmittedTagOp {
                envelope,
                device_id,
            }),
            None => serde_json::to_string(envelope),
        }
        .map_err(|err| SyncError::Internal(format!("failed to serialize tag op: {err}")))?;
        let op = NewSyncOp {
            op_id: envelope.op_id,
            scope_key,
            entity_type: EntityKind::Tag.as_str().into(),
            entity_id: tag_id.to_string(),
            actor_id: envelope.actor_id,
            actor_type: envelope.actor_type,
            client_timestamp: envelope.timestamp_ms,
            payload_json,
            received_at,
        };
        if let Some(mut scopes) = resync {
            // A reparented tag can be visible on a different shared item from the deleted tag.
            // These item rows aren't mutated, but their readers must refresh the tag projection.
            for id in patch
                .projected_parents
                .keys()
                .chain(patch.upsert_tag.iter().map(|tag| &tag.id))
            {
                let refs = self.repo.list_tag_references(*id).await?;
                self.collect_tag_reference_scopes(&refs, None, &mut scopes)
                    .await?;
            }
            // Remember affected users as well as containers: v1 live deltas have no cursor,
            // and a user can later lose or reacquire access to one of these containers.
            patch.resync_scopes = self
                .expand_member_fanout_scopes(scopes.into_iter().collect())
                .await?;
        }
        let committed = self.repo.commit_tag_sync_op(owner, &op, &patch).await?;
        if committed.status == SyncOpStatus::Applied && !patch.resync_scopes.is_empty() {
            self.realtime.publish_to_scopes(
                &patch.resync_scopes,
                LiveDeltaEvent::ResyncRequired {
                    reason: "tag_projection_changed".into(),
                },
            );
        }
        Ok((committed, received_at))
    }

    async fn collect_tag_reference_scopes(
        &self,
        refs: &TagReverseReferences,
        writer: Option<UserId>,
        scopes: &mut BTreeSet<String>,
    ) -> Result<(), SyncError> {
        let entities = refs
            .area_ids
            .iter()
            .copied()
            .map(EntityRef::Area)
            .chain(refs.project_ids.iter().copied().map(EntityRef::Project))
            .chain(refs.task_ids.iter().copied().map(EntityRef::Task));
        for entity in entities {
            if let Some(user) = writer
                && !self.acl.can_write_shared(user, entity).await?
            {
                return Err(tag_reference_denied());
            }
            let scope = match entity {
                EntityRef::Area(id) => area_scope_key(id),
                EntityRef::Project(id) => project_scope_key(id),
                EntityRef::Task(id) => {
                    let Some(task) = self.repo.get_task(id).await? else {
                        continue;
                    };
                    task.parent
                        .and_then(parent_scope_key)
                        .unwrap_or_else(|| user_scope_key(task.created_by))
                }
                _ => unreachable!("tag references are limited to areas, projects and tasks"),
            };
            scopes.insert(scope);
        }
        Ok(())
    }
}

fn tag_reference_denied() -> SyncError {
    ShareError::Forbidden("not authorized to remove every reference to this tag".into()).into()
}

fn tag_projection_patch(tag_id: TagId, before: &SyncState, after: &SyncState) -> TagSyncPatch {
    let sources = before.tag_parent_sources();
    let new_sources = after.tag_parent_sources();
    TagSyncPatch {
        projected_parents: after
            .workspace
            .tags
            .iter()
            .filter_map(|(&id, tag)| {
                (id != tag_id
                    && before
                        .workspace
                        .tags
                        .get(&id)
                        .is_some_and(|old| old.parent_id != tag.parent_id))
                .then_some((id, tag.parent_id))
            })
            .collect(),
        parent_sources: new_sources
            .iter()
            .filter_map(|(&id, &parent)| {
                (sources.get(&id) != Some(&parent))
                    .then_some((id, TagParentSourceChange::Set(parent)))
            })
            .chain(
                sources
                    .keys()
                    .filter(|id| !new_sources.contains_key(id))
                    .map(|&id| (id, TagParentSourceChange::Clear)),
            )
            .collect(),
        field_clocks: after
            .field_clocks
            .iter()
            .filter_map(|(key, stamp)| {
                let &(kind, id, field) = key;
                if kind != EntityKind::Tag
                    || id != tag_id.as_uuid()
                    || before.field_clocks.get(key) == Some(stamp)
                {
                    return None;
                }
                Some(FieldClock {
                    entity_type: kind.as_str().to_string(),
                    entity_id: id.to_string(),
                    field_name: field_key_to_str(field).to_string(),
                    hlc_timestamp: stamp.timestamp_ms,
                    actor_id: stamp.actor_id,
                    op_id: stamp.op_id,
                })
            })
            .collect(),
        ..TagSyncPatch::default()
    }
}
