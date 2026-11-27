//! Date-only calendar primitives, local wall-clock time, IANA timezones, and
//! deterministic UUIDv5 occurrence ID generation.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use uuid::Uuid;

use crate::error::DomainError;
use crate::model::ids::{RepeatTemplateId, TaskId};

/// Fixed OpenDing UUIDv5 namespace for deterministic repeat occurrence IDs.
pub const OPENDING_OCCURRENCE_NAMESPACE: Uuid = Uuid::from_bytes([
    0xa7, 0xe3, 0xf1, 0xc0, 0x8b, 0x2d, 0x4e, 0x5a, 0x9c, 0x1f, 0x2d, 0x4e, 0x6f, 0x8a, 0x0b, 0x1c,
]);

/// Returns `true` if `year` is a Gregorian leap year.
#[must_use]
pub const fn is_leap_year(year: i32) -> bool {
    (year.rem_euclid(4) == 0 && year.rem_euclid(100) != 0) || year.rem_euclid(400) == 0
}

/// Returns the number of days in `month` (`1..=12`) of `year`, or `0` if `month` is out of range.
#[must_use]
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Day of the week (Monday through Sunday).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    /// Monday.
    Mon,
    /// Tuesday.
    Tue,
    /// Wednesday.
    Wed,
    /// Thursday.
    Thu,
    /// Friday.
    Fri,
    /// Saturday.
    Sat,
    /// Sunday.
    Sun,
}

impl Weekday {
    /// Zero-based index where Monday = `0` and Sunday = `6`.
    #[must_use]
    pub const fn index_from_monday(self) -> u8 {
        match self {
            Self::Mon => 0,
            Self::Tue => 1,
            Self::Wed => 2,
            Self::Thu => 3,
            Self::Fri => 4,
            Self::Sat => 5,
            Self::Sun => 6,
        }
    }

    /// ISO weekday number where Monday = `1` and Sunday = `7`.
    #[must_use]
    pub const fn number_from_monday(self) -> u8 {
        self.index_from_monday() + 1
    }

    #[must_use]
    const fn from_index_from_monday(idx: u8) -> Self {
        match idx % 7 {
            0 => Self::Mon,
            1 => Self::Tue,
            2 => Self::Wed,
            3 => Self::Thu,
            4 => Self::Fri,
            5 => Self::Sat,
            _ => Self::Sun,
        }
    }
}

/// Timezone-independent Gregorian calendar date (`YYYY-MM-DD`).
///
/// Serializes strictly as an ISO 8601 date string (`YYYY-MM-DD`) and never as a UTC timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CalendarDate {
    year: i32,
    month: u8,
    day: u8,
}

impl CalendarDate {
    /// Constructs a validated Gregorian [`CalendarDate`].
    pub fn new(year: i32, month: u8, day: u8) -> Result<Self, DomainError> {
        if !(0..=9999).contains(&year) {
            return Err(DomainError::InvalidDate { year, month, day });
        }
        let max_day = days_in_month(year, month);
        if max_day == 0 || day == 0 || day > max_day {
            return Err(DomainError::InvalidDate { year, month, day });
        }
        Ok(Self { year, month, day })
    }

    /// Returns the calendar year.
    #[must_use]
    pub const fn year(&self) -> i32 {
        self.year
    }

    /// Returns the calendar month (`1..=12`).
    #[must_use]
    pub const fn month(&self) -> u8 {
        self.month
    }

    /// Returns the calendar day of month (`1..=31`).
    #[must_use]
    pub const fn day(&self) -> u8 {
        self.day
    }

    /// Returns the [`CalendarDate`] shifted by `days` (positive or negative).
    ///
    /// Returns [`DomainError::InvalidDate`] if the result falls outside `0000-01-01..=9999-12-31`.
    pub fn add_days(&self, days: i32) -> Result<Self, DomainError> {
        let ordinal = days_from_civil(self.year, self.month, self.day) + i64::from(days);
        let (year, month, day) = civil_from_days(ordinal);
        Self::new(year, month, day)
    }

    /// Returns the signed day difference `self - other`.
    #[must_use]
    pub fn days_since(&self, other: Self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
            - days_from_civil(other.year, other.month, other.day)
    }

