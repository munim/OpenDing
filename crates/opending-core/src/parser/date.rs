//! Zero-regex deterministic natural-language date and reminder-time parser.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::calendar::{CalendarDate, LocalWallTime, Weekday, days_in_month, is_leap_year};
use crate::model::PlanningBucket;

/// Structured output from [`parse_natural_date`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedWhen {
    /// Target planning bucket (`Active` for `anytime`, `Someday` for `someday`,
    /// or `Scheduled(CalendarDate)` for concrete calendar dates).
    pub planning: PlanningBucket,
    /// Whether "This Evening" intent was requested (`tonight`, `this evening`).
    pub evening_intent: bool,
    /// Optional reminder local wall-clock time (`tomorrow 9am`, `fri 14:30`, `today 5:30pm`).
    pub reminder_time: Option<LocalWallTime>,
}

impl ParsedWhen {
    /// Returns the concrete [`CalendarDate`] if `planning` is [`PlanningBucket::Scheduled`].
    #[must_use]
    pub const fn date(&self) -> Option<CalendarDate> {
        match self.planning {
            PlanningBucket::Scheduled(date) => Some(date),
            PlanningBucket::Active | PlanningBucket::Someday => None,
        }
    }
}

/// Parses a natural-language date/schedule expression against `local_today`.
///
/// Zero-regex and completely deterministic. Supports:
/// - `today`, `tonight`, `this evening` (sets `evening_intent = true`)
/// - `tomorrow`, `tmr`, `tmrw`, `someday`, `anytime`
/// - Weekdays (`mon`..`sun`, full names, `this <weekday>`, `next <weekday>`)
/// - Relative offsets (`+3d`, `+2w`, `+1m`, `in 5 days`, `in 2 weeks`, `in 1 month`, `next week`)
/// - Month-day and ISO dates (`dec 2`, `15 nov`, `dec 2 2027`, `2026-12-02`)
/// - Shorthands (`this weekend`, `next weekend`, `eow`, `eom`)
/// - Optional trailing reminder time (`tomorrow 9am`, `fri 14:30`, `today 5:30pm`, `tomorrow at 9am`)
#[must_use]
pub fn parse_natural_date(input: &str, local_today: CalendarDate) -> Option<ParsedWhen> {
    let owned_tokens: Vec<String> = input
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if owned_tokens.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = owned_tokens.iter().map(String::as_str).collect();
    parse_natural_tokens(&tokens, local_today)
}

/// Parses a natural-language expression into a concrete calendar date (suitable for deadlines).
///
/// Rejects non-date buckets (`someday`, `anytime`) and expressions containing a reminder time.
#[must_use]
pub fn parse_natural_calendar_date(input: &str, local_today: CalendarDate) -> Option<CalendarDate> {
    let parsed = parse_natural_date(input, local_today)?;
    if parsed.reminder_time.is_some() {
        return None;
    }
    parsed.date()
}

/// Parses a standalone wall-clock reminder time (`9am`, `5:30pm`, `14:30`, `9 am`).
#[must_use]
pub fn parse_reminder_time(input: &str) -> Option<LocalWallTime> {
    let owned: Vec<String> = input
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    match owned.as_slice() {
        [single] => parse_single_time_token(single),
        [num, meridiem] => parse_split_time_tokens(num, meridiem),
        _ => None,
    }
}

pub(crate) fn parse_natural_tokens(
    tokens: &[&str],
    local_today: CalendarDate,
) -> Option<ParsedWhen> {
    if tokens.is_empty() {
        return None;
    }

    // Attempt to peel an optional trailing reminder time (only if at least 1 date token remains).
    let (date_tokens, reminder_time) = peel_trailing_time(tokens);

    let (planning, evening_intent) = parse_date_only_tokens(date_tokens, local_today)?;

    // Reminder times require a concrete scheduled calendar date.
    if reminder_time.is_some() && !matches!(planning, PlanningBucket::Scheduled(_)) {
        return None;
    }

    Some(ParsedWhen {
        planning,
        evening_intent,
        reminder_time,
    })
}

