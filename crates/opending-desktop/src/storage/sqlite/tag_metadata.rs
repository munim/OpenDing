//! Adapter for SyncState's existing serialized parent sources. This is native
//! storage metadata, not a server wire format. Keep the private core field's
//! representation confined here until core offers a typed persistence API.

use std::collections::BTreeMap;

use opending_core::{
    DomainError, ShareRole, ShareScope, TagId, TaskParent, UserId,
    reducer::WorkspaceState,
    sync::{EntityKind, FieldKey, SyncState, TombstoneRecord},
    wire::TagSyncMetadata,
};

pub(super) fn restore_snapshot_tags(mut state: SyncState, metadata: TagSyncMetadata) -> SyncState {
    for (tag, stamp) in metadata.deletion_clocks {
        let key = (EntityKind::Tag, tag.as_uuid());
        state
            .field_clocks
            .insert((key.0, key.1, FieldKey::Deleted), stamp);
        state.tombstones.insert(
            key,
            TombstoneRecord {
                trashed_at: None,
                purged_at: Some(stamp.timestamp_ms),
                tombstone_hlc: stamp.hlc(),
            },
        );
    }
    for (tag, stamp) in metadata.parent_clocks {
        state
            .field_clocks
            .insert((EntityKind::Tag, tag.as_uuid(), FieldKey::ParentId), stamp);
    }
    state.with_tag_parent_sources(metadata.parent_sources)
}

// Best-effort local guard, not an ACL: only the server knows all reverse references and owners.
pub(super) fn require_private_delete(
    workspace: &WorkspaceState,
    tag: TagId,
    local_user: Option<UserId>,
    server_user: Option<UserId>,
) -> Result<(), DomainError> {
    let foreign =
        |user| server_user.is_some() && server_user != Some(user) && local_user != Some(user);
    let shared = |scope| {
        workspace.share_grants.values().any(|grant| {
            grant.scope == scope && (grant.role != ShareRole::Owner || foreign(grant.user_id))
        })
    };
    let shared_area = |id| {
        shared(ShareScope::Area(id))
            || workspace
                .areas
                .get(&id)
                .is_some_and(|a| foreign(a.created_by))
    };
    let shared_project = |id| {
        shared(ShareScope::Project(id))
            || workspace
                .projects
                .get(&id)
                .is_some_and(|p| foreign(p.created_by) || p.area_id.is_some_and(shared_area))
    };
    if workspace
        .areas
        .values()
        .any(|a| a.tag_ids.contains(&tag) && shared_area(a.id))
        || workspace
            .projects
            .values()
            .any(|p| p.tag_ids.contains(&tag) && shared_project(p.id))
        || workspace.tasks.values().any(|t| {
            t.tag_ids.contains(&tag)
                && match t.parent {
                    Some(TaskParent::Area(id)) => shared_area(id),
                    Some(TaskParent::Project { project_id, .. }) => shared_project(project_id),
                    None => foreign(t.created_by),
                }
        })
    {
        return Err(DomainError::InvalidTransition(
            "cannot delete a tag used in a shared scope".into(),
        ));
    }
    Ok(())
}
use serde::ser::{Error as _, Impossible, Serialize, SerializeStruct, Serializer};

pub(super) type TagParentSources = BTreeMap<TagId, Option<TagId>>;
const PARENT_SOURCES: &str = "tag_parent_sources";

pub(super) fn hydrate_workspace(
    workspace: WorkspaceState,
    sources: TagParentSources,
) -> Result<SyncState, DomainError> {
    let seeded = SyncState::from_workspace(workspace);
    if sources.is_empty() {
        return Ok(seeded);
    }

    let mut metadata = serde_json::to_value(SyncState::new())?;
    metadata[PARENT_SOURCES] = serde_json::to_value(sources)?;
    let mut state: SyncState = serde_json::from_value(metadata)?;
    state.workspace = seeded.workspace;
    state.field_clocks = seeded.field_clocks;
    state.tombstones = seeded.tombstones;
    state.note_states = seeded.note_states;
    Ok(state)
}