    /// Returns the [`CalendarDate`] shifted by `months` (positive or negative),
    /// clamping the day to the target month's length (e.g., Jan 31 + 1 month -> Feb 28/29).
    ///
    /// Returns [`DomainError::InvalidDate`] if the result falls outside `0000-01-01..=9999-12-31`.
    pub fn add_months_clamped(&self, months: i32) -> Result<Self, DomainError> {
        let total_months =
            i64::from(self.year) * 12 + i64::from(self.month - 1) + i64::from(months);
        let new_year_i64 = total_months.div_euclid(12);
        let new_month = (total_months.rem_euclid(12) + 1) as u8;
        let Ok(new_year) = i32::try_from(new_year_i64) else {
            return Err(DomainError::InvalidDate {
                year: if new_year_i64 < 0 { i32::MIN } else { i32::MAX },
                month: new_month,
                day: self.day,
            });
        };
        let new_day = self.day.min(days_in_month(new_year, new_month));
        Self::new(new_year, new_month, new_day)
    }

    /// Returns the day of the week for this date.
    #[must_use]
    pub fn weekday(&self) -> Weekday {
        // 1970-01-01 (day 0) was Thursday (index 3 from Monday).
        let idx = (days_from_civil(self.year, self.month, self.day) + 3).rem_euclid(7) as u8;
        Weekday::from_index_from_monday(idx)
    }

    /// Returns the `nth` (`1..=5`) occurrence of `weekday` in the given `year` and `month`.
    #[must_use]
    pub fn nth_weekday_of_month(year: i32, month: u8, weekday: Weekday, nth: u8) -> Option<Self> {
        nth_weekday_of_month(year, month, weekday, nth)
    }

    /// Returns the last occurrence of `weekday` in the given `year` and `month`.
    #[must_use]
    pub fn last_weekday_of_month(year: i32, month: u8, weekday: Weekday) -> Option<Self> {
        last_weekday_of_month(year, month, weekday)
    }
}

/// Returns the `nth` (`1..=5`) occurrence of `weekday` in `year`/`month`.
#[must_use]
pub fn nth_weekday_of_month(
    year: i32,
    month: u8,
    weekday: Weekday,
    nth: u8,
) -> Option<CalendarDate> {
    if !(1..=5).contains(&nth) {
        return None;
    }
    let first = CalendarDate::new(year, month, 1).ok()?;
    let first_idx = first.weekday().index_from_monday();
    let target_idx = weekday.index_from_monday();
    let offset = (target_idx + 7 - first_idx) % 7;
    let day = 1 + offset + 7 * (nth - 1);
    CalendarDate::new(year, month, day).ok()
}

/// Returns the last occurrence of `weekday` in `year`/`month`.
#[must_use]
pub fn last_weekday_of_month(year: i32, month: u8, weekday: Weekday) -> Option<CalendarDate> {
    let last_day = days_in_month(year, month);
    if last_day == 0 {
        return None;
    }
    let last = CalendarDate::new(year, month, last_day).ok()?;
    let last_idx = last.weekday().index_from_monday();
    let target_idx = weekday.index_from_monday();
    let back_offset = (last_idx + 7 - target_idx) % 7;
    CalendarDate::new(year, month, last_day - back_offset).ok()
}

impl fmt::Display for CalendarDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for CalendarDate {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return Err(DomainError::InvalidDateFormat(s.to_string()));
        }
        if !bytes[0..4].iter().all(u8::is_ascii_digit)
            || !bytes[5..7].iter().all(u8::is_ascii_digit)
            || !bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            return Err(DomainError::InvalidDateFormat(s.to_string()));
        }
        let year = s[0..4]
            .parse::<i32>()
            .map_err(|_| DomainError::InvalidDateFormat(s.to_string()))?;
        let month = s[5..7]
            .parse::<u8>()
            .map_err(|_| DomainError::InvalidDateFormat(s.to_string()))?;
        let day = s[8..10]
            .parse::<u8>()
            .map_err(|_| DomainError::InvalidDateFormat(s.to_string()))?;
        Self::new(year, month, day)
    }
}

impl Serialize for CalendarDate {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for CalendarDate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

/// Howard Hinnant's civil-to-days conversion (Unix epoch 1970-01-01 = 0).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil conversion (Unix epoch 1970-01-01 = 0).
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u8, d as u8)
}

/// Local wall-clock time (`HH:MM`, 24-hour clock, `00:00..=23:59`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalWallTime {
    hour: u8,
    minute: u8,
}