fn peel_trailing_time<'a>(tokens: &'a [&'a str]) -> (&'a [&'a str], Option<LocalWallTime>) {
    // Try two-token time suffix (e.g. `tomorrow 9 am` or `tomorrow at 5:30 pm`).
    if tokens.len() >= 3
        && let Some(time) =
            parse_split_time_tokens(tokens[tokens.len() - 2], tokens[tokens.len() - 1])
    {
        let prefix = strip_trailing_at(&tokens[..tokens.len() - 2]);
        return (prefix, Some(time));
    }

    // Try single-token time suffix (e.g. `tomorrow 9am`, `fri 14:30`, `today at 5:30pm`).
    if tokens.len() >= 2
        && let Some(time) = parse_single_time_token(tokens[tokens.len() - 1])
    {
        let prefix = strip_trailing_at(&tokens[..tokens.len() - 1]);
        return (prefix, Some(time));
    }

    (tokens, None)
}

fn strip_trailing_at<'a>(tokens: &'a [&'a str]) -> &'a [&'a str] {
    if tokens.len() >= 2 && tokens[tokens.len() - 1] == "at" {
        &tokens[..tokens.len() - 1]
    } else {
        tokens
    }
}

fn parse_date_only_tokens(
    tokens: &[&str],
    local_today: CalendarDate,
) -> Option<(PlanningBucket, bool)> {
    match tokens {
        [single] => parse_single_date_token(single, local_today),
        [first, second] => parse_two_date_tokens(first, second, local_today),
        [first, second, third] => parse_three_date_tokens(first, second, third, local_today),
        _ => None,
    }
}

fn parse_single_date_token(
    token: &str,
    local_today: CalendarDate,
) -> Option<(PlanningBucket, bool)> {
    match token {
        "today" => return Some((PlanningBucket::Scheduled(local_today), false)),
        "tonight" => return Some((PlanningBucket::Scheduled(local_today), true)),
        "tomorrow" | "tmr" | "tmrw" => {
            return Some((
                PlanningBucket::Scheduled(local_today.add_days(1).ok()?),
                false,
            ));
        }
        "someday" => return Some((PlanningBucket::Someday, false)),
        "anytime" => return Some((PlanningBucket::Active, false)),
        "eow" => {
            let today_idx = local_today.weekday().index_from_monday();
            let offset = i32::from((Weekday::Fri.index_from_monday() + 7 - today_idx) % 7);
            let date = local_today.add_days(offset).ok()?;
            return Some((PlanningBucket::Scheduled(date), false));
        }
        "eom" => {
            let last_day = days_in_month(local_today.year(), local_today.month());
            let date = CalendarDate::new(local_today.year(), local_today.month(), last_day).ok()?;
            return Some((PlanningBucket::Scheduled(date), false));
        }
        _ => {}
    }

    if let Some(date) = parse_iso_date(token) {
        return Some((PlanningBucket::Scheduled(date), false));
    }

    if let Some(date) = parse_plus_offset(token, local_today) {
        return Some((PlanningBucket::Scheduled(date), false));
    }

    if let Some(weekday) = parse_weekday(token) {
        let today_idx = local_today.weekday().index_from_monday();
        let target_idx = weekday.index_from_monday();
        let delta = (target_idx + 7 - today_idx) % 7;
        let offset = i32::from(if delta == 0 { 7 } else { delta });
        let date = local_today.add_days(offset).ok()?;
        return Some((PlanningBucket::Scheduled(date), false));
    }

    None
}

fn parse_two_date_tokens(
    first: &str,
    second: &str,
    local_today: CalendarDate,
) -> Option<(PlanningBucket, bool)> {
    if first == "this" {
        match second {
            "evening" => return Some((PlanningBucket::Scheduled(local_today), true)),
            "weekend" => {
                let today_idx = local_today.weekday().index_from_monday();
                let offset = i32::from((Weekday::Sat.index_from_monday() + 7 - today_idx) % 7);
                let date = local_today.add_days(offset).ok()?;
                return Some((PlanningBucket::Scheduled(date), false));
            }
            _ => {
                if let Some(weekday) = parse_weekday(second) {
                    let today_idx = local_today.weekday().index_from_monday();
                    let target_idx = weekday.index_from_monday();
                    let offset = i32::from((target_idx + 7 - today_idx) % 7);
                    let date = local_today.add_days(offset).ok()?;
                    return Some((PlanningBucket::Scheduled(date), false));
                }
            }
        }
    }

    if first == "next" {
        let today_idx = local_today.weekday().index_from_monday();
        let days_to_next_monday = i32::from(7 - today_idx);
        match second {
            "week" => {
                let date = local_today.add_days(days_to_next_monday).ok()?;
                return Some((PlanningBucket::Scheduled(date), false));
            }
            "month" => {
                let date = local_today.add_months_clamped(1).ok()?;
                return Some((PlanningBucket::Scheduled(date), false));
            }
            "weekend" => {
                let offset = days_to_next_monday + i32::from(Weekday::Sat.index_from_monday());
                let date = local_today.add_days(offset).ok()?;
                return Some((PlanningBucket::Scheduled(date), false));
            }
            _ => {
                if let Some(weekday) = parse_weekday(second) {
                    let offset = days_to_next_monday + i32::from(weekday.index_from_monday());
                    let date = local_today.add_days(offset).ok()?;
                    return Some((PlanningBucket::Scheduled(date), false));
                }
            }
        }
    }

    if first == "in"
        && let Some(date) = parse_compact_offset(second, local_today)
    {
        return Some((PlanningBucket::Scheduled(date), false));
    }

    // `dec 2` / `december 2nd`
    if let Some(month) = parse_month(first)
        && let Some(day) = parse_day_of_month(second, false)
    {
        let date = resolve_month_day_rollover(month, day, local_today)?;
        return Some((PlanningBucket::Scheduled(date), false));
    }

    // `15 nov` / `15th november`
    if let Some(day) = parse_day_of_month(first, false)
        && let Some(month) = parse_month(second)
    {
        let date = resolve_month_day_rollover(month, day, local_today)?;
        return Some((PlanningBucket::Scheduled(date), false));
    }

    None
}

fn parse_three_date_tokens(
    first: &str,
    second: &str,
    third: &str,
    local_today: CalendarDate,
) -> Option<(PlanningBucket, bool)> {
    // `in 5 days`, `in 2 weeks`, `in 1 month`
    if first == "in"
        && let Some(date) = parse_count_unit_offset(second, third, local_today)
    {
        return Some((PlanningBucket::Scheduled(date), false));
    }

    // `dec 2 2027` / `dec 2, 2027`
    if let Some(month) = parse_month(first)
        && let Some(day) = parse_day_of_month(second, true)
        && let Some(year) = parse_year(third)
    {
        let date = CalendarDate::new(year, month, day).ok()?;
        return Some((PlanningBucket::Scheduled(date), false));
    }

    // `15 nov 2027` / `15th november, 2027`
    if let Some(day) = parse_day_of_month(first, false)
        && let Some(month) = parse_month(second.trim_end_matches(','))
        && let Some(year) = parse_year(third)
    {
        let date = CalendarDate::new(year, month, day).ok()?;
        return Some((PlanningBucket::Scheduled(date), false));
    }

    None
}

fn parse_iso_date(token: &str) -> Option<CalendarDate> {
    if token.len() != 10 {
        return None;
    }
    CalendarDate::from_str(token).ok()
}

fn parse_plus_offset(token: &str, local_today: CalendarDate) -> Option<CalendarDate> {
    let rest = token.strip_prefix('+')?;
    parse_compact_offset(rest, local_today)
}

fn parse_compact_offset(token: &str, local_today: CalendarDate) -> Option<CalendarDate> {
    let bytes = token.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let unit = *bytes.last()?;
    if !matches!(unit, b'd' | b'w' | b'm') {
        return None;
    }
    let num_str = &token[..token.len() - 1];
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count = num_str.parse::<i32>().ok()?;
    apply_offset(local_today, count, unit)
}

fn parse_count_unit_offset(
    count_str: &str,
    unit_str: &str,
    local_today: CalendarDate,
) -> Option<CalendarDate> {
    if count_str.is_empty() || !count_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count = count_str.parse::<i32>().ok()?;
    let unit = match unit_str {
        "d" | "day" | "days" => b'd',
        "w" | "wk" | "wks" | "week" | "weeks" => b'w',
        "m" | "mo" | "mos" | "month" | "months" => b'm',
        _ => return None,
    };
    apply_offset(local_today, count, unit)
}

fn apply_offset(local_today: CalendarDate, count: i32, unit: u8) -> Option<CalendarDate> {
    if count < 0 {
        return None;
    }
    match unit {
        b'd' => local_today.add_days(count).ok(),
        b'w' => {
            let days = count.checked_mul(7)?;
            local_today.add_days(days).ok()
        }
        b'm' => local_today.add_months_clamped(count).ok(),
        _ => None,
    }
}

fn resolve_month_day_rollover(
    month: u8,
    day: u8,
    local_today: CalendarDate,
) -> Option<CalendarDate> {
    // Leap day without explicit year rolls forward to the next leap year on or after `local_today`.
    if month == 2 && day == 29 {
        let base_year = local_today.year();
        for offset in 0..=8 {
            let candidate_year = base_year.checked_add(offset)?;
            if is_leap_year(candidate_year)
                && let Ok(date) = CalendarDate::new(candidate_year, 2, 29)
                && date >= local_today
            {
                return Some(date);
            }
        }
        return None;
    }

    let this_year = CalendarDate::new(local_today.year(), month, day).ok()?;
    if this_year >= local_today {
        Some(this_year)
    } else {
        let next_year = local_today.year().checked_add(1)?;
        CalendarDate::new(next_year, month, day).ok()
    }
}

fn parse_weekday(token: &str) -> Option<Weekday> {
    match token {
        "mon" | "monday" => Some(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Some(Weekday::Tue),
        "wed" | "weds" | "wednesday" => Some(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Some(Weekday::Thu),
        "fri" | "friday" => Some(Weekday::Fri),
        "sat" | "saturday" => Some(Weekday::Sat),
        "sun" | "sunday" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_month(token: &str) -> Option<u8> {
    match token {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_day_of_month(token: &str, allow_trailing_comma: bool) -> Option<u8> {
    let trimmed = if allow_trailing_comma {
        token.strip_suffix(',').unwrap_or(token)
    } else {
        token
    };
    if trimmed.is_empty() {
        return None;
    }

    let (digits, suffix) = if let Some(d) = trimmed.strip_suffix("st") {
        (d, Some("st"))
    } else if let Some(d) = trimmed.strip_suffix("nd") {
        (d, Some("nd"))
    } else if let Some(d) = trimmed.strip_suffix("rd") {
        (d, Some("rd"))
    } else if let Some(d) = trimmed.strip_suffix("th") {
        (d, Some("th"))
    } else {
        (trimmed, None)
    };

    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let day = digits.parse::<u8>().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }

    if let Some(suf) = suffix {
        let expected = match day {
            1 | 21 | 31 => "st",
            2 | 22 => "nd",
            3 | 23 => "rd",
            _ => "th",
        };
        if suf != expected {
            return None;
        }
    }

    Some(day)
}

fn parse_year(token: &str) -> Option<i32> {
    if token.len() != 4 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse::<i32>().ok()
}

fn parse_single_time_token(token: &str) -> Option<LocalWallTime> {
    if let Some(body) = token.strip_suffix("am") {
        return parse_12h_time(body, false);
    }
    if let Some(body) = token.strip_suffix("pm") {
        return parse_12h_time(body, true);
    }
    parse_24h_time(token)
}

fn parse_split_time_tokens(num: &str, meridiem: &str) -> Option<LocalWallTime> {
    match meridiem {
        "am" => parse_12h_time(num, false),
        "pm" => parse_12h_time(num, true),
        _ => None,
    }
}

fn parse_12h_time(body: &str, is_pm: bool) -> Option<LocalWallTime> {
    let (hour_str, minute_str) = match body.split_once(':') {
        Some((h, m)) => (h, Some(m)),
        None => (body, None),
    };

    if hour_str.is_empty() || hour_str.len() > 2 || !hour_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hour12 = hour_str.parse::<u8>().ok()?;
    if !(1..=12).contains(&hour12) {
        return None;
    }

    let minute = match minute_str {
        None => 0,
        Some(m) => {
            if m.len() != 2 || !m.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            m.parse::<u8>().ok()?
        }
    };

    let hour24 = match (hour12, is_pm) {
        (12, false) => 0,
        (12, true) => 12,
        (h, false) => h,
        (h, true) => h + 12,
    };

    LocalWallTime::new(hour24, minute).ok()
}

fn parse_24h_time(token: &str) -> Option<LocalWallTime> {
    let (hour_str, minute_str) = token.split_once(':')?;
    if hour_str.is_empty()
        || hour_str.len() > 2
        || minute_str.len() != 2
        || !hour_str.bytes().all(|b| b.is_ascii_digit())
        || !minute_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour = hour_str.parse::<u8>().ok()?;
    let minute = minute_str.parse::<u8>().ok()?;
    LocalWallTime::new(hour, minute).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u8, day: u8) -> CalendarDate {
        CalendarDate::new(y, m, day).unwrap()
    }

    fn t(h: u8, m: u8) -> LocalWallTime {
        LocalWallTime::new(h, m).unwrap()
    }

    #[test]
    fn parses_core_keywords_and_evening_intent() {
        let today = d(2026, 11, 27); // Friday

        assert_eq!(
            parse_natural_date("today", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(today),
                evening_intent: false,
                reminder_time: None,
            })
        );
        assert_eq!(
            parse_natural_date("TONIGHT", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(today),
                evening_intent: true,
                reminder_time: None,
            })
        );
        assert_eq!(
            parse_natural_date("this evening", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(today),
                evening_intent: true,
                reminder_time: None,
            })
        );
        assert_eq!(
            parse_natural_date("tomorrow", today).and_then(|p| p.date()),
            Some(d(2026, 11, 28))
        );
        assert_eq!(
            parse_natural_date("tmr", today).and_then(|p| p.date()),
            Some(d(2026, 11, 28))
        );
        assert_eq!(
            parse_natural_date("someday", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Someday,
                evening_intent: false,
                reminder_time: None,
            })
        );
        assert_eq!(
            parse_natural_date("anytime", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Active,
                evening_intent: false,
                reminder_time: None,
            })
        );
    }

    #[test]
    fn parses_weekdays_next_weekday_and_shorthands() {
        let fri = d(2026, 11, 27); // Friday
        let wed = d(2026, 11, 25); // Wednesday
        let sat = d(2026, 11, 28); // Saturday

        assert_eq!(
            parse_natural_calendar_date("sat", fri),
            Some(d(2026, 11, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("sun", fri),
            Some(d(2026, 11, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("monday", fri),
            Some(d(2026, 11, 30))
        );
        assert_eq!(
            parse_natural_calendar_date("fri", fri),
            Some(d(2026, 12, 4))
        );
        assert_eq!(
            parse_natural_calendar_date("next friday", fri),
            Some(d(2026, 12, 4))
        );
        assert_eq!(
            parse_natural_calendar_date("next fri", wed),
            Some(d(2026, 12, 4))
        );
        assert_eq!(
            parse_natural_calendar_date("fri", wed),
            Some(d(2026, 11, 27))
        );
        assert_eq!(
            parse_natural_calendar_date("this weekend", wed),
            Some(d(2026, 11, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("this weekend", sat),
            Some(d(2026, 11, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("eow", wed),
            Some(d(2026, 11, 27))
        );
        assert_eq!(
            parse_natural_calendar_date("eow", fri),
            Some(d(2026, 11, 27))
        );
        assert_eq!(
            parse_natural_calendar_date("eow", sat),
            Some(d(2026, 12, 4))
        );
        assert_eq!(
            parse_natural_calendar_date("eom", fri),
            Some(d(2026, 11, 30))
        );
        assert_eq!(
            parse_natural_calendar_date("eom", d(2024, 2, 10)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("eom", d(2025, 2, 10)),
            Some(d(2025, 2, 28))
        );
    }

    #[test]
    fn parses_relative_offsets_and_month_rollovers() {
        let today = d(2026, 11, 27);

        assert_eq!(
            parse_natural_calendar_date("+3d", today),
            Some(d(2026, 11, 30))
        );
        assert_eq!(
            parse_natural_calendar_date("+2w", today),
            Some(d(2026, 12, 11))
        );
        assert_eq!(
            parse_natural_calendar_date("in 5 days", today),
            Some(d(2026, 12, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("in 2 weeks", today),
            Some(d(2026, 12, 11))
        );
        assert_eq!(
            parse_natural_calendar_date("in 1 month", d(2025, 1, 31)),
            Some(d(2025, 2, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("in 1 month", d(2024, 1, 31)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("+1m", d(2024, 1, 31)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("tomorrow", d(2026, 12, 31)),
            Some(d(2027, 1, 1))
        );
        assert_eq!(
            parse_natural_calendar_date("+3d", d(2024, 2, 28)),
            Some(d(2024, 3, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("+3d", d(2025, 2, 28)),
            Some(d(2025, 3, 3))
        );

        // Month-day and ISO dates with year rollover and leap years.
        assert_eq!(
            parse_natural_calendar_date("dec 2", today),
            Some(d(2026, 12, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("dec 2nd", today),
            Some(d(2026, 12, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("15 nov", today),
            Some(d(2027, 11, 15))
        );
        assert_eq!(
            parse_natural_calendar_date("15th november", today),
            Some(d(2027, 11, 15))
        );
        assert_eq!(
            parse_natural_calendar_date("2026-12-02", today),
            Some(d(2026, 12, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("dec 2, 2027", today),
            Some(d(2027, 12, 2))
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29", today),
            Some(d(2028, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29", d(2024, 1, 15)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29", d(2096, 3, 1)),
            Some(d(2104, 2, 29))
        );

        // Invalid dates rejected cleanly.
        assert_eq!(parse_natural_calendar_date("2025-02-29", today), None);
        assert_eq!(parse_natural_calendar_date("feb 30", today), None);
        assert_eq!(parse_natural_calendar_date("apr 31", today), None);
        assert_eq!(parse_natural_calendar_date("dec 2st", today), None);
        assert_eq!(parse_natural_calendar_date("+999999999999d", today), None);
    }

    #[test]
    fn parses_optional_reminder_times() {
        let today = d(2026, 11, 27); // Friday

        assert_eq!(
            parse_natural_date("tomorrow 9am", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(d(2026, 11, 28)),
                evening_intent: false,
                reminder_time: Some(t(9, 0)),
            })
        );
        assert_eq!(
            parse_natural_date("fri 14:30", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(d(2026, 12, 4)),
                evening_intent: false,
                reminder_time: Some(t(14, 30)),
            })
        );
        assert_eq!(
            parse_natural_date("today 5:30pm", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(today),
                evening_intent: false,
                reminder_time: Some(t(17, 30)),
            })
        );
        assert_eq!(
            parse_natural_date("tonight at 8:15 pm", today),
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(today),
                evening_intent: true,
                reminder_time: Some(t(20, 15)),
            })
        );
        assert_eq!(
            parse_natural_date("today 12am", today).and_then(|p| p.reminder_time),
            Some(t(0, 0))
        );
        assert_eq!(
            parse_natural_date("today 12pm", today).and_then(|p| p.reminder_time),
            Some(t(12, 0))
        );

        // Reject invalid times and times on non-scheduled buckets.
        assert_eq!(parse_natural_date("someday 9am", today), None);
        assert_eq!(parse_natural_date("anytime 14:30", today), None);
        assert_eq!(parse_natural_date("today 24:00", today), None);
        assert_eq!(parse_natural_date("today 13pm", today), None);
        assert_eq!(parse_natural_date("today 0am", today), None);
        assert_eq!(parse_natural_date("today 9:5am", today), None);
        assert_eq!(parse_natural_date("tomorrow extra", today), None);
    }

    #[test]
    fn handles_leap_year_feb_29_boundaries_and_explicit_years() {
        // On leap day itself, `feb 29` resolves to today; the next day rolls to +4 years.
        assert_eq!(
            parse_natural_calendar_date("feb 29", d(2024, 2, 29)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("29th february", d(2024, 2, 29)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29", d(2024, 3, 1)),
            Some(d(2028, 2, 29))
        );

        // Explicit leap years (including 400-year century rule) vs non-leap years.
        assert_eq!(
            parse_natural_calendar_date("feb 29 2024", d(2026, 11, 27)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("29 feb 2000", d(2026, 11, 27)),
            Some(d(2000, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("2024-02-29", d(2026, 11, 27)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29 2025", d(2026, 11, 27)),
            None
        );
        assert_eq!(
            parse_natural_calendar_date("feb 29 2100", d(2026, 11, 27)),
            None
        );
        assert_eq!(
            parse_natural_calendar_date("29 feb 2026", d(2026, 11, 27)),
            None
        );

        // Clamped month arithmetic into and out of Feb 29.
        assert_eq!(
            parse_natural_calendar_date("next month", d(2024, 1, 30)),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            parse_natural_calendar_date("next month", d(2025, 1, 30)),
            Some(d(2025, 2, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("+12m", d(2024, 2, 29)),
            Some(d(2025, 2, 28))
        );
        assert_eq!(
            parse_natural_calendar_date("eom", d(2024, 2, 29)),
            Some(d(2024, 2, 29))
        );
    }
}
