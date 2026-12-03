//! Offline-first sync engine for `opending-core`.
//!
//! Implements ADR-0004 deterministic synchronization primitives in pure, zero-heavy-dependency
//! Rust compatible with native targets and `wasm32-unknown-unknown`:
//!
//! - [`hlc`]: Hybrid Logical Clock ([`HlcTimestamp`], [`HlcClock`]) with bounded future-drift
//!   guards and deterministic [`FieldStamp`] tie-breaking.
//! - [`notes_merge`]: Pure-Rust Myers/LCS 3-way line-aware Markdown note merge
//!   ([`merge_notes_3way`], [`NoteMergeState`]) and SHA-256 content hashing ([`note_hash`]).
//! - [`merge`]: Per-field LWW merge engine ([`SyncState`], [`apply_remote_ops`]), tombstone
//!   resurrection protection & compaction, lexorank tie-breaking, RBAC, and Personal Today
//!   Overlay isolation.

pub mod hlc;
pub mod merge;
pub mod notes_merge;

pub use hlc::{DEFAULT_MAX_DRIFT_MS, FieldStamp, HlcClock, HlcError, HlcTimestamp};
pub use merge::{
    DEFAULT_TOMBSTONE_RETENTION_DAYS, EntityKind, FieldKey, MS_PER_DAY, OpApplyResult,
    ProjectCompletionCapture, SyncApplyContext, SyncState, TombstoneRecord, UndoProjectCompletion,
    apply_remote_op, apply_remote_ops, compare_order_entries, order_entity_uuid, plan_entity_uuid,
};
pub use notes_merge::{
    CONFLICT_END_MARKER, CONFLICT_SEPARATOR_MARKER, CONFLICT_START_MARKER, NoteMergeResult,
    NoteMergeState, merge_notes_3way, note_hash, note_hash_hex,
};

#[cfg(test)]
mod tests;