impl LocalWallTime {
    /// Constructs a validated [`LocalWallTime`].
    pub fn new(hour: u8, minute: u8) -> Result<Self, DomainError> {
        if hour > 23 || minute > 59 {
            return Err(DomainError::InvalidTime { hour, minute });
        }
        Ok(Self { hour, minute })
    }

    /// Returns the hour (`0..=23`).
    #[must_use]
    pub const fn hour(&self) -> u8 {
        self.hour
    }

    /// Returns the minute (`0..=59`).
    #[must_use]
    pub const fn minute(&self) -> u8 {
        self.minute
    }
}

impl fmt::Display for LocalWallTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl FromStr for LocalWallTime {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        if bytes.len() != 5 || bytes[2] != b':' {
            return Err(DomainError::InvalidTimeFormat(s.to_string()));
        }
        if !bytes[0..2].iter().all(u8::is_ascii_digit)
            || !bytes[3..5].iter().all(u8::is_ascii_digit)
        {
            return Err(DomainError::InvalidTimeFormat(s.to_string()));
        }
        let hour = s[0..2]
            .parse::<u8>()
            .map_err(|_| DomainError::InvalidTimeFormat(s.to_string()))?;
        let minute = s[3..5]
            .parse::<u8>()
            .map_err(|_| DomainError::InvalidTimeFormat(s.to_string()))?;
        Self::new(hour, minute)
    }
}

impl Serialize for LocalWallTime {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for LocalWallTime {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

/// Validated non-empty IANA timezone identifier (e.g., `"UTC"`, `"America/New_York"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct IanaTz(String);

impl IanaTz {
    /// Constructs a validated non-empty [`IanaTz`].
    pub fn new(tz: impl Into<String>) -> Result<Self, DomainError> {
        let tz = tz.into();
        if tz.is_empty() || tz.chars().any(char::is_whitespace) {
            return Err(DomainError::InvalidTimezone(tz));
        }
        Ok(Self(tz))
    }

    /// Returns the timezone string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IanaTz {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for IanaTz {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for IanaTz {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl<'de> Deserialize<'de> for IanaTz {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(de::Error::custom)
    }
}

/// Generates a deterministic UUIDv5 [`TaskId`] for a materialized repeat occurrence.
#[must_use]
pub fn deterministic_occurrence_uuid(
    template_id: RepeatTemplateId,
    occurrence_date: CalendarDate,
) -> TaskId {
    let name = format!("{template_id}:{occurrence_date}");
    TaskId::from_uuid(Uuid::new_v5(
        &OPENDING_OCCURRENCE_NAMESPACE,
        name.as_bytes(),
    ))
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use uuid::{Uuid, Version};

    use super::*;

    #[test]
    fn leap_year_rules() {
        assert!(is_leap_year(2000));
        assert!(is_leap_year(2024));
        assert!(is_leap_year(2400));
        assert!(!is_leap_year(1900));
        assert!(!is_leap_year(2100));
        assert!(!is_leap_year(2025));
    }

    #[test]
    fn days_in_month_and_feb29_validation() {
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(days_in_month(2026, 4), 30);
        assert_eq!(days_in_month(2026, 12), 31);
        assert_eq!(days_in_month(2026, 0), 0);
        assert_eq!(days_in_month(2026, 13), 0);

        assert!(CalendarDate::new(2000, 2, 29).is_ok());
        assert!(CalendarDate::new(2024, 2, 29).is_ok());
        assert!(matches!(
            CalendarDate::new(1900, 2, 29),
            Err(DomainError::InvalidDate {
                year: 1900,
                month: 2,
                day: 29
            })
        ));
        assert!(CalendarDate::new(2100, 2, 29).is_err());
        assert!(CalendarDate::new(2025, 2, 29).is_err());
        assert!(CalendarDate::new(2026, 4, 31).is_err());
        assert!(CalendarDate::new(2026, 0, 1).is_err());
        assert!(CalendarDate::new(2026, 13, 1).is_err());
        assert!(CalendarDate::new(-1, 1, 1).is_err());
        assert!(CalendarDate::new(10_000, 1, 1).is_err());
    }

    #[test]
    fn calendar_date_strict_iso_serde_and_parse() {
        let d = CalendarDate::new(2026, 11, 27).unwrap();
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, "\"2026-11-27\"");
        let parsed: CalendarDate = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, d);
        assert_eq!(d.to_string(), "2026-11-27");
        assert_eq!(CalendarDate::from_str("2026-11-27").unwrap(), d);

