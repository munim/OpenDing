//! Hybrid Logical Clock (HLC) and deterministic LWW field stamps.
//!
//! Provides strictly ordered [`HlcTimestamp`] values, monotonic [`HlcClock`] with bounded
//! future-clock-drift protection, and [`FieldStamp`] tie-breaking tuples matching ADR-0004
//! (`(timestamp_ms, logical, actor_id, op_id)` / `(HlcTimestamp, ActorId, OpId)`).

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::model::{ActorId, OpId, Timestamp};
use crate::wire::OpEnvelope;

/// Default maximum tolerated forward clock drift for incoming remote HLC timestamps (60 seconds).
pub const DEFAULT_MAX_DRIFT_MS: u64 = 60_000;

/// Errors returned when advancing or receiving timestamps on an [`HlcClock`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HlcError {
    /// Incoming remote wall-clock timestamp exceeds local `now_ms + max_drift_ms`.
    #[error(
        "remote HLC wall_ms ({remote_wall_ms}) exceeds local now_ms ({local_now_ms}) by {drift_ms}ms (max allowed: {max_drift_ms}ms)"
    )]
    ClockDriftExceeded {
        /// Remote physical wall-clock milliseconds.
        remote_wall_ms: u64,
        /// Local physical wall-clock milliseconds.
        local_now_ms: u64,
        /// Observed positive drift in milliseconds.
        drift_ms: u64,
        /// Configured maximum allowed drift in milliseconds.
        max_drift_ms: u64,
    },

    /// Logical counter overflowed `u16::MAX` within the same millisecond.
    #[error("HLC logical counter overflow at wall_ms {wall_ms}")]
    LogicalOverflow {
        /// Wall-clock millisecond at which overflow occurred.
        wall_ms: u64,
    },
}

/// Hybrid Logical Clock timestamp with strict lexicographical total ordering
/// `(wall_ms, logical, node_id)`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct HlcTimestamp {
    /// Physical wall-clock component in UTC epoch milliseconds.
    pub wall_ms: u64,
    /// Logical causality counter for events within the same millisecond.
    pub logical: u16,
    /// Deterministic node/replica identifier breaking identical `(wall_ms, logical)` ties.
    pub node_id: u32,
}

impl HlcTimestamp {
    /// Constructs a new [`HlcTimestamp`].
    #[must_use]
    pub const fn new(wall_ms: u64, logical: u16, node_id: u32) -> Self {
        Self {
            wall_ms,
            logical,
            node_id,
        }
    }

    /// Constructs an [`HlcTimestamp`] from a domain [`Timestamp`], clamping negative values to `0`.
    #[must_use]
    pub const fn from_timestamp(ts: Timestamp, logical: u16, node_id: u32) -> Self {
        let wall_ms = if ts.0 <= 0 { 0 } else { ts.0 as u64 };
        Self {
            wall_ms,
            logical,
            node_id,
        }
    }

    /// Converts the physical wall-clock component back into a domain [`Timestamp`].
    #[must_use]
    pub const fn to_timestamp(self) -> Timestamp {
        let clamped = if self.wall_ms > i64::MAX as u64 {
            i64::MAX
        } else {
            self.wall_ms as i64
        };
        Timestamp::from_millis(clamped)
    }
}

impl fmt::Display for HlcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:013}-{:04x}-{:08x}",
            self.wall_ms, self.logical, self.node_id
        )
    }
}

/// Stateful Hybrid Logical Clock providing monotonic local ticking and bounded-drift remote merges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HlcClock {
    last: HlcTimestamp,
    max_drift_ms: u64,
}

impl Default for HlcClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl HlcClock {
    /// Creates a new [`HlcClock`] for `node_id` with [`DEFAULT_MAX_DRIFT_MS`] drift bound.
    #[must_use]
    pub const fn new(node_id: u32) -> Self {
        Self::with_max_drift(node_id, DEFAULT_MAX_DRIFT_MS)
    }

