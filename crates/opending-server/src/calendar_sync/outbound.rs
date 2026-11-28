//! Strictly RFC 5545-compliant outbound read-only `.ics` feed generator with 75-octet UTF-8-safe
//! line folding, stable `UID:<task_id>@opending`, strong ETag / `304 Not Modified`, and
//! revocable secret token authentication (`SHA-256` + `subtle` constant-time lookup).

use std::collections::{HashMap, HashSet};

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, ToSpan};
use opending_core::{
    CalendarDate, LifecycleState, PlanningBucket, Reminder, ReminderState, Task, Timestamp, UserId,
    UserTaskPlan,
};

use crate::auth::crypto::{constant_time_str_eq, generate_random_token, sha256_hex};
use crate::calendar_sync::store::OutboundFeedScope;
use crate::db::{CalendarFeed, CalendarFeedDirection, DbError, Repository};

/// Number of random bytes used for revocable outbound `.ics` feed tokens (256 bits).
pub const OUTBOUND_TOKEN_BYTES: usize = 32;

/// RFC 5545 maximum line length in octets (excluding CRLF).
pub const RFC5545_MAX_OCTETS: usize = 75;

/// RFC 5545 `PRODID` emitted in OpenDing outbound `.ics` feeds.
pub const OPENDING_ICS_PRODID: &str = "-//OpenDing//Calendar//EN";

/// Cache-Control header value for outbound `.ics` feeds.
pub const OUTBOUND_CACHE_CONTROL: &str = "private, max-age=300";

/// Options controlling outbound `.ics` generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundFeedOptions {
    /// Whether to include both scheduled tasks and deadlines, or deadlines only.
    pub scope: OutboundFeedScope,
    /// Whether to emit `DESCRIPTION` containing task notes (defaults to `false`).
    pub include_notes: bool,
    /// Calendar display name (`X-WR-CALNAME`).
    pub calendar_name: String,
}

impl Default for OutboundFeedOptions {
    fn default() -> Self {
        Self {
            scope: OutboundFeedScope::ScheduledAndDeadlines,
            include_notes: false,
            calendar_name: "OpenDing".to_string(),
        }
    }
}

/// Generated outbound `.ics` document paired with its strong `ETag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedOutboundFeed {
    /// Complete CRLF-delimited, 75-octet folded RFC 5545 `VCALENDAR` body.
    pub body: String,
    /// Strong quoted ETag (`"<sha256_prefix>"`).
    pub etag: String,
}

/// Newly minted outbound feed secret token pair.
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedOutboundToken {
    /// Plaintext secret token (returned once or encrypted at rest for authenticated owner).
    pub plaintext: String,
    /// Lowercase hex SHA-256 digest stored in `CalendarFeed.token_hash`.
    pub hash: String,
}

impl std::fmt::Debug for GeneratedOutboundToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratedOutboundToken")
            .field("plaintext", &"[REDACTED]")
            .field("hash", &self.hash)
            .finish()
    }
}

/// Generates a fresh 256-bit CSPRNG outbound calendar feed token and its SHA-256 hash.
#[must_use]
pub fn generate_outbound_token() -> GeneratedOutboundToken {
    let plaintext = generate_random_token(OUTBOUND_TOKEN_BYTES);
    let hash = sha256_hex(plaintext.as_bytes());
    GeneratedOutboundToken { plaintext, hash }
}

/// Strips an optional trailing `.ics` suffix from a path token segment.
#[must_use]
pub fn normalize_feed_token_param(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_suffix(".ics")
        .or_else(|| trimmed.strip_suffix(".ICS"))
        .unwrap_or(trimmed)
}

/// Looks up an active outbound [`CalendarFeed`] by plaintext token using SHA-256 + `subtle`
/// constant-time verification against `IntegrationRepo`.
pub async fn authenticate_outbound_token(
    repo: &dyn Repository,
    raw_token_param: &str,
) -> Result<Option<CalendarFeed>, DbError> {
    let clean = normalize_feed_token_param(raw_token_param);
    if clean.is_empty() || clean.len() > 256 {
        return Ok(None);
    }
    let token_hash = sha256_hex(clean.as_bytes());
    let Some(feed) = repo.get_calendar_feed_by_token_hash(&token_hash).await? else {
        return Ok(None);
    };

    if feed.direction != CalendarFeedDirection::Outbound || !feed.enabled {
        return Ok(None);
    }

    let Some(stored_hash) = feed.token_hash.as_deref() else {
        return Ok(None);
    };
    if !constant_time_str_eq(stored_hash, &token_hash) {
        return Ok(None);
    }

    Ok(Some(feed))
}