        // Must reject UTC timestamps, unpadded forms, and invalid calendar dates.
        assert!(serde_json::from_str::<CalendarDate>("\"2026-11-27T00:00:00Z\"").is_err());
        assert!(serde_json::from_str::<CalendarDate>("\"2026-1-5\"").is_err());
        assert!(serde_json::from_str::<CalendarDate>("\"2025-02-29\"").is_err());
        assert!(CalendarDate::from_str("not-a-date").is_err());
    }

    #[test]
    fn add_days_and_year_rollover() {
        let dec31 = CalendarDate::new(2025, 12, 31).unwrap();
        assert_eq!(
            dec31.add_days(1).unwrap(),
            CalendarDate::new(2026, 1, 1).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2026, 1, 1).unwrap().add_days(-1).unwrap(),
            dec31
        );

        let feb28_leap = CalendarDate::new(2024, 2, 28).unwrap();
        assert_eq!(
            feb28_leap.add_days(1).unwrap(),
            CalendarDate::new(2024, 2, 29).unwrap()
        );
        assert_eq!(
            feb28_leap.add_days(2).unwrap(),
            CalendarDate::new(2024, 3, 1).unwrap()
        );

        let feb28_non_leap = CalendarDate::new(2025, 2, 28).unwrap();
        assert_eq!(
            feb28_non_leap.add_days(1).unwrap(),
            CalendarDate::new(2025, 3, 1).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2025, 3, 1).unwrap().add_days(-1).unwrap(),
            feb28_non_leap
        );

        assert_eq!(
            CalendarDate::new(2026, 1, 1)
                .unwrap()
                .days_since(CalendarDate::new(2025, 1, 1).unwrap()),
            365
        );
        assert_eq!(
            CalendarDate::new(2025, 1, 1)
                .unwrap()
                .days_since(CalendarDate::new(2024, 1, 1).unwrap()),
            366
        );
    }

    #[test]
    fn add_months_clamped_edge_cases() {
        // Jan 31 + 1 month -> Feb 28 (non-leap) or Feb 29 (leap).
        assert_eq!(
            CalendarDate::new(2025, 1, 31)
                .unwrap()
                .add_months_clamped(1)
                .unwrap(),
            CalendarDate::new(2025, 2, 28).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2024, 1, 31)
                .unwrap()
                .add_months_clamped(1)
                .unwrap(),
            CalendarDate::new(2024, 2, 29).unwrap()
        );

        // Negative month math and year rollover.
        assert_eq!(
            CalendarDate::new(2025, 3, 31)
                .unwrap()
                .add_months_clamped(-1)
                .unwrap(),
            CalendarDate::new(2025, 2, 28).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2024, 3, 31)
                .unwrap()
                .add_months_clamped(-1)
                .unwrap(),
            CalendarDate::new(2024, 2, 29).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2025, 1, 15)
                .unwrap()
                .add_months_clamped(-1)
                .unwrap(),
            CalendarDate::new(2024, 12, 15).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2025, 1, 15)
                .unwrap()
                .add_months_clamped(-13)
                .unwrap(),
            CalendarDate::new(2023, 12, 15).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2024, 2, 29)
                .unwrap()
                .add_months_clamped(12)
                .unwrap(),
            CalendarDate::new(2025, 2, 28).unwrap()
        );
        assert_eq!(
            CalendarDate::new(2024, 2, 29)
                .unwrap()
                .add_months_clamped(48)
                .unwrap(),
            CalendarDate::new(2028, 2, 29).unwrap()
        );
    }

    #[test]
    fn date_arithmetic_rejects_out_of_iso_year_range() {
        let min_date = CalendarDate::new(0, 1, 1).unwrap();
        assert!(matches!(
            min_date.add_days(-1),
            Err(DomainError::InvalidDate { year: -1, .. })
        ));
        assert!(matches!(
            min_date.add_months_clamped(-1),
            Err(DomainError::InvalidDate { year: -1, .. })
        ));

        let max_date = CalendarDate::new(9999, 12, 31).unwrap();
        assert!(matches!(
            max_date.add_days(1),
            Err(DomainError::InvalidDate { year: 10_000, .. })
        ));
        assert!(matches!(
            max_date.add_months_clamped(1),
            Err(DomainError::InvalidDate { year: 10_000, .. })
        ));
    }

    #[test]
    fn weekday_and_nth_weekday_of_month() {
        assert_eq!(
            CalendarDate::new(1970, 1, 1).unwrap().weekday(),
            Weekday::Thu
        );
        assert_eq!(
            CalendarDate::new(2000, 1, 1).unwrap().weekday(),
            Weekday::Sat
        );
        assert_eq!(
            CalendarDate::new(2024, 2, 29).unwrap().weekday(),
            Weekday::Thu
        );
        assert_eq!(
            CalendarDate::new(2026, 11, 27).unwrap().weekday(),
            Weekday::Fri
        );

        // November 2026 starts on Sunday (Nov 1 = Sun).
        assert_eq!(
            nth_weekday_of_month(2026, 11, Weekday::Sun, 1),
            Some(CalendarDate::new(2026, 11, 1).unwrap())
        );
        assert_eq!(
            nth_weekday_of_month(2026, 11, Weekday::Sun, 5),
            Some(CalendarDate::new(2026, 11, 29).unwrap())
        );
        assert_eq!(
            nth_weekday_of_month(2026, 11, Weekday::Thu, 4),
            Some(CalendarDate::new(2026, 11, 26).unwrap())
        );
        assert_eq!(nth_weekday_of_month(2026, 11, Weekday::Thu, 5), None);
        assert_eq!(nth_weekday_of_month(2026, 11, Weekday::Mon, 0), None);
        assert_eq!(nth_weekday_of_month(2026, 11, Weekday::Mon, 6), None);

        assert_eq!(
            last_weekday_of_month(2026, 11, Weekday::Fri),
            Some(CalendarDate::new(2026, 11, 27).unwrap())
        );
        assert_eq!(
            CalendarDate::last_weekday_of_month(2026, 5, Weekday::Mon),
            Some(CalendarDate::new(2026, 5, 25).unwrap())
        );
        assert_eq!(last_weekday_of_month(2026, 13, Weekday::Mon), None);
    }

    #[test]
    fn local_wall_time_and_iana_tz_validation() {
        let t0 = LocalWallTime::new(0, 0).unwrap();
        let t1 = LocalWallTime::new(23, 59).unwrap();
        assert_eq!(t0.to_string(), "00:00");
        assert_eq!(t1.to_string(), "23:59");
        assert_eq!(serde_json::to_string(&t1).unwrap(), "\"23:59\"");
        assert_eq!(
            serde_json::from_str::<LocalWallTime>("\"09:30\"").unwrap(),
            LocalWallTime::new(9, 30).unwrap()
        );

        assert!(LocalWallTime::new(24, 0).is_err());
        assert!(LocalWallTime::new(12, 60).is_err());
        assert!(LocalWallTime::from_str("9:30").is_err());
        assert!(LocalWallTime::from_str("09:30:00").is_err());

        let tz = IanaTz::new("America/New_York").unwrap();
        assert_eq!(tz.as_str(), "America/New_York");
        let tz_json = serde_json::to_string(&tz).unwrap();
        assert_eq!(serde_json::from_str::<IanaTz>(&tz_json).unwrap(), tz);
        assert!(IanaTz::new("").is_err());
        assert!(IanaTz::new("America/New York").is_err());
        assert!(serde_json::from_str::<IanaTz>("\"\"").is_err());
    }

    #[test]
    fn deterministic_occurrence_uuid_stability() {
        let template_id = RepeatTemplateId::from_uuid(
            Uuid::parse_str("01936c8a-0000-7000-8000-000000000001").unwrap(),
        );
        let date_a = CalendarDate::new(2026, 11, 27).unwrap();
        let date_b = CalendarDate::new(2026, 11, 28).unwrap();

        let id1 = deterministic_occurrence_uuid(template_id, date_a);
        let id2 = deterministic_occurrence_uuid(template_id, date_a);
        let id3 = deterministic_occurrence_uuid(template_id, date_b);

        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        assert_eq!(id1.as_uuid().get_version(), Some(Version::Sha1));

        let other_template = RepeatTemplateId::from_uuid(
            Uuid::parse_str("01936c8a-0000-7000-8000-000000000002").unwrap(),
        );
        assert_ne!(id1, deterministic_occurrence_uuid(other_template, date_a));
    }
}