pub(super) fn tag_parent_sources(state: &SyncState) -> Result<TagParentSources, DomainError> {
    Ok(state.serialize(CaptureParentSources::default())?)
}

// A full JSON round trip cannot represent SyncState's composite map keys. Read
// only the named field and skip the other fields without locking their formats
// to the SQLite adapter or cloning the workspace.
#[derive(Default)]
struct CaptureParentSources(TagParentSources);

type Unsupported = Impossible<TagParentSources, serde_json::Error>;

macro_rules! unsupported_shape {
    ($($method:ident $(<$t:ident>)? ($($arg:ident: $arg_ty:ty),*) -> $output:ty;)*) => {$(
        fn $method $(<$t: ?Sized + Serialize>)?(self, $($arg: $arg_ty),*) -> Result<$output, Self::Error> {
            Err(Self::Error::custom("expected a SyncState struct"))
        }
    )*};
}

impl Serializer for CaptureParentSources {
    type Ok = TagParentSources;
    type Error = serde_json::Error;
    type SerializeSeq = Unsupported;
    type SerializeTuple = Unsupported;
    type SerializeTupleStruct = Unsupported;
    type SerializeTupleVariant = Unsupported;
    type SerializeMap = Unsupported;
    type SerializeStruct = Self;
    type SerializeStructVariant = Unsupported;

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self, Self::Error> {
        Ok(self)
    }

    unsupported_shape! {
        serialize_bool(_value: bool) -> Self::Ok;
        serialize_i8(_value: i8) -> Self::Ok;
        serialize_i16(_value: i16) -> Self::Ok;
        serialize_i32(_value: i32) -> Self::Ok;
        serialize_i64(_value: i64) -> Self::Ok;
        serialize_u8(_value: u8) -> Self::Ok;
        serialize_u16(_value: u16) -> Self::Ok;
        serialize_u32(_value: u32) -> Self::Ok;
        serialize_u64(_value: u64) -> Self::Ok;
        serialize_f32(_value: f32) -> Self::Ok;
        serialize_f64(_value: f64) -> Self::Ok;
        serialize_char(_value: char) -> Self::Ok;
        serialize_str(_value: &str) -> Self::Ok;
        serialize_bytes(_value: &[u8]) -> Self::Ok;
        serialize_none() -> Self::Ok;
        serialize_some<T>(_value: &T) -> Self::Ok;
        serialize_unit() -> Self::Ok;
        serialize_unit_struct(_name: &'static str) -> Self::Ok;
        serialize_unit_variant(_name: &'static str, _index: u32, _variant: &'static str) -> Self::Ok;
        serialize_newtype_struct<T>(_name: &'static str, _value: &T) -> Self::Ok;
        serialize_newtype_variant<T>(_name: &'static str, _index: u32, _variant: &'static str, _value: &T) -> Self::Ok;
        serialize_seq(_len: Option<usize>) -> Self::SerializeSeq;
        serialize_tuple(_len: usize) -> Self::SerializeTuple;
        serialize_tuple_struct(_name: &'static str, _len: usize) -> Self::SerializeTupleStruct;
        serialize_tuple_variant(_name: &'static str, _index: u32, _variant: &'static str, _len: usize) -> Self::SerializeTupleVariant;
        serialize_map(_len: Option<usize>) -> Self::SerializeMap;
        serialize_struct_variant(_name: &'static str, _index: u32, _variant: &'static str, _len: usize) -> Self::SerializeStructVariant;
    }
}

impl SerializeStruct for CaptureParentSources {
    type Ok = TagParentSources;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        if key == PARENT_SOURCES {
            self.0 = serde_json::from_value(serde_json::to_value(value)?)?;
        }
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.0)
    }
}