    /// Creates a new [`HlcClock`] with an explicit future-clock-drift tolerance in milliseconds.
    #[must_use]
    pub const fn with_max_drift(node_id: u32, max_drift_ms: u64) -> Self {
        Self {
            last: HlcTimestamp::new(0, 0, node_id),
            max_drift_ms,
        }
    }

    /// Restores an [`HlcClock`] from a previously persisted [`HlcTimestamp`].
    #[must_use]
    pub const fn from_state(last: HlcTimestamp, max_drift_ms: u64) -> Self {
        Self { last, max_drift_ms }
    }

    /// Returns this clock's replica `node_id`.
    #[must_use]
    pub const fn node_id(&self) -> u32 {
        self.last.node_id
    }

    /// Returns the most recently generated or received [`HlcTimestamp`].
    #[must_use]
    pub const fn last(&self) -> HlcTimestamp {
        self.last
    }

    /// Returns the configured maximum future drift in milliseconds.
    #[must_use]
    pub const fn max_drift_ms(&self) -> u64 {
        self.max_drift_ms
    }

    /// Generates the next strictly monotonic [`HlcTimestamp`] for a local event at `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> Result<HlcTimestamp, HlcError> {
        let (wall_ms, logical) = if now_ms > self.last.wall_ms {
            (now_ms, 0)
        } else {
            let next_logical =
                self.last
                    .logical
                    .checked_add(1)
                    .ok_or(HlcError::LogicalOverflow {
                        wall_ms: self.last.wall_ms,
                    })?;
            (self.last.wall_ms, next_logical)
        };

        self.last = HlcTimestamp::new(wall_ms, logical, self.last.node_id);
        Ok(self.last)
    }

    /// Computes the next [`HlcTimestamp`] for a `remote` timestamp at local time `now_ms`
    /// without mutating this clock.
    ///
    /// Useful for read-only pre-flight drift and overflow validation before committing an op.
    pub fn preview_receive(
        &self,
        remote: HlcTimestamp,
        now_ms: u64,
    ) -> Result<HlcTimestamp, HlcError> {
        if let Some(drift_ms) = remote.wall_ms.checked_sub(now_ms)
            && drift_ms > self.max_drift_ms
        {
            return Err(HlcError::ClockDriftExceeded {
                remote_wall_ms: remote.wall_ms,
                local_now_ms: now_ms,
                drift_ms,
                max_drift_ms: self.max_drift_ms,
            });
        }

        let max_wall = self.last.wall_ms.max(remote.wall_ms).max(now_ms);
        let next_logical = if max_wall == self.last.wall_ms && max_wall == remote.wall_ms {
            self.last
                .logical
                .max(remote.logical)
                .checked_add(1)
                .ok_or(HlcError::LogicalOverflow { wall_ms: max_wall })?
        } else if max_wall == self.last.wall_ms {
            self.last
                .logical
                .checked_add(1)
                .ok_or(HlcError::LogicalOverflow { wall_ms: max_wall })?
        } else if max_wall == remote.wall_ms {
            remote
                .logical
                .checked_add(1)
                .ok_or(HlcError::LogicalOverflow { wall_ms: max_wall })?
        } else {
            0
        };

        Ok(HlcTimestamp::new(max_wall, next_logical, self.last.node_id))
    }

    /// Merges a `remote` [`HlcTimestamp`] observed at local physical time `now_ms`.
    ///
    /// Rejects timestamps whose `remote.wall_ms` is more than `max_drift_ms` ahead of `now_ms`,
    /// and advances the local clock so the returned timestamp is strictly greater than both
    /// the previous local state and `remote` on `(wall_ms, logical)`.
    pub fn receive(&mut self, remote: HlcTimestamp, now_ms: u64) -> Result<HlcTimestamp, HlcError> {
        let next = self.preview_receive(remote, now_ms)?;
        self.last = next;
        Ok(self.last)
    }

    /// Advances the clock's high-water mark deterministically when replaying persisted ops
    /// without checking wall-clock drift against current host time.
    pub fn observe_deterministic(&mut self, remote: HlcTimestamp) {
        if remote.wall_ms > self.last.wall_ms {
            self.last = HlcTimestamp::new(remote.wall_ms, remote.logical, self.last.node_id);
        } else if remote.wall_ms == self.last.wall_ms && remote.logical > self.last.logical {
            self.last = HlcTimestamp::new(self.last.wall_ms, remote.logical, self.last.node_id);
        }
    }
}

