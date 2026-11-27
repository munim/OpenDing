//! Quick-entry shorthand parser backed by `opending_core::CalendarDate`.

use std::str::FromStr;

use opending_core::{CalendarDate, DomainError, PlanningBucket};
use serde::{Deserialize, Serialize};

/// Structured output extracted from a quick-entry text string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickEntryParsed {
    /// Clean task title with parsed shorthand tokens stripped.
    pub title: String,
    /// Extracted tag names (without leading `#`), preserving first-seen order.
    pub tags: Vec<String>,
    /// Extracted hard calendar deadline (`!YYYY-MM-DD`, `!today`, `!tomorrow`, `!+Nd`).
    pub deadline: Option<CalendarDate>,
    /// Extracted effort estimate in minutes (`~15m`, `~1h`, `~1h30m`).
    pub effort_minutes: Option<u16>,
    /// Extracted planning bucket (`today`, `tonight`, `tomorrow`, `someday`, `@YYYY-MM-DD`).
    pub planning: Option<PlanningBucket>,
    /// Whether "This Evening" intent was requested (e.g., `tonight`).
    pub evening_intent: bool,
}

/// Parses quick-entry shorthand tokens against a reference `today` date (`YYYY-MM-DD`).
pub fn parse_quick_entry(input: &str, today_iso: &str) -> Result<QuickEntryParsed, DomainError> {
    let today = CalendarDate::from_str(today_iso.trim())?;

    let mut title_tokens: Vec<&str> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut deadline: Option<CalendarDate> = None;
    let mut effort_minutes: Option<u16> = None;
    let mut planning: Option<PlanningBucket> = None;
    let mut evening_intent = false;

    for raw in input.split_whitespace() {
        if let Some(tag) = parse_tag_token(raw) {
            if !tags
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(tag))
            {
                tags.push(tag.to_string());
            }
            continue;
        }

        if let Some(parsed_deadline) = parse_deadline_token(raw, today)? {
            deadline = Some(parsed_deadline);
            continue;
        }

        if let Some(minutes) = parse_effort_token(raw) {
            effort_minutes = Some(minutes);
            continue;
        }

        if let Some((bucket, evening)) = parse_schedule_token(raw, today)? {
            planning = Some(bucket);
            evening_intent = evening;
            continue;
        }

        title_tokens.push(raw);
    }

    Ok(QuickEntryParsed {
        title: title_tokens.join(" "),
        tags,
        deadline,
        effort_minutes,
        planning,
        evening_intent,
    })
}

fn parse_tag_token(token: &str) -> Option<&str> {
    let stripped = token.strip_prefix('#')?;
    let trimmed = stripped.trim_end_matches([',', '.', ';', ':']);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/'))
    {
        Some(trimmed)
    } else {
        None
    }
}

fn parse_deadline_token(
    token: &str,
    today: CalendarDate,
) -> Result<Option<CalendarDate>, DomainError> {
    let Some(rest) = token.strip_prefix('!') else {
        return Ok(None);
    };
    if rest.is_empty() {
        return Ok(None);
    }
    let lower = rest.to_ascii_lowercase();
    match lower.as_str() {
        "today" => return Ok(Some(today)),
        "tomorrow" | "tmr" => return Ok(Some(today.add_days(1)?)),
        _ => {}
    }

    if let Some(days_str) = lower.strip_prefix('+').and_then(|s| s.strip_suffix('d'))
        && let Ok(days) = days_str.parse::<i32>()
        && days >= 0
    {
        return Ok(Some(today.add_days(days)?));
    }

    if let Ok(date) = CalendarDate::from_str(rest) {
        return Ok(Some(date));
    }

    Ok(None)
}

fn parse_effort_token(token: &str) -> Option<u16> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();

    if let Some(h_idx) = lower.find('h') {
        let hours: u32 = lower[..h_idx].parse().ok()?;
        let after_h = &lower[h_idx + 1..];
        let mins: u32 = if after_h.is_empty() {
            0
        } else {
            let m_part = after_h
                .strip_suffix("min")
                .or_else(|| after_h.strip_suffix('m'))?;
            m_part.parse().ok()?
        };
        let total = hours.checked_mul(60)?.checked_add(mins)?;
        if total == 0 {
            return None;
        }
        return u16::try_from(total).ok();
    }

    let mins_str = lower
        .strip_suffix("min")
        .or_else(|| lower.strip_suffix('m'))?;
    let mins: u16 = mins_str.parse().ok()?;
    if mins == 0 { None } else { Some(mins) }
}

fn parse_schedule_token(
    token: &str,
    today: CalendarDate,
) -> Result<Option<(PlanningBucket, bool)>, DomainError> {
    let normalized = token.strip_prefix('@').unwrap_or(token);
    let lower = normalized.to_ascii_lowercase();

    match lower.as_str() {
        "today" => Ok(Some((PlanningBucket::Scheduled(today), false))),
        "tonight" | "evening" => Ok(Some((PlanningBucket::Scheduled(today), true))),
        "tomorrow" | "tmr" => Ok(Some((PlanningBucket::Scheduled(today.add_days(1)?), false))),
        "someday" => Ok(Some((PlanningBucket::Someday, false))),
        _ => {
            if token.starts_with('@')
                && let Ok(date) = CalendarDate::from_str(normalized)
            {
                return Ok(Some((PlanningBucket::Scheduled(date), false)));
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_deadline_effort_and_schedule_tokens() {
        let parsed = parse_quick_entry(
            "Ship WASM bridge #wasm #local-first !2026-12-01 ~45m tonight",
            "2026-11-27",
        )
        .unwrap();

        assert_eq!(parsed.title, "Ship WASM bridge");
        assert_eq!(parsed.tags, vec!["wasm", "local-first"]);
        assert_eq!(
            parsed.deadline,
            Some(CalendarDate::new(2026, 12, 1).unwrap())
        );
        assert_eq!(parsed.effort_minutes, Some(45));
        assert_eq!(
            parsed.planning,
            Some(PlanningBucket::Scheduled(
                CalendarDate::new(2026, 11, 27).unwrap()
            ))
        );
        assert!(parsed.evening_intent);
    }

    #[test]
    fn parses_relative_dates_and_compound_effort() {
        let parsed = parse_quick_entry(
            "Prepare release notes tomorrow !+3d ~1h30m #release #Release",
            "2026-11-27",
        )
        .unwrap();

        assert_eq!(parsed.title, "Prepare release notes");
        assert_eq!(parsed.tags, vec!["release"]);
        assert_eq!(
            parsed.deadline,
            Some(CalendarDate::new(2026, 11, 30).unwrap())
        );
        assert_eq!(parsed.effort_minutes, Some(90));
        assert_eq!(
            parsed.planning,
            Some(PlanningBucket::Scheduled(
                CalendarDate::new(2026, 11, 28).unwrap()
            ))
        );
        assert!(!parsed.evening_intent);
    }

    #[test]
    fn rejects_invalid_today_date() {
        let err = parse_quick_entry("Buy milk today", "2026-02-30").unwrap_err();
        assert!(matches!(err, DomainError::InvalidDate { .. }));
    }
}
