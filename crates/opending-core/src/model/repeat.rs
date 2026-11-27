//! Repeat template domain entity and recurrence cadence definitions.

use serde::{Deserialize, Serialize};

use crate::calendar::{CalendarDate, LocalWallTime, Weekday};
use crate::model::ids::{RepeatTemplateId, Timestamp, UserId};
use crate::model::task::TaskParent;

/// Entity kind materialized by a [`RepeatTemplate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatTargetKind {
    /// Materializes a recurring [`crate::model::Task`].
    #[default]
    Task,
    /// Materializes a recurring [`crate::model::Project`].
    Project,
}

/// Scheduling semantics for generating the next repeat occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    /// Next occurrence follows a fixed calendar cadence independent of completion date.
    #[default]
    FixedSchedule,
    /// Next occurrence is scheduled relative to the completion date of the previous occurrence.
    AfterCompletion,
}

/// Day-of-month selection rule for monthly and yearly cadences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum MonthlyDayRule {
    /// Fixed day of month (`1..=31`, clamped to shorter months).
    DayOfMonth {
        /// Target day of month (`1..=31`).
        day: u8,
    },
    /// Nth weekday of month (`nth` in `1..=5`, e.g., 2nd Tuesday).
    NthWeekday {
        /// Target weekday.
        weekday: Weekday,
        /// Occurrence index within the month (`1..=5`).
        nth: u8,
    },
    /// Last occurrence of a weekday in the month (e.g., last Friday).
    LastWeekday {
        /// Target weekday.
        weekday: Weekday,
    },
}

/// Recurrence cadence definition.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "unit", rename_all = "snake_case")]
pub enum RepeatCadence {
    /// Repeats every `interval` days.
    Daily {
        /// Positive interval (`>= 1`).
        interval: u16,
    },
    /// Repeats every `interval` weeks on the selected `weekdays`.
    Weekly {
        /// Positive interval (`>= 1`).
        interval: u16,
        /// Selected weekdays within each active week.
        weekdays: Vec<Weekday>,
    },
    /// Repeats every `interval` months using `day_rule`.
    Monthly {
        /// Positive interval (`>= 1`).
        interval: u16,
        /// Rule selecting the day within the target month.
        day_rule: MonthlyDayRule,
    },
    /// Repeats every `interval` years in `month` (`1..=12`) using `day_rule`.
    Yearly {
        /// Positive interval (`>= 1`).
        interval: u16,
        /// Target calendar month (`1..=12`).
        month: u8,
        /// Rule selecting the day within the target month.
        day_rule: MonthlyDayRule,
    },
}

/// Rule and prototype defining recurring work and when new occurrences are materialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatTemplate {
    /// Unique template identifier.
    pub id: RepeatTemplateId,
    /// Target entity kind (`Task` or `Project`).
    pub target_kind: RepeatTargetKind,
    /// Prototype title copied onto materialized occurrences.
    pub title: String,
    /// Prototype Markdown notes copied onto materialized occurrences.
    pub notes: String,
    /// Optional structural parent assigned to materialized occurrences.
    pub parent: Option<TaskParent>,
    /// Fixed-schedule vs after-completion recurrence mode.
    pub mode: RepeatMode,
    /// Recurrence cadence.
    pub cadence: RepeatCadence,
    /// Optional deadline offset in days after each occurrence's start date.
    pub deadline_offset_days: Option<u16>,
    /// Optional local wall-clock reminder time attached to materialized occurrences.
    pub reminder_time: Option<LocalWallTime>,
    /// Optional inclusive end calendar date after which no occurrences are generated.
    pub end_date: Option<CalendarDate>,
    /// Whether generation is temporarily paused.
    pub paused: bool,
    /// Timestamp when this repeat template was permanently stopped.
    pub stopped_at: Option<Timestamp>,
    /// Creator user identifier.
    pub created_by: UserId,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