/// Deterministic LWW field version stamp ordered by
/// `(timestamp_ms, logical, actor_id, op_id, node_id)`.
///
/// Aligns with ADR-0004 (`(timestamp, actor_id, op_id)`) while supporting full HLC
/// logical counters and node identifiers when present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldStamp {
    /// Physical timestamp in UTC epoch milliseconds.
    pub timestamp_ms: Timestamp,
    /// HLC logical causality counter (`0` when derived from wire envelopes without HLC metadata).
    pub logical: u16,
    /// Optional HLC node identifier (`0` when derived from wire envelopes without HLC metadata).
    pub node_id: u32,
    /// Actor that authored this field write.
    pub actor_id: ActorId,
    /// Unique operation identifier guaranteeing strict total ordering.
    pub op_id: OpId,
}

impl FieldStamp {
    /// Creates a [`FieldStamp`] from explicit components.
    #[must_use]
    pub const fn new(
        timestamp_ms: Timestamp,
        logical: u16,
        actor_id: ActorId,
        op_id: OpId,
    ) -> Self {
        Self {
            timestamp_ms,
            logical,
            node_id: 0,
            actor_id,
            op_id,
        }
    }

    /// Creates a [`FieldStamp`] from an [`HlcTimestamp`], [`ActorId`], and [`OpId`].
    #[must_use]
    pub const fn from_hlc(hlc: HlcTimestamp, actor_id: ActorId, op_id: OpId) -> Self {
        Self {
            timestamp_ms: hlc.to_timestamp(),
            logical: hlc.logical,
            node_id: hlc.node_id,
            actor_id,
            op_id,
        }
    }

    /// Derives a deterministic [`FieldStamp`] from a wire [`OpEnvelope`].
    #[must_use]
    pub const fn from_envelope(envelope: &OpEnvelope) -> Self {
        Self {
            timestamp_ms: envelope.timestamp_ms,
            logical: 0,
            node_id: 0,
            actor_id: envelope.actor_id,
            op_id: envelope.op_id,
        }
    }

    /// Constructs a baseline stamp for an entity hydrated from a snapshot at `timestamp_ms`.
    ///
    /// Uses nil UUIDs for `actor_id` and `op_id` so any real operation at `>= timestamp_ms`
    /// deterministically wins ties, while strictly older operations lose.
    #[must_use]
    pub const fn initial(timestamp_ms: Timestamp) -> Self {
        Self {
            timestamp_ms,
            logical: 0,
            node_id: 0,
            actor_id: ActorId::from_uuid(Uuid::nil()),
            op_id: OpId::from_uuid(Uuid::nil()),
        }
    }

    /// Returns the corresponding [`HlcTimestamp`].
    #[must_use]
    pub const fn hlc(self) -> HlcTimestamp {
        HlcTimestamp::from_timestamp(self.timestamp_ms, self.logical, self.node_id)
    }

    /// Returns the canonical comparison key tuple.
    #[must_use]
    const fn sort_key(self) -> (Timestamp, u16, ActorId, OpId, u32) {
        (
            self.timestamp_ms,
            self.logical,
            self.actor_id,
            self.op_id,
            self.node_id,
        )
    }
}

impl Ord for FieldStamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for FieldStamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