/// Escapes RFC 5545 TEXT values (`\`, `;`, `,`, and newlines).
#[must_use]
pub fn escape_ics_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    for ch in normalized.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

/// Folds a single RFC 5545 content line to at most 75 UTF-8 octets per line (excluding CRLF),
/// never splitting a multi-byte UTF-8 character across a fold boundary.
#[must_use]
pub fn fold_ics_line(line: &str) -> String {
    if line.len() <= RFC5545_MAX_OCTETS {
        return line.to_string();
    }

    let mut out = String::with_capacity(line.len() + (line.len() / 70) * 3);
    let mut current_octets = 0usize;
    let mut is_first_line = true;

    for ch in line.chars() {
        let ch_len = ch.len_utf8();
        let limit = if is_first_line {
            RFC5545_MAX_OCTETS
        } else {
            RFC5545_MAX_OCTETS - 1 // Account for leading continuation space (0x20)
        };
        if current_octets > 0 && current_octets + ch_len > limit {
            out.push_str("\r\n ");
            current_octets = 0;
            is_first_line = false;
        }
        out.push(ch);
        current_octets += ch_len;
    }

    out
}

/// Checks whether an HTTP `If-None-Match` header matches `strong_etag`.
#[must_use]
pub fn if_none_match_matches(if_none_match: Option<&str>, strong_etag: &str) -> bool {
    let Some(header) = if_none_match else {
        return false;
    };
    let expected = strong_etag.trim();
    for candidate in header.split(',') {
        let token = candidate.trim();
        if token == "*" {
            return true;
        }
        let unweakened = token.strip_prefix("W/").unwrap_or(token).trim();
        if unweakened == expected {
            return true;
        }
    }
    false
}

/// Task bundled with its personal plan and optional active reminder for outbound `.ics` rendering.
#[derive(Debug, Clone)]
pub struct OutboundTaskEntry {
    /// Core task entity.
    pub task: Task,
    /// User's personal planning overlay (if present).
    pub plan: Option<UserTaskPlan>,
    /// Active non-dismissed reminder (if present, turns scheduled task into a timed VEVENT).
    pub active_reminder: Option<Reminder>,
}

/// Loads all non-trashed tasks relevant to `user_id` (owned tasks + shared tasks in `user_task_plans`)
/// along with their active reminders, and renders the outbound `.ics` feed.
pub async fn build_outbound_feed_for_user(
    repo: &dyn Repository,
    user_id: UserId,
    options: &OutboundFeedOptions,
) -> Result<RenderedOutboundFeed, DbError> {
    let owned_tasks = repo.list_tasks_by_owner(user_id, false).await?;
    let plans = repo.list_user_task_plans(user_id, None).await?;

    let mut plan_by_task: HashMap<_, UserTaskPlan> = HashMap::with_capacity(plans.len());
    for plan in plans {
        plan_by_task.insert(plan.task_id, plan);
    }

    let mut tasks_by_id: HashMap<_, Task> = HashMap::new();
    for task in owned_tasks {
        if !task.is_trashed() {
            tasks_by_id.insert(task.id, task);
        }
    }

    // Include any non-trashed shared tasks that the user explicitly planned in their personal plans.
    let extra_task_ids: Vec<_> = plan_by_task
        .keys()
        .copied()
        .filter(|tid| !tasks_by_id.contains_key(tid))
        .collect();
    for tid in extra_task_ids {
        if let Some(task) = repo.get_task(tid).await?
            && !task.is_trashed()
        {
            tasks_by_id.insert(task.id, task);
        }
    }

    let mut entries: Vec<OutboundTaskEntry> = Vec::with_capacity(tasks_by_id.len());
    for (task_id, task) in tasks_by_id {
        let plan = plan_by_task.get(&task_id).cloned();
        let is_scheduled = plan
            .as_ref()
            .is_some_and(|p| matches!(p.planning, PlanningBucket::Scheduled(_)));
        let has_deadline = task.deadline.is_some();

        let needed = match options.scope {
            OutboundFeedScope::ScheduledAndDeadlines => is_scheduled || has_deadline,
            OutboundFeedScope::DeadlinesOnly => has_deadline,
        };
        if !needed {
            continue;
        }

        let active_reminder =
            if is_scheduled && options.scope == OutboundFeedScope::ScheduledAndDeadlines {
                let reminders = repo.list_reminders_by_task(task_id).await?;
                reminders
                    .into_iter()
                    .find(|r| !matches!(r.state, ReminderState::Dismissed { .. }))
            } else {
                None
            };

        entries.push(OutboundTaskEntry {
            task,
            plan,
            active_reminder,
        });
    }

    Ok(render_outbound_ics(&entries, options))
}

