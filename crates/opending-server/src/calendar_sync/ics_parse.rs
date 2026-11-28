//! Pure-Rust RFC 5545 inbound `.ics` parser and bounded `RRULE`/`EXDATE`/`TZID` expander.
//!
//! Strictly read-only: OpenDing never writes back to or mutates external calendars.
//! Expansion is strictly bounded in both calendar window (`[today - 1d .. today + 60d]`) and
//! step/occurrence counts to prevent infinite or DoS `RRULE` expansion.

use std::collections::{HashMap, HashSet};

use jiff::civil::{Date, DateTime, Time, Weekday as JiffWeekday};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone};
use jiff::{Span, Timestamp as JiffTimestamp, ToSpan};
use opending_core::{CalendarDate, Timestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default lookback days before `today` for rolling expansion window (`today - 1d`).
pub const DEFAULT_WINDOW_LOOKBACK_DAYS: i64 = 1;
/// Default lookahead days after `today` for rolling expansion window (`today + 60d`).
pub const DEFAULT_WINDOW_LOOKAHEAD_DAYS: i64 = 60;

/// Maximum `VEVENT` components parsed from a single feed (DoS cap).
pub const MAX_VEVENTS_PER_FEED: usize = 2_000;
/// Maximum expansion iterations executed per recurring `VEVENT` (DoS cap).
pub const MAX_EXPANSION_ITERATIONS_PER_EVENT: usize = 10_000;
/// Maximum expanded occurrences emitted for a single `VEVENT` within the window (DoS cap).
pub const MAX_OCCURRENCES_PER_EVENT: usize = 500;
/// Maximum total expanded events returned from a single feed parse (DoS cap).
pub const MAX_TOTAL_EVENTS_PER_FEED: usize = 5_000;

/// Errors returned by the RFC 5545 `.ics` parser.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum IcsParseError {
    /// Input does not contain a valid `VCALENDAR` wrapper or is empty.
    #[error("invalid ICS payload: {0}")]
    InvalidFormat(String),
}

/// Rolling calendar window `[start ..= end]` for bounded `RRULE` expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpansionWindow {
    /// Inclusive window start date.
    pub start: CalendarDate,
    /// Inclusive window end date.
    pub end: CalendarDate,
}

impl ExpansionWindow {
    /// Creates an expansion window `[today - 1d ..= today + 60d]`.
    #[must_use]
    pub fn rolling_from(today: CalendarDate) -> Self {
        let base = to_jiff_date(today);
        let start_date = base
            .checked_sub(DEFAULT_WINDOW_LOOKBACK_DAYS.days())
            .unwrap_or(base);
        let end_date = base
            .checked_add(DEFAULT_WINDOW_LOOKAHEAD_DAYS.days())
            .unwrap_or(base);
        Self {
            start: from_jiff_date(start_date),
            end: from_jiff_date(end_date),
        }
    }

    /// Creates an explicit inclusive expansion window `[start ..= end]`.
    #[must_use]
    pub const fn new(start: CalendarDate, end: CalendarDate) -> Self {
        Self { start, end }
    }
}

/// A single materialized read-only calendar event occurrence ready for caching & agenda display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCalendarEvent {
    /// Original RFC 5545 `UID`.
    pub uid: String,
    /// Event title (`SUMMARY`).
    pub title: String,
    /// Inclusive start date (`YYYY-MM-DD`, local to event TZ or UTC).
    pub start_date: CalendarDate,
    /// Inclusive end date (`YYYY-MM-DD`, local to event TZ or UTC).
    pub end_date: CalendarDate,
    /// Start instant in UTC epoch milliseconds (for timed events, or 00:00Z for all-day).
    pub start_at_ms: Timestamp,
    /// End instant in UTC epoch milliseconds.
    pub end_at_ms: Timestamp,
    /// Local wall-clock start time `HH:MM` (for timed events; `None` for all-day).
    pub start_time_local: Option<String>,
    /// Local wall-clock end time `HH:MM` (for timed events; `None` for all-day).
    pub end_time_local: Option<String>,
    /// `true` for RFC 5545 `VALUE=DATE` all-day events.
    pub all_day: bool,
    /// Original IANA `TZID` if specified on `DTSTART`.
    pub timezone: Option<String>,
    /// Optional `LOCATION` field.
    pub location: Option<String>,
    /// Optional `STATUS` field (e.g. `CONFIRMED`, `TENTATIVE`).
    pub status: Option<String>,
}

/// Result of parsing and expanding an `.ics` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseIcsResult {
    /// Expanded events overlapping the requested window, sorted chronologically.
    pub events: Vec<ParsedCalendarEvent>,
    /// `true` if any DoS safety cap truncated expansion.
    pub truncated: bool,
}

/// Unfolds RFC 5545 folded content lines (`CRLF + SP/HTAB`, tolerating `LF + SP/HTAB`).
#[must_use]
pub fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
            }
        } else if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines
}

