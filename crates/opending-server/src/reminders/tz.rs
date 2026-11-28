//! IANA timezone and DST-safe reminder fire-time computation backed by `jiff`.
//!
//! Guarantees:
//! - **Spring-forward gap** (non-existent local wall time, e.g. `America/New_York` 2026-03-08 `02:30`):
//!   shifts cleanly to the **first valid instant after the gap** (`03:00:00-04:00` = `07:00:00Z`).
//! - **Fall-back overlap** (ambiguous local wall time, e.g. `America/New_York` 2026-11-01 `01:30`):
//!   fires **once** on the **first occurrence** (`01:30:00-04:00` = `05:30:00Z`).
//! - Deadlines never automatically generate reminders; callers must supply an explicit `Reminder`.

use jiff::Timestamp as JiffTimestamp;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};
use opending_core::{CalendarDate, IanaTz, LocalWallTime, Timestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned during IANA timezone resolution and fire-time calculation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TzError {
    /// Unrecognized or invalid IANA timezone identifier.
    #[error("unknown IANA timezone '{0}'")]
    UnknownTimezone(String),
    /// Invalid civil date/time components.
    #[error("invalid date/time components: {0}")]
    InvalidDateTime(String),
    /// Timestamp arithmetic overflow or out-of-range instant.
    #[error("timestamp out of supported range: {0}")]
    OutOfRange(String),
}

/// Supported snooze presets for reminder alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SnoozePreset {
    /// Snooze for 15 minutes from now.
    #[serde(rename = "15m")]
    Minutes15,
    /// Snooze for 1 hour from now.
    #[serde(rename = "1h")]
    Hours1,
    /// Snooze for 3 hours from now.
    #[serde(rename = "3h")]
    Hours3,
    /// Snooze until 09:00 local wall time tomorrow in the user's IANA timezone.
    #[serde(rename = "tomorrow_09_00", alias = "tomorrow")]
    Tomorrow0900,
}

/// Resolves an [`IanaTz`] string against the bundled IANA timezone database.
pub fn resolve_timezone(iana_tz: &IanaTz) -> Result<TimeZone, TzError> {
    TimeZone::get(iana_tz.as_str()).map_err(|_| TzError::UnknownTimezone(iana_tz.to_string()))
}

/// Converts `(start_date, local_wall_time, iana_tz)` into an exact UTC epoch millisecond instant.
///
/// - **Spring-forward gap**: returns the first valid instant after the DST gap (transition instant).
/// - **Fall-back overlap**: returns the first occurrence (`before` offset).
pub fn compute_fire_at_utc(
    start_date: CalendarDate,
    local_time: LocalWallTime,
    iana_tz: &IanaTz,
) -> Result<Timestamp, TzError> {
    let tz = resolve_timezone(iana_tz)?;
    let year = i16::try_from(start_date.year())
        .map_err(|_| TzError::OutOfRange(format!("year {} out of i16 range", start_date.year())))?;
    let month = i8::try_from(start_date.month())
        .map_err(|_| TzError::InvalidDateTime(format!("invalid month {}", start_date.month())))?;
    let day = i8::try_from(start_date.day())
        .map_err(|_| TzError::InvalidDateTime(format!("invalid day {}", start_date.day())))?;
    let hour = i8::try_from(local_time.hour())
        .map_err(|_| TzError::InvalidDateTime(format!("invalid hour {}", local_time.hour())))?;
    let minute = i8::try_from(local_time.minute())
        .map_err(|_| TzError::InvalidDateTime(format!("invalid minute {}", local_time.minute())))?;

    let dt = DateTime::new(year, month, day, hour, minute, 0, 0)
        .map_err(|err| TzError::InvalidDateTime(err.to_string()))?;

    let ambiguous = tz.to_ambiguous_timestamp(dt);
    let instant = match ambiguous.offset() {
        AmbiguousOffset::Unambiguous { offset } => offset
            .to_timestamp(dt)
            .map_err(|err| TzError::OutOfRange(err.to_string()))?,
        // Fall-back overlap: fire ONCE on the FIRST occurrence (pre-transition offset).
        AmbiguousOffset::Fold { before, .. } => before
            .to_timestamp(dt)
            .map_err(|err| TzError::OutOfRange(err.to_string()))?,
        // Spring-forward gap: shift cleanly to the first valid instant after the gap.
        AmbiguousOffset::Gap { before, after } => {
            let probe = after
                .to_timestamp(dt)
                .map_err(|err| TzError::OutOfRange(err.to_string()))?;
            if let Some(transition) = tz.following(probe).next() {
                transition.timestamp()
            } else {
                before
                    .to_timestamp(dt)
                    .map_err(|err| TzError::OutOfRange(err.to_string()))?
            }
        }
    };

    Ok(Timestamp(instant.as_millisecond()))
}

/// Computes the target UTC epoch millisecond wake instant for a [`SnoozePreset`].
pub fn compute_snooze_until(
    now_ms: Timestamp,
    preset: SnoozePreset,
    iana_tz: &IanaTz,
) -> Result<Timestamp, TzError> {
    const MS_PER_MINUTE: i64 = 60_000;
    const MS_PER_HOUR: i64 = 3_600_000;

    match preset {
        SnoozePreset::Minutes15 => now_ms
            .0
            .checked_add(15 * MS_PER_MINUTE)
            .map(Timestamp)
            .ok_or_else(|| TzError::OutOfRange("snooze 15m overflow".to_string())),
        SnoozePreset::Hours1 => now_ms
            .0
            .checked_add(MS_PER_HOUR)
            .map(Timestamp)
            .ok_or_else(|| TzError::OutOfRange("snooze 1h overflow".to_string())),
        SnoozePreset::Hours3 => now_ms
            .0
            .checked_add(3 * MS_PER_HOUR)
            .map(Timestamp)
            .ok_or_else(|| TzError::OutOfRange("snooze 3h overflow".to_string())),
        SnoozePreset::Tomorrow0900 => {
            let tz = resolve_timezone(iana_tz)?;
            let now_ts = JiffTimestamp::from_millisecond(now_ms.0)
                .map_err(|err| TzError::OutOfRange(err.to_string()))?;
            let local_today = tz.to_datetime(now_ts).date();
            let local_tomorrow = local_today
                .tomorrow()
                .map_err(|err| TzError::OutOfRange(err.to_string()))?;
            let tomorrow_cal = CalendarDate::new(
                i32::from(local_tomorrow.year()),
                u8::try_from(local_tomorrow.month())
                    .map_err(|_| TzError::OutOfRange("negative month".to_string()))?,
                u8::try_from(local_tomorrow.day())
                    .map_err(|_| TzError::OutOfRange("negative day".to_string()))?,
            )
            .map_err(|err| TzError::InvalidDateTime(err.to_string()))?;
            let nine_am = LocalWallTime::new(9, 0)
                .map_err(|err| TzError::InvalidDateTime(err.to_string()))?;
            compute_fire_at_utc(tomorrow_cal, nine_am, iana_tz)
        }
    }
}