/// Renders a deterministic, RFC 5545-compliant `.ics` feed from `entries` and `options`.
#[must_use]
pub fn render_outbound_ics(
    entries: &[OutboundTaskEntry],
    options: &OutboundFeedOptions,
) -> RenderedOutboundFeed {
    let mut vevents: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut seen_uids: HashSet<String> = HashSet::new();

    for entry in entries {
        let task = &entry.task;
        // Strict defense-in-depth: never export trashed tasks!
        if task.is_trashed() {
            continue;
        }

        let dtstamp_ms = entry.plan.as_ref().map_or(task.updated_at, |p| {
            Timestamp(task.updated_at.0.max(p.updated_at.0))
        });
        let dtstamp = format_utc_timestamp(dtstamp_ms);
        let status = match task.lifecycle {
            LifecycleState::Open => "CONFIRMED",
            LifecycleState::Completed { .. } => "COMPLETED",
            LifecycleState::Canceled { .. } => "CANCELLED",
        };

        let mut emitted_scheduled = false;
        if options.scope == OutboundFeedScope::ScheduledAndDeadlines
            && let Some(PlanningBucket::Scheduled(sched_date)) =
                entry.plan.as_ref().map(|p| p.planning)
        {
            let uid = format!("{}@opending", task.id);
            if seen_uids.insert(uid.clone()) {
                let mut lines = Vec::with_capacity(10);
                lines.push("BEGIN:VEVENT".to_string());
                lines.push(format!("UID:{uid}"));
                lines.push(format!("DTSTAMP:{dtstamp}"));

                if let Some(reminder) = &entry.active_reminder {
                    let duration_mins = i64::from(task.effort_minutes.unwrap_or(30).max(15));
                    let (dtstart_line, dtend_line) =
                        format_timed_bounds(sched_date, reminder, duration_mins);
                    lines.push(dtstart_line);
                    lines.push(dtend_line);
                } else {
                    lines.push(format!(
                        "DTSTART;VALUE=DATE:{}",
                        format_yyyymmdd(sched_date)
                    ));
                    lines.push(format!(
                        "DTEND;VALUE=DATE:{}",
                        format_yyyymmdd(next_day(sched_date))
                    ));
                }

                lines.push(format!("SUMMARY:{}", escape_ics_text(&task.title)));
                if options.include_notes && !task.notes.trim().is_empty() {
                    lines.push(format!("DESCRIPTION:{}", escape_ics_text(&task.notes)));
                }
                lines.push(format!("STATUS:{status}"));
                lines.push("END:VEVENT".to_string());

                vevents.push((sched_date.to_string(), uid, lines));
                emitted_scheduled = true;
            }
        }

        if let Some(deadline_date) = task.deadline {
            let uid = if emitted_scheduled {
                format!("{}-deadline@opending", task.id)
            } else {
                format!("{}@opending", task.id)
            };
            if seen_uids.insert(uid.clone()) {
                let mut lines = Vec::with_capacity(9);
                lines.push("BEGIN:VEVENT".to_string());
                lines.push(format!("UID:{uid}"));
                lines.push(format!("DTSTAMP:{dtstamp}"));
                lines.push(format!(
                    "DTSTART;VALUE=DATE:{}",
                    format_yyyymmdd(deadline_date)
                ));
                lines.push(format!(
                    "DTEND;VALUE=DATE:{}",
                    format_yyyymmdd(next_day(deadline_date))
                ));
                let summary = format!("⚑ Deadline: {}", task.title);
                lines.push(format!("SUMMARY:{}", escape_ics_text(&summary)));
                if options.include_notes && !task.notes.trim().is_empty() {
                    lines.push(format!("DESCRIPTION:{}", escape_ics_text(&task.notes)));
                }
                lines.push(format!("STATUS:{status}"));
                lines.push("END:VEVENT".to_string());

                vevents.push((deadline_date.to_string(), uid, lines));
            }
        }
    }

    // Deterministic sort for strong ETag stability
    vevents.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut raw_lines: Vec<String> = Vec::with_capacity(8 + vevents.len() * 10);
    raw_lines.push("BEGIN:VCALENDAR".to_string());
    raw_lines.push("VERSION:2.0".to_string());
    raw_lines.push(format!("PRODID:{OPENDING_ICS_PRODID}"));
    raw_lines.push("CALSCALE:GREGORIAN".to_string());
    raw_lines.push("METHOD:PUBLISH".to_string());
    raw_lines.push(format!(
        "X-WR-CALNAME:{}",
        escape_ics_text(&options.calendar_name)
    ));
    for (_, _, event_lines) in vevents {
        raw_lines.extend(event_lines);
    }
    raw_lines.push("END:VCALENDAR".to_string());

    let mut body = String::with_capacity(raw_lines.len() * 40);
    for line in raw_lines {
        body.push_str(&fold_ics_line(&line));
        body.push_str("\r\n");
    }

    let hash = sha256_hex(body.as_bytes());
    let etag = format!("\"{}\"", &hash[..32]);

    RenderedOutboundFeed { body, etag }
}