/// Unescapes RFC 5545 TEXT values (`\n`/`\N`, `\,`, `\;`, `\\`).
#[must_use]
pub fn unescape_ics_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses an RFC 5545 `.ics` document and expands all non-cancelled `VEVENT`s across `window`.
pub fn parse_ics(raw: &str, window: ExpansionWindow) -> Result<ParseIcsResult, IcsParseError> {
    let lines = unfold_ics_lines(raw);
    if lines.is_empty() {
        return Err(IcsParseError::InvalidFormat(
            "empty ICS content".to_string(),
        ));
    }

    let mut raw_events: Vec<RawVEvent> = Vec::new();
    let mut in_vevent = false;
    let mut nested_depth: usize = 0;
    let mut current = RawVEvent::default();
    let mut saw_vcalendar = false;
    let mut truncated = false;

    for line in &lines {
        let Some(prop) = parse_content_line(line) else {
            continue;
        };

        if prop.name == "BEGIN" {
            let comp = prop.value.trim().to_ascii_uppercase();
            if comp == "VCALENDAR" {
                saw_vcalendar = true;
            } else if comp == "VEVENT" && !in_vevent {
                if raw_events.len() >= MAX_VEVENTS_PER_FEED {
                    truncated = true;
                    break;
                }
                in_vevent = true;
                nested_depth = 0;
                current = RawVEvent::default();
            } else if in_vevent {
                nested_depth += 1;
            }
            continue;
        }

        if prop.name == "END" {
            let comp = prop.value.trim().to_ascii_uppercase();
            if comp == "VEVENT" && in_vevent && nested_depth == 0 {
                in_vevent = false;
                raw_events.push(std::mem::take(&mut current));
            } else if in_vevent && nested_depth > 0 {
                nested_depth -= 1;
            }
            continue;
        }

        if !in_vevent || nested_depth > 0 {
            continue;
        }

        match prop.name.as_str() {
            "UID" => current.uid = Some(prop.value.trim().to_string()),
            "SUMMARY" => current.summary = Some(unescape_ics_text(&prop.value)),
            "LOCATION" => {
                let loc = unescape_ics_text(&prop.value);
                if !loc.trim().is_empty() {
                    current.location = Some(loc);
                }
            }
            "STATUS" => current.status = Some(prop.value.trim().to_ascii_uppercase()),
            "DTSTART" => {
                if let Some(dt) = parse_ics_datetime(&prop.value, &prop.params) {
                    current.dtstart = Some(dt);
                }
            }
            "DTEND" => {
                if let Some(dt) = parse_ics_datetime(&prop.value, &prop.params) {
                    current.dtend = Some(dt);
                }
            }
            "DURATION" => {
                if let Some(dur) = parse_ics_duration(prop.value.trim()) {
                    current.duration = Some(dur);
                }
            }
            "RRULE" => {
                if let Some(rule) = parse_rrule(prop.value.trim()) {
                    current.rrule = Some(rule);
                }
            }
            "EXDATE" => {
                for item in prop.value.split(',') {
                    if let Some(dt) = parse_ics_datetime(item.trim(), &prop.params) {
                        current.exdates.push(dt);
                    }
                }
            }
            "RECURRENCE-ID" => {
                if let Some(dt) = parse_ics_datetime(&prop.value, &prop.params) {
                    current.recurrence_id = Some(dt);
                }
            }
            _ => {}
        }
    }

    if !saw_vcalendar && raw_events.is_empty() {
        return Err(IcsParseError::InvalidFormat(
            "missing BEGIN:VCALENDAR header".to_string(),
        ));
    }

    // Collect RECURRENCE-ID overrides keyed by UID so they suppress the corresponding master occurrence.
    let mut overrides_by_uid: HashMap<String, Vec<IcsDateTime>> = HashMap::new();
    for ev in &raw_events {
        if let (Some(uid), Some(rec_id)) = (&ev.uid, &ev.recurrence_id) {
            overrides_by_uid
                .entry(uid.clone())
                .or_default()
                .push(rec_id.clone());
        }
    }

    let mut events: Vec<ParsedCalendarEvent> = Vec::new();
    for (idx, ev) in raw_events.into_iter().enumerate() {
        if events.len() >= MAX_TOTAL_EVENTS_PER_FEED {
            truncated = true;
            break;
        }
        if ev.status.as_deref() == Some("CANCELLED") {
            continue;
        }
        let Some(dtstart) = ev.dtstart.clone() else {
            continue;
        };
        let uid = ev
            .uid
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("generated-{idx}"));

        let extra_exclusions: &[IcsDateTime] = if ev.recurrence_id.is_none() {
            overrides_by_uid.get(&uid).map_or(&[], Vec::as_slice)
        } else {
            &[]
        };

        let (mut expanded, ev_truncated) =
            expand_vevent(&uid, &ev, &dtstart, extra_exclusions, window);
        if ev_truncated {
            truncated = true;
        }
        let remaining = MAX_TOTAL_EVENTS_PER_FEED.saturating_sub(events.len());
        if expanded.len() > remaining {
            expanded.truncate(remaining);
            truncated = true;
        }
        events.extend(expanded);
    }

    events.sort_by(|a, b| {
        a.start_date
            .cmp(&b.start_date)
            .then_with(|| b.all_day.cmp(&a.all_day))
            .then_with(|| a.start_at_ms.cmp(&b.start_at_ms))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.uid.cmp(&b.uid))
    });

    Ok(ParseIcsResult { events, truncated })
}

