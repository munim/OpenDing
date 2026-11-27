//! Reminder domain entity and delivery state machine.

use serde::{Deserialize, Serialize};

use crate::calendar::{IanaTz, LocalWallTime};
use crate::model::ids::{ReminderId, TaskId, Timestamp};

/// Authoritative reminder delivery/acknowledgement state synchronized across devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReminderState {
    /// Awaiting scheduled delivery time.
    #[default]
    Pending,
    /// Delivered at the given UTC timestamp.
    Delivered {
        /// Delivery timestamp (UTC epoch ms).
        at: Timestamp,
    },
    /// Snoozed until the given UTC timestamp.
    Snoozed {
        /// Next delivery timestamp (UTC epoch ms).
        until: Timestamp,
    },
    /// Explicitly dismissed by the user.
    Dismissed {
        /// Dismissal timestamp (UTC epoch ms).
        at: Timestamp,
    },
}

/// Time-specific notification associated with a planned task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    /// Unique reminder identifier.
    pub id: ReminderId,
    /// Associated task identifier.
    pub task_id: TaskId,
    /// Local wall-clock time (`HH:MM`).
    pub time: LocalWallTime,
    /// IANA timezone used to resolve wall-clock time into an instant.
    pub timezone: IanaTz,
    /// Current delivery state.
    pub state: ReminderState,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