fn format_timed_bounds(
    sched_date: CalendarDate,
    reminder: &Reminder,
    duration_mins: i64,
) -> (String, String) {
    let year = i16::try_from(sched_date.year()).unwrap_or(2026);
    let month = i8::try_from(sched_date.month()).unwrap_or(1);
    let day = i8::try_from(sched_date.day()).unwrap_or(1);
    let hour = i8::try_from(reminder.time.hour()).unwrap_or(9);
    let minute = i8::try_from(reminder.time.minute()).unwrap_or(0);

    let date = Date::new(year, month, day).unwrap_or(Date::constant(2026, 1, 1));
    let time = Time::new(hour, minute, 0, 0).unwrap_or(Time::constant(9, 0, 0, 0));
    let start_dt = date.to_datetime(time);
    let end_dt = start_dt
        .checked_add(duration_mins.minutes())
        .unwrap_or(start_dt);

    let tz_str = reminder.timezone.as_str().trim();
    if TimeZone::get(tz_str).is_ok() && !tz_str.eq_ignore_ascii_case("UTC") {
        let start_val = format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            start_dt.year(),
            start_dt.month(),
            start_dt.day(),
            start_dt.hour(),
            start_dt.minute(),
            start_dt.second()
        );
        let end_val = format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            end_dt.year(),
            end_dt.month(),
            end_dt.day(),
            end_dt.hour(),
            end_dt.minute(),
            end_dt.second()
        );
        (
            format!("DTSTART;TZID={tz_str}:{start_val}"),
            format!("DTEND;TZID={tz_str}:{end_val}"),
        )
    } else {
        let start_val = format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            start_dt.year(),
            start_dt.month(),
            start_dt.day(),
            start_dt.hour(),
            start_dt.minute(),
            start_dt.second()
        );
        let end_val = format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            end_dt.year(),
            end_dt.month(),
            end_dt.day(),
            end_dt.hour(),
            end_dt.minute(),
            end_dt.second()
        );
        (format!("DTSTART:{start_val}"), format!("DTEND:{end_val}"))
    }
}

fn format_yyyymmdd(date: CalendarDate) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

fn next_day(date: CalendarDate) -> CalendarDate {
    let year = i16::try_from(date.year()).unwrap_or(2026);
    let month = i8::try_from(date.month()).unwrap_or(1);
    let day = i8::try_from(date.day()).unwrap_or(1);
    let jdate = Date::new(year, month, day)
        .ok()
        .and_then(|d| d.tomorrow().ok());
    match jdate {
        Some(next) => CalendarDate::new(
            i32::from(next.year()),
            u8::try_from(next.month()).unwrap_or(1),
            u8::try_from(next.day()).unwrap_or(1),
        )
        .unwrap_or(date),
        None => date,
    }
}

fn format_utc_timestamp(ts: Timestamp) -> String {
    let jt = JiffTimestamp::from_millisecond(ts.0).unwrap_or(JiffTimestamp::UNIX_EPOCH);
    let z = TimeZone::UTC.to_datetime(jt);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}