// ============================================================================
// Content-line & Date/Duration Parsing
// ============================================================================

struct ContentLine {
    name: String,
    params: HashMap<String, String>,
    value: String,
}

fn parse_content_line(line: &str) -> Option<ContentLine> {
    // Find first unquoted ':'
    let mut in_quotes = false;
    let mut colon_idx = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let colon = colon_idx?;
    let head = &line[..colon];
    let value = line[colon + 1..].to_string();

    // Split head by unquoted ';'
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0usize;
    in_quotes = false;
    for (idx, ch) in head.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&head[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&head[start..]);

    let name = parts.first()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }

    let mut params = HashMap::new();
    for param in parts.into_iter().skip(1) {
        if let Some((k, v)) = param.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('"').to_string();
            params.insert(key, val);
        }
    }

    Some(ContentLine {
        name,
        params,
        value,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IcsDateTime {
    AllDay(Date),
    Utc(DateTime),
    Zoned { dt: DateTime, tzid: String },
    Floating(DateTime),
}

impl IcsDateTime {
    fn date(&self) -> Date {
        match self {
            Self::AllDay(d) => *d,
            Self::Utc(dt) | Self::Zoned { dt, .. } | Self::Floating(dt) => dt.date(),
        }
    }

    fn is_all_day(&self) -> bool {
        matches!(self, Self::AllDay(_))
    }

    fn tzid(&self) -> Option<&str> {
        match self {
            Self::Zoned { tzid, .. } => Some(tzid.as_str()),
            _ => None,
        }
    }

    fn to_utc_timestamp(&self) -> JiffTimestamp {
        match self {
            Self::AllDay(d) => Offset::UTC
                .to_timestamp(d.at(0, 0, 0, 0))
                .unwrap_or(JiffTimestamp::UNIX_EPOCH),
            Self::Utc(dt) | Self::Floating(dt) => Offset::UTC
                .to_timestamp(*dt)
                .unwrap_or(JiffTimestamp::UNIX_EPOCH),
            Self::Zoned { dt, tzid } => resolve_civil_in_tz(*dt, tzid),
        }
    }

    fn with_date(&self, new_date: Date) -> Self {
        match self {
            Self::AllDay(_) => Self::AllDay(new_date),
            Self::Utc(dt) => Self::Utc(new_date.to_datetime(dt.time())),
            Self::Zoned { dt, tzid } => Self::Zoned {
                dt: new_date.to_datetime(dt.time()),
                tzid: tzid.clone(),
            },
            Self::Floating(dt) => Self::Floating(new_date.to_datetime(dt.time())),
        }
    }
}

fn resolve_tz(tzid: &str) -> TimeZone {
    let cleaned = tzid.trim().trim_matches('"');
    if let Ok(tz) = TimeZone::get(cleaned) {
        return tz;
    }
    // Strip common leading slash or Apple/Mozilla prefix if present.
    if let Some(stripped) = cleaned.strip_prefix('/')
        && let Ok(tz) = TimeZone::get(stripped)
    {
        return tz;
    }
    // Common Windows TZID fallbacks
    let alias = match cleaned {
        "Eastern Standard Time" | "US/Eastern" => Some("America/New_York"),
        "Central Standard Time" | "US/Central" => Some("America/Chicago"),
        "Mountain Standard Time" | "US/Mountain" => Some("America/Denver"),
        "Pacific Standard Time" | "US/Pacific" => Some("America/Los_Angeles"),
        "GMT Standard Time" | "Greenwich Standard Time" => Some("Europe/London"),
        "W. Europe Standard Time" | "Central European Standard Time" => Some("Europe/Berlin"),
        "Tokyo Standard Time" => Some("Asia/Tokyo"),
        "UTC" | "Etc/UTC" | "GMT" => Some("UTC"),
        _ => None,
    };
    if let Some(name) = alias
        && let Ok(tz) = TimeZone::get(name)
    {
        return tz;
    }
    TimeZone::UTC
}

fn resolve_civil_in_tz(dt: DateTime, tzid: &str) -> JiffTimestamp {
    let tz = resolve_tz(tzid);
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    match ambiguous.offset() {
        AmbiguousOffset::Unambiguous { offset } => {
            offset.to_timestamp(dt).unwrap_or(JiffTimestamp::UNIX_EPOCH)
        }
        AmbiguousOffset::Fold { before, .. } => {
            before.to_timestamp(dt).unwrap_or(JiffTimestamp::UNIX_EPOCH)
        }
        AmbiguousOffset::Gap { before, after } => {
            if let Ok(probe) = after.to_timestamp(dt)
                && let Some(transition) = tz.following(probe).next()
            {
                return transition.timestamp();
            }
            before.to_timestamp(dt).unwrap_or(JiffTimestamp::UNIX_EPOCH)
        }
    }
}

fn parse_ics_datetime(raw: &str, params: &HashMap<String, String>) -> Option<IcsDateTime> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    let force_date = params
        .get("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));

    if force_date || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let d = parse_yyyymmdd(value)?;
        return Some(IcsDateTime::AllDay(d));
    }

    let is_utc = value.ends_with('Z') || value.ends_with('z');
    let body = if is_utc {
        &value[..value.len() - 1]
    } else {
        value
    };
    let (date_part, time_part) = body.split_once('T').or_else(|| body.split_once('t'))?;
    let date = parse_yyyymmdd(date_part)?;
    let time = parse_hhmmss(time_part)?;
    let dt = date.to_datetime(time);

    if is_utc {
        Some(IcsDateTime::Utc(dt))
    } else if let Some(tzid) = params.get("TZID").filter(|s| !s.trim().is_empty()) {
        Some(IcsDateTime::Zoned {
            dt,
            tzid: tzid.trim().to_string(),
        })
    } else {
        Some(IcsDateTime::Floating(dt))
    }
}

fn parse_yyyymmdd(s: &str) -> Option<Date> {
    if s.len() < 8 {
        return None;
    }
    let y: i16 = s.get(0..4)?.parse().ok()?;
    let m: i8 = s.get(4..6)?.parse().ok()?;
    let d: i8 = s.get(6..8)?.parse().ok()?;
    Date::new(y, m, d).ok()
}

fn parse_hhmmss(s: &str) -> Option<Time> {
    if s.len() < 6 {
        return None;
    }
    let h: i8 = s.get(0..2)?.parse().ok()?;
    let m: i8 = s.get(2..4)?.parse().ok()?;
    let sec: i8 = s.get(4..6)?.parse().ok()?;
    Time::new(h, m, sec, 0).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IcsDuration {
    days: i64,
    seconds: i64,
}

fn parse_ics_duration(raw: &str) -> Option<IcsDuration> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let rest = rest.strip_prefix('P')?;
    let mut days: i64 = 0;
    let mut seconds: i64 = 0;
    let mut in_time = false;
    let mut num_buf = String::new();

    for ch in rest.chars() {
        if ch == 'T' {
            in_time = true;
            continue;
        }
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        let val: i64 = num_buf.parse().ok()?;
        num_buf.clear();
        match (in_time, ch) {
            (false, 'W') => days = days.saturating_add(val.saturating_mul(7)),
            (false, 'D') => days = days.saturating_add(val),
            (true, 'H') => seconds = seconds.saturating_add(val.saturating_mul(3600)),
            (true, 'M') => seconds = seconds.saturating_add(val.saturating_mul(60)),
            (true, 'S') => seconds = seconds.saturating_add(val),
            _ => return None,
        }
    }

    if neg {
        days = -days;
        seconds = -seconds;
    }
    Some(IcsDuration { days, seconds })
}

// ============================================================================
// RRULE Representation & Parsing
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RRuleFreq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByDaySpec {
    ordinal: Option<i8>,
    weekday: JiffWeekday,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RRule {
    freq: RRuleFreq,
    interval: i64,
    count: Option<usize>,
    until_ms: Option<i64>,
    until_date: Option<Date>,
    by_day: Vec<ByDaySpec>,
    by_month_day: Vec<i8>,
    by_month: Vec<i8>,
    wkst: JiffWeekday,
}

fn parse_rrule(raw: &str) -> Option<RRule> {
    let mut freq = None;
    let mut interval: i64 = 1;
    let mut count = None;
    let mut until_ms = None;
    let mut until_date = None;
    let mut by_day = Vec::new();
    let mut by_month_day = Vec::new();
    let mut by_month = Vec::new();
    let mut wkst = JiffWeekday::Monday;

    for part in raw.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim();
        match key.as_str() {
            "FREQ" => {
                freq = match val.to_ascii_uppercase().as_str() {
                    "DAILY" => Some(RRuleFreq::Daily),
                    "WEEKLY" => Some(RRuleFreq::Weekly),
                    "MONTHLY" => Some(RRuleFreq::Monthly),
                    "YEARLY" => Some(RRuleFreq::Yearly),
                    _ => return None,
                };
            }
            "INTERVAL" => {
                if let Ok(n) = val.parse::<i64>()
                    && n >= 1
                {
                    interval = n;
                }
            }
            "COUNT" => {
                if let Ok(n) = val.parse::<usize>() {
                    count = Some(n);
                }
            }
            "UNTIL" => {
                let empty_params = HashMap::new();
                if let Some(dt) = parse_ics_datetime(val, &empty_params) {
                    match dt {
                        IcsDateTime::AllDay(d) => {
                            until_date = Some(d);
                            // End of day UTC inclusive for timed events comparing against date UNTIL
                            let end_of_day = Offset::UTC
                                .to_timestamp(d.at(23, 59, 59, 0))
                                .map_or(i64::MAX, JiffTimestamp::as_millisecond);
                            until_ms = Some(end_of_day);
                        }
                        other => {
                            until_date = Some(other.date());
                            until_ms = Some(other.to_utc_timestamp().as_millisecond());
                        }
                    }
                }
            }
            "BYDAY" => {
                for item in val.split(',') {
                    if let Some(spec) = parse_byday_token(item.trim()) {
                        by_day.push(spec);
                    }
                }
            }
            "BYMONTHDAY" => {
                for item in val.split(',') {
                    if let Ok(n) = item.trim().parse::<i8>()
                        && n != 0
                        && (-31..=31).contains(&n)
                    {
                        by_month_day.push(n);
                    }
                }
            }
            "BYMONTH" => {
                for item in val.split(',') {
                    if let Ok(n) = item.trim().parse::<i8>()
                        && (1..=12).contains(&n)
                    {
                        by_month.push(n);
                    }
                }
            }
            "WKST" => {
                if let Some(w) = parse_weekday(val) {
                    wkst = w;
                }
            }
            _ => {}
        }
    }

    Some(RRule {
        freq: freq?,
        interval,
        count,
        until_ms,
        until_date,
        by_day,
        by_month_day,
        by_month,
        wkst,
    })
}

fn parse_weekday(s: &str) -> Option<JiffWeekday> {
    match s.trim().to_ascii_uppercase().as_str() {
        "MO" => Some(JiffWeekday::Monday),
        "TU" => Some(JiffWeekday::Tuesday),
        "WE" => Some(JiffWeekday::Wednesday),
        "TH" => Some(JiffWeekday::Thursday),
        "FR" => Some(JiffWeekday::Friday),
        "SA" => Some(JiffWeekday::Saturday),
        "SU" => Some(JiffWeekday::Sunday),
        _ => None,
    }
}

fn parse_byday_token(tok: &str) -> Option<ByDaySpec> {
    if tok.len() < 2 {
        return None;
    }
    let split_at = tok.len() - 2;
    let wd = parse_weekday(&tok[split_at..])?;
    let ord_str = &tok[..split_at];
    let ordinal = if ord_str.is_empty() {
        None
    } else {
        let n: i8 = ord_str.parse().ok()?;
        if n == 0 || !(-53..=53).contains(&n) {
            return None;
        }
        Some(n)
    };
    Some(ByDaySpec {
        ordinal,
        weekday: wd,
    })
}

// ============================================================================
// VEVENT Materialization & Bounded RRULE Expansion
// ============================================================================

#[derive(Debug, Default)]
struct RawVEvent {
    uid: Option<String>,
    summary: Option<String>,
    location: Option<String>,
    status: Option<String>,
    dtstart: Option<IcsDateTime>,
    dtend: Option<IcsDateTime>,
    duration: Option<IcsDuration>,
    rrule: Option<RRule>,
    exdates: Vec<IcsDateTime>,
    recurrence_id: Option<IcsDateTime>,
}

fn compute_event_duration_ms(ev: &RawVEvent, dtstart: &IcsDateTime) -> (i64, i64) {
    // Returns (duration_days_for_all_day, duration_ms_for_timed)
    if dtstart.is_all_day() {
        if let Some(dtend) = &ev.dtend {
            let days = dtstart
                .date()
                .until(dtend.date())
                .map_or(1, |span| i64::from(span.get_days()))
                .max(1);
            return (days, days * 86_400_000);
        }
        if let Some(dur) = ev.duration {
            let days = dur.days.max(1);
            return (days, days * 86_400_000);
        }
        return (1, 86_400_000);
    }

    if let Some(dtend) = &ev.dtend {
        let start_ms = dtstart.to_utc_timestamp().as_millisecond();
        let end_ms = dtend.to_utc_timestamp().as_millisecond();
        let dur_ms = (end_ms - start_ms).max(0);
        return (1, dur_ms);
    }
    if let Some(dur) = ev.duration {
        let total_secs = dur.days.saturating_mul(86_400).saturating_add(dur.seconds);
        return (1, total_secs.max(0).saturating_mul(1_000));
    }
    // Default timed duration if neither DTEND nor DURATION: 0 ms (instantaneous / start == end).
    (1, 0)
}

fn build_occurrence(
    uid: &str,
    ev: &RawVEvent,
    occ_start: &IcsDateTime,
    all_day_span_days: i64,
    timed_duration_ms: i64,
) -> ParsedCalendarEvent {
    let title = ev
        .summary
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "(Untitled event)".to_string());

    if occ_start.is_all_day() {
        let start_d = occ_start.date();
        let inclusive_end_d = start_d
            .checked_add((all_day_span_days - 1).max(0).days())
            .unwrap_or(start_d);
        let start_ms = occ_start.to_utc_timestamp().as_millisecond();
        let exclusive_end = start_d
            .checked_add(all_day_span_days.max(1).days())
            .unwrap_or(start_d);
        let end_ms = IcsDateTime::AllDay(exclusive_end)
            .to_utc_timestamp()
            .as_millisecond();
        return ParsedCalendarEvent {
            uid: uid.to_string(),
            title,
            start_date: from_jiff_date(start_d),
            end_date: from_jiff_date(inclusive_end_d),
            start_at_ms: Timestamp(start_ms),
            end_at_ms: Timestamp(end_ms),
            start_time_local: None,
            end_time_local: None,
            all_day: true,
            timezone: None,
            location: ev.location.clone(),
            status: ev.status.clone(),
        };
    }

    let start_ts = occ_start.to_utc_timestamp();
    let start_ms = start_ts.as_millisecond();
    let end_ms = start_ms.saturating_add(timed_duration_ms);
    let end_ts = JiffTimestamp::from_millisecond(end_ms).unwrap_or(start_ts);

    let tz = occ_start.tzid().map_or(TimeZone::UTC, resolve_tz);
    let start_zoned = tz.to_datetime(start_ts);
    let end_zoned = tz.to_datetime(end_ts);

    let start_date = from_jiff_date(start_zoned.date());
    // If end time is 00:00:00 on a later day and duration > 0, inclusive end date is previous day.
    let end_date = if timed_duration_ms > 0
        && end_zoned.date() > start_zoned.date()
        && end_zoned.hour() == 0
        && end_zoned.minute() == 0
        && end_zoned.second() == 0
    {
        from_jiff_date(end_zoned.date().yesterday().unwrap_or(end_zoned.date()))
    } else {
        from_jiff_date(end_zoned.date())
    };

    let start_time_local = format!("{:02}:{:02}", start_zoned.hour(), start_zoned.minute());
    let end_time_local = format!("{:02}:{:02}", end_zoned.hour(), end_zoned.minute());

    ParsedCalendarEvent {
        uid: uid.to_string(),
        title,
        start_date,
        end_date,
        start_at_ms: Timestamp(start_ms),
        end_at_ms: Timestamp(end_ms),
        start_time_local: Some(start_time_local),
        end_time_local: Some(end_time_local),
        all_day: false,
        timezone: occ_start.tzid().map(ToString::to_string),
        location: ev.location.clone(),
        status: ev.status.clone(),
    }
}

