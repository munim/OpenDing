# ADR 0004: Op-Log and Field-Level Merge Sync

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

OpenDing is local-first: edits must apply instantaneously offline on Web, Desktop, and CLI, and converge deterministically when devices reconnect. Coarse whole-entity overwrites lose concurrent edits (such as toggling completion on mobile while editing notes on desktop), while heavy document CRDTs add unnecessary complexity for structured task records.

## Decision

1. **Append-only operation log with idempotent `op_id`**: Clients emit fine-grained operations identified by globally unique `op_id` (UUIDv7) and HLC/server-ordered sequence checkpoints. Replaying or retrying an operation with an already-applied `op_id` is a strict no-op.
2. **Field-level merge semantics in `opending-core`**:
   - **Scalar fields** (title, start date, deadline, status, parent, heading, evening flag): deterministic Last-Write-Wins (LWW) per field using `(timestamp, actor_id, op_id)` tie-breaking.
   - **Markdown notes**: 3-way text merge against the last common base revision, falling back cleanly without silent data loss on conflicting concurrent hunks.
   - **Manual ordering**: Jittered fractional indexing (lexorank) with deterministic tie-breakers so concurrent inserts never collide or require global reindexing.
   - **Tombstone resurrection protection**: Explicit tombstones record permanent purge/deletion causality so stale offline edits cannot silently resurrect purged entities; recoverable Trash uses an explicit lifecycle state distinct from Logbook and permanent purge.
3. **Live delta transport**: Clients push batched ops and pull cursor-based deltas over HTTPS, supplemented by WebSocket or Server-Sent Events (SSE) for low-latency live delta push notifications.

## Consequences

- Offline edits work identically across all clients and merge without blocking UI interaction.
- Conflict resolution is deterministic, testable with property-based tests in `opending-core`, and independent of transport framing.
- Server storage persists both materialized projections for fast queries and compacted op-log history for delta catch-up.