fn overlaps_window(ev: &ParsedCalendarEvent, window: ExpansionWindow) -> bool {
    ev.start_date <= window.end && ev.end_date >= window.start
}

fn expand_vevent(
    uid: &str,
    ev: &RawVEvent,
    dtstart: &IcsDateTime,
    extra_exclusions: &[IcsDateTime],
    window: ExpansionWindow,
) -> (Vec<ParsedCalendarEvent>, bool) {
    let (all_day_span_days, timed_duration_ms) = compute_event_duration_ms(ev, dtstart);

    // Non-recurring event
    let Some(rrule) = &ev.rrule else {
        let occ = build_occurrence(uid, ev, dtstart, all_day_span_days, timed_duration_ms);
        if overlaps_window(&occ, window) {
            return (vec![occ], false);
        }
        return (Vec::new(), false);
    };

    // Build EXDATE & RECURRENCE-ID exclusion sets
    let mut excluded_ms: HashSet<i64> = HashSet::new();
    let mut excluded_dates: HashSet<Date> = HashSet::new();
    for ex in ev.exdates.iter().chain(extra_exclusions.iter()) {
        if ex.is_all_day() || dtstart.is_all_day() {
            excluded_dates.insert(ex.date());
        } else {
            excluded_ms.insert(ex.to_utc_timestamp().as_millisecond());
        }
    }

    let win_start_jiff = to_jiff_date(window.start);
    let win_end_jiff = to_jiff_date(window.end);
    let span_padding_days = if dtstart.is_all_day() {
        all_day_span_days.max(1)
    } else {
        (timed_duration_ms / 86_400_000).max(0) + 1
    };
    let effective_earliest = win_start_jiff
        .checked_sub(span_padding_days.days())
        .unwrap_or(win_start_jiff);

    let dtstart_date = dtstart.date();
    let dtstart_ms = dtstart.to_utc_timestamp().as_millisecond();

    let mut results: Vec<ParsedCalendarEvent> = Vec::new();
    let mut truncated = false;
    let mut total_emitted_in_series: usize = 0;
    let mut iterations: usize = 0;

    // Fast-forward start period only when COUNT is not specified (since COUNT requires counting from DTSTART).
    let mut period_index: i64 = if rrule.count.is_none() && dtstart_date < effective_earliest {
        compute_fast_forward_period(rrule, dtstart_date, effective_earliest)
    } else {
        0
    };

    loop {
        if iterations >= MAX_EXPANSION_ITERATIONS_PER_EVENT {
            truncated = true;
            break;
        }
        if results.len() >= MAX_OCCURRENCES_PER_EVENT {
            truncated = true;
            break;
        }
        iterations += 1;

        let Some(candidates) = generate_period_candidates(rrule, dtstart_date, period_index) else {
            break;
        };
        period_index += 1;

        // Check if the earliest possible date of this period already passed window_end + 1d or UNTIL.
        if let Some(first_candidate) = candidates.first() {
            if *first_candidate > win_end_jiff.checked_add(1.days()).unwrap_or(win_end_jiff) {
                break;
            }
            if let Some(u_date) = rrule.until_date
                && *first_candidate > u_date.checked_add(1.days()).unwrap_or(u_date)
            {
                break;
            }
        }

        let mut hit_terminal_bound = false;
        for cand_date in candidates {
            if cand_date < dtstart_date {
                continue;
            }

            let occ_dt = dtstart.with_date(cand_date);
            let occ_ms = occ_dt.to_utc_timestamp().as_millisecond();

            // RFC 5545: occurrence must be >= DTSTART
            if occ_ms < dtstart_ms {
                continue;
            }

            // Check UNTIL bound
            if dtstart.is_all_day() {
                if let Some(u_date) = rrule.until_date
                    && cand_date > u_date
                {
                    hit_terminal_bound = true;
                    break;
                }
            } else if let Some(u_ms) = rrule.until_ms
                && occ_ms > u_ms
            {
                hit_terminal_bound = true;
                break;
            }

            // RFC 5545: COUNT counts all instances generated by RRULE (before EXDATE removal).
            total_emitted_in_series += 1;
            if let Some(max_count) = rrule.count
                && total_emitted_in_series > max_count
            {
                hit_terminal_bound = true;
                break;
            }

            // Past window end (allow +1 day for TZ shift)
            if cand_date > win_end_jiff.checked_add(1.days()).unwrap_or(win_end_jiff) {
                hit_terminal_bound = true;
                break;
            }

            // Skip EXDATE / RECURRENCE-ID exclusions
            if excluded_dates.contains(&cand_date) || excluded_ms.contains(&occ_ms) {
                continue;
            }

            let occ = build_occurrence(uid, ev, &occ_dt, all_day_span_days, timed_duration_ms);
            if overlaps_window(&occ, window) {
                results.push(occ);
                if results.len() >= MAX_OCCURRENCES_PER_EVENT {
                    truncated = true;
                    hit_terminal_bound = true;
                    break;
                }
            }
        }

        if hit_terminal_bound {
            break;
        }
    }

    (results, truncated)
}

fn compute_fast_forward_period(rrule: &RRule, dtstart: Date, target: Date) -> i64 {
    let interval = rrule.interval.max(1);
    match rrule.freq {
        RRuleFreq::Daily => {
            let days = dtstart.until(target).map_or(0, |s| i64::from(s.get_days()));
            (days / interval).saturating_sub(1).max(0)
        }
        RRuleFreq::Weekly => {
            let days = dtstart.until(target).map_or(0, |s| i64::from(s.get_days()));
            let weeks = days / 7;
            (weeks / interval).saturating_sub(1).max(0)
        }
        RRuleFreq::Monthly => {
            let months = (i64::from(target.year()) - i64::from(dtstart.year())) * 12
                + (i64::from(target.month()) - i64::from(dtstart.month()));
            (months / interval).saturating_sub(1).max(0)
        }
        RRuleFreq::Yearly => {
            let years = i64::from(target.year()) - i64::from(dtstart.year());
            (years / interval).saturating_sub(1).max(0)
        }
    }
}

fn generate_period_candidates(
    rrule: &RRule,
    dtstart: Date,
    period_index: i64,
) -> Option<Vec<Date>> {
    let step = period_index.checked_mul(rrule.interval)?;
    match rrule.freq {
        RRuleFreq::Daily => {
            let date = dtstart.checked_add(Span::new().days(step)).ok()?;
            if !rrule.by_month.is_empty() && !rrule.by_month.contains(&date.month()) {
                return Some(Vec::new());
            }
            if !rrule.by_day.is_empty() && !rrule.by_day.iter().any(|b| b.weekday == date.weekday())
            {
                return Some(Vec::new());
            }
            if !rrule.by_month_day.is_empty() && !matches_bymonthday(date, &rrule.by_month_day) {
                return Some(Vec::new());
            }
            Some(vec![date])
        }
        RRuleFreq::Weekly => {
            let week_start_of_dtstart = start_of_week(dtstart, rrule.wkst);
            let target_week_start = week_start_of_dtstart
                .checked_add(Span::new().days(step.checked_mul(7)?))
                .ok()?;

            let weekdays: Vec<JiffWeekday> = if rrule.by_day.is_empty() {
                vec![dtstart.weekday()]
            } else {
                rrule.by_day.iter().map(|b| b.weekday).collect()
            };

            let mut out = Vec::new();
            for offset in 0..7i64 {
                if let Ok(d) = target_week_start.checked_add(Span::new().days(offset)) {
                    if !weekdays.contains(&d.weekday()) {
                        continue;
                    }
                    if !rrule.by_month.is_empty() && !rrule.by_month.contains(&d.month()) {
                        continue;
                    }
                    out.push(d);
                }
            }
            out.sort();
            out.dedup();
            Some(out)
        }
        RRuleFreq::Monthly => {
            let total_months =
                i64::from(dtstart.year()) * 12 + i64::from(dtstart.month() - 1) + step;
            let year = i16::try_from(total_months.div_euclid(12)).ok()?;
            let month = i8::try_from(total_months.rem_euclid(12) + 1).ok()?;
            if !rrule.by_month.is_empty() && !rrule.by_month.contains(&month) {
                return Some(Vec::new());
            }
            Some(candidates_in_month(year, month, dtstart.day(), rrule))
        }
        RRuleFreq::Yearly => {
            let year = i16::try_from(i64::from(dtstart.year()).checked_add(step)?).ok()?;
            let months: Vec<i8> = if rrule.by_month.is_empty() {
                vec![dtstart.month()]
            } else {
                let mut m = rrule.by_month.clone();
                m.sort();
                m.dedup();
                m
            };

            let mut out = Vec::new();
            for month in months {
                out.extend(candidates_in_month(year, month, dtstart.day(), rrule));
            }
            out.sort();
            out.dedup();
            Some(out)
        }
    }
}

fn candidates_in_month(year: i16, month: i8, default_day: i8, rrule: &RRule) -> Vec<Date> {
    let Ok(first_day) = Date::new(year, month, 1) else {
        return Vec::new();
    };
    let days_in_mo = first_day.days_in_month();
    let mut out = Vec::new();

    if !rrule.by_day.is_empty() {
        for spec in &rrule.by_day {
            let matching: Vec<Date> = (1..=days_in_mo)
                .filter_map(|d| Date::new(year, month, d).ok())
                .filter(|dt| dt.weekday() == spec.weekday)
                .collect();

            match spec.ordinal {
                None => out.extend(matching),
                Some(ord) if ord > 0 => {
                    if let Some(d) = matching.get((ord - 1) as usize) {
                        out.push(*d);
                    }
                }
                Some(ord) => {
                    let from_end = usize::from(ord.unsigned_abs());
                    if from_end <= matching.len() {
                        out.push(matching[matching.len() - from_end]);
                    }
                }
            }
        }
        if !rrule.by_month_day.is_empty() {
            out.retain(|d| matches_bymonthday(*d, &rrule.by_month_day));
        }
    } else if !rrule.by_month_day.is_empty() {
        for &md in &rrule.by_month_day {
            let resolved = if md > 0 { md } else { days_in_mo + 1 + md };
            if (1..=days_in_mo).contains(&resolved)
                && let Ok(d) = Date::new(year, month, resolved)
            {
                out.push(d);
            }
        }
    } else if default_day <= days_in_mo
        && let Ok(d) = Date::new(year, month, default_day)
    {
        out.push(d);
    }

    out.sort();
    out.dedup();
    out
}

fn matches_bymonthday(date: Date, by_month_day: &[i8]) -> bool {
    let dim = date.days_in_month();
    let day = date.day();
    by_month_day.iter().any(|&md| {
        if md > 0 {
            md == day
        } else {
            dim + 1 + md == day
        }
    })
}

fn start_of_week(date: Date, wkst: JiffWeekday) -> Date {
    let cur = i64::from(date.weekday().to_monday_zero_offset());
    let start = i64::from(wkst.to_monday_zero_offset());
    let diff = (cur - start).rem_euclid(7);
    date.checked_sub(Span::new().days(diff)).unwrap_or(date)
}

fn to_jiff_date(d: CalendarDate) -> Date {
    let y = i16::try_from(d.year()).unwrap_or(2026);
    let m = i8::try_from(d.month()).unwrap_or(1);
    let day = i8::try_from(d.day()).unwrap_or(1);
    Date::new(y, m, day).expect("CalendarDate is always a valid Gregorian date")
}

fn from_jiff_date(d: Date) -> CalendarDate {
    CalendarDate::new(
        i32::from(d.year()),
        u8::try_from(d.month()).unwrap_or(1),
        u8::try_from(d.day()).unwrap_or(1),
    )
    .expect("jiff::civil::Date is always a valid CalendarDate")
}
