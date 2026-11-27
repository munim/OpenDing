//! Live boundary-safe capture token absorber with exact byte/char spans,
//! quoted-literal preservation, and URL preservation.

use serde::{Deserialize, Serialize};

use crate::calendar::CalendarDate;
use crate::model::ProjectId;
use crate::parser::date::{ParsedWhen, parse_natural_tokens};

/// Lightweight project reference for case-insensitive `@project` matching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    /// Target project identifier.
    pub id: ProjectId,
    /// Project display title.
    pub title: String,
}

/// Exact byte and Unicode scalar (`char`) span in the original capture input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TokenSpan {
    /// Inclusive start byte index (always a valid UTF-8 char boundary).
    pub byte_start: usize,
    /// Exclusive end byte index (always a valid UTF-8 char boundary).
    pub byte_end: usize,
    /// Inclusive start Unicode scalar (`char`) index.
    pub char_start: usize,
    /// Exclusive end Unicode scalar (`char`) index.
    pub char_end: usize,
}

/// Semantic kind and parsed value of an absorbed capture token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureTokenKind {
    /// `#tag` label (tag name without leading `#`).
    Tag {
        /// Extracted tag name.
        name: String,
    },
    /// `~15m`, `~1h`, `~1h30m` effort estimate in minutes.
    Effort {
        /// Effort estimate in minutes.
        minutes: u16,
    },
    /// `@project` matched case-insensitively against known projects.
    Project {
        /// Matched project identifier.
        project_id: ProjectId,
        /// Canonical title of the matched project.
        title: String,
    },
    /// `!fri`, `!dec 2`, `!tomorrow`, `!2026-12-02` hard calendar deadline.
    Deadline {
        /// Parsed hard deadline date.
        date: CalendarDate,
    },
    /// Natural-language schedule expression (`tonight`, `tomorrow`, `next fri`, `+3d`, `tomorrow 9am`).
    When(ParsedWhen),
}

/// Single absorbed shorthand token along with its raw substring and source span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedToken {
    /// Exact byte and char span in the original input string.
    pub span: TokenSpan,
    /// Original matched substring (`&input[span.byte_start..span.byte_end]`).
    pub raw: String,
    /// Semantic token payload.
    pub kind: CaptureTokenKind,
}

/// Output of live or finalized capture token absorption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureParseResult {
    /// Remaining title text with absorbed tokens removed.
    pub clean_title: String,
    /// Absorbed tokens in left-to-right source order with exact spans for UI animation.
    pub extracted_tokens: Vec<ExtractedToken>,
    /// Deduplicated extracted tag names (case-insensitively deduplicated, first-seen order).
    pub tags: Vec<String>,
    /// Last absorbed effort estimate in minutes, if any.
    pub effort_minutes: Option<u16>,
    /// Last absorbed known project ID, if any.
    pub project_id: Option<ProjectId>,
    /// Last absorbed hard calendar deadline, if any.
    pub deadline: Option<CalendarDate>,
    /// Last absorbed natural-language schedule intent, if any.
    pub when: Option<ParsedWhen>,
}

/// Absorbs completed whitespace-terminated shorthand tokens from a live capture input.
///
/// Boundary-safe: tokens at the end of `title` that are NOT followed by whitespace
/// are left untouched so half-typed words (e.g., `#gro`, `~1h`, `!dec 2`, `next fri`)
/// are never prematurely eaten during typing.
///
/// Preserves double-quoted literals (`"..."`) and URLs (e.g., `https://example.com#anchor`).
#[must_use]
pub fn absorb_capture_tokens(
    title: &str,
    local_today: CalendarDate,
    known_projects: &[ProjectRef],
) -> CaptureParseResult {
    absorb_with_mode(title, local_today, known_projects, true)
}

/// Absorbs shorthand tokens at submission time, treating end-of-input as a completed boundary.
///
/// Identical to [`absorb_capture_tokens`] except the final token does not require trailing
/// whitespace to be absorbed.
#[must_use]
pub fn finalize_capture_tokens(
    title: &str,
    local_today: CalendarDate,
    known_projects: &[ProjectRef],
) -> CaptureParseResult {
    absorb_with_mode(title, local_today, known_projects, false)
}

#[derive(Debug, Clone, Copy)]
struct RawSegment<'a> {
    text: &'a str,
    span: TokenSpan,
    quoted: bool,
    terminated_by_whitespace: bool,
}

fn absorb_with_mode(
    title: &str,
    local_today: CalendarDate,
    known_projects: &[ProjectRef],
    require_whitespace_termination: bool,
) -> CaptureParseResult {
    let segments = scan_segments(title);
    let max_project_words = known_projects
        .iter()
        .map(|p| p.title.split_whitespace().count())
        .max()
        .unwrap_or(0)
        .max(1);

    let mut clean_parts: Vec<&str> = Vec::with_capacity(segments.len());
    let mut extracted_tokens: Vec<ExtractedToken> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut effort_minutes: Option<u16> = None;
    let mut project_id: Option<ProjectId> = None;
    let mut deadline: Option<CalendarDate> = None;
    let mut when: Option<ParsedWhen> = None;

    let mut i = 0;
    while i < segments.len() {
        let seg = segments[i];
        if seg.quoted || is_url_like(seg.text) {
            clean_parts.push(seg.text);
            i += 1;
            continue;
        }

        let matched = try_match_at(
            title,
            &segments,
            i,
            local_today,
            known_projects,
            max_project_words,
            require_whitespace_termination,
        );

        if let Some((consumed, token)) = matched {
            match &token.kind {
                CaptureTokenKind::Tag { name } => {
                    if !tags
                        .iter()
                        .any(|existing| existing.to_lowercase() == name.to_lowercase())
                    {
                        tags.push(name.clone());
                    }
                }
                CaptureTokenKind::Effort { minutes } => {
                    effort_minutes = Some(*minutes);
                }
                CaptureTokenKind::Project {
                    project_id: pid, ..
                } => {
                    project_id = Some(*pid);
                }
                CaptureTokenKind::Deadline { date } => {
                    deadline = Some(*date);
                }
                CaptureTokenKind::When(parsed) => {
                    when = Some(parsed.clone());
                }
            }
            extracted_tokens.push(token);
            i += consumed;
        } else {
            clean_parts.push(seg.text);
            i += 1;
        }
    }

    CaptureParseResult {
        clean_title: clean_parts.join(" "),
        extracted_tokens,
        tags,
        effort_minutes,
        project_id,
        deadline,
        when,
    }
}

fn try_match_at(
    input: &str,
    segments: &[RawSegment<'_>],
    start: usize,
    local_today: CalendarDate,
    known_projects: &[ProjectRef],
    max_project_words: usize,
    require_whitespace_termination: bool,
) -> Option<(usize, ExtractedToken)> {
    let first = segments[start];
    let can_absorb_single = !require_whitespace_termination || first.terminated_by_whitespace;

    // 1. `#tag`
    if first.text.starts_with('#') {
        if can_absorb_single && let Some(name) = parse_tag_token(first.text) {
            return Some((
                1,
                build_token(
                    input,
                    first.span,
                    CaptureTokenKind::Tag {
                        name: name.to_string(),
                    },
                ),
            ));
        }
        return None;
    }

    // 2. `~effort`
    if first.text.starts_with('~') {
        if can_absorb_single && let Some(minutes) = parse_effort_token(first.text) {
            return Some((
                1,
                build_token(input, first.span, CaptureTokenKind::Effort { minutes }),
            ));
        }
        return None;
    }

    // 3. `@project`
    if first.text.starts_with('@') {
        return try_match_project(
            input,
            segments,
            start,
            known_projects,
            max_project_words,
            require_whitespace_termination,
        );
    }

    // 4. `!deadline` (1..=4 tokens: `!fri`, `!dec 2`, `!dec 2 2027`, `!in 5 days`, `!2026-12-02`)
    if first.text.starts_with('!') {
        return try_match_deadline(
            input,
            segments,
            start,
            local_today,
            require_whitespace_termination,
        );
    }

    // 5. Natural-language `when` tokens (longest match up to 6 tokens).
    try_match_when(
        input,
        segments,
        start,
        local_today,
        require_whitespace_termination,
    )
}

fn try_match_project(
    input: &str,
    segments: &[RawSegment<'_>],
    start: usize,
    known_projects: &[ProjectRef],
    max_project_words: usize,
    require_whitespace_termination: bool,
) -> Option<(usize, ExtractedToken)> {
    if known_projects.is_empty() {
        return None;
    }
    let first = segments[start];

    // Quoted project form: `@"OpenDing Core"`
    if let Some(quoted_body) = first
        .text
        .strip_prefix("@\"")
        .and_then(|s| s.strip_suffix('"'))
    {
        if require_whitespace_termination && !first.terminated_by_whitespace {
            return None;
        }
        let project = find_project_by_title(known_projects, quoted_body)?;
        return Some((
            1,
            build_token(
                input,
                first.span,
                CaptureTokenKind::Project {
                    project_id: project.id,
                    title: project.title.clone(),
                },
            ),
        ));
    }

    let first_rest = first.text.strip_prefix('@')?;
    if first_rest.is_empty() {
        return None;
    }

    let max_len = max_project_words.min(segments.len() - start);
    for len in (1..=max_len).rev() {
        let end = start + len - 1;
        if require_whitespace_termination && !segments[end].terminated_by_whitespace {
            continue;
        }
        if segments[start + 1..=end]
            .iter()
            .any(|s| s.quoted || is_url_like(s.text))
        {
            continue;
        }

        let candidate = if len == 1 {
            first_rest.to_string()
        } else {
            let mut joined = String::from(first_rest);
            for seg in &segments[start + 1..=end] {
                joined.push(' ');
                joined.push_str(seg.text);
            }
            joined
        };

        if let Some(project) = find_project_by_title(known_projects, &candidate) {
            let span = merge_spans(first.span, segments[end].span);
            return Some((
                len,
                build_token(
                    input,
                    span,
                    CaptureTokenKind::Project {
                        project_id: project.id,
                        title: project.title.clone(),
                    },
                ),
            ));
        }
    }

    None
}

fn find_project_by_title<'a>(
    known_projects: &'a [ProjectRef],
    candidate: &str,
) -> Option<&'a ProjectRef> {
    let normalized = normalize_title_for_match(candidate);
    if normalized.is_empty() {
        return None;
    }
    known_projects
        .iter()
        .find(|proj| normalize_title_for_match(&proj.title) == normalized)
}

fn normalize_title_for_match(s: &str) -> String {
    let mut out = String::new();
    for (idx, word) in s.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(&word.to_lowercase());
    }
    out
}

fn try_match_deadline(
    input: &str,
    segments: &[RawSegment<'_>],
    start: usize,
    local_today: CalendarDate,
    require_whitespace_termination: bool,
) -> Option<(usize, ExtractedToken)> {
    let first_rest = segments[start].text.strip_prefix('!')?;
    if first_rest.is_empty() {
        return None;
    }

    let max_len = 3.min(segments.len() - start);
    for len in (1..=max_len).rev() {
        let end = start + len - 1;
        if require_whitespace_termination && !segments[end].terminated_by_whitespace {
            continue;
        }
        if segments[start + 1..=end]
            .iter()
            .any(|s| s.quoted || is_url_like(s.text))
        {
            continue;
        }

        let mut owned: Vec<String> = Vec::with_capacity(len);
        owned.push(first_rest.to_ascii_lowercase());
        for seg in &segments[start + 1..=end] {
            owned.push(seg.text.to_ascii_lowercase());
        }
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();

        if let Some(parsed) = parse_natural_tokens(&refs, local_today)
            && parsed.reminder_time.is_none()
            && !parsed.evening_intent
            && let Some(date) = parsed.date()
        {
            let span = merge_spans(segments[start].span, segments[end].span);
            return Some((
                len,
                build_token(input, span, CaptureTokenKind::Deadline { date }),
            ));
        }
    }

    None
}

fn try_match_when(
    input: &str,
    segments: &[RawSegment<'_>],
    start: usize,
    local_today: CalendarDate,
    require_whitespace_termination: bool,
) -> Option<(usize, ExtractedToken)> {
    let max_len = 6.min(segments.len() - start);
    for len in (1..=max_len).rev() {
        let end = start + len - 1;
        if require_whitespace_termination && !segments[end].terminated_by_whitespace {
            continue;
        }
        if segments[start..=end]
            .iter()
            .any(|s| s.quoted || is_url_like(s.text))
        {
            continue;
        }

        let owned: Vec<String> = segments[start..=end]
            .iter()
            .map(|s| s.text.to_ascii_lowercase())
            .collect();
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();

        if let Some(parsed) = parse_natural_tokens(&refs, local_today) {
            let span = merge_spans(segments[start].span, segments[end].span);
            return Some((
                len,
                build_token(input, span, CaptureTokenKind::When(parsed)),
            ));
        }
    }

    None
}

fn build_token(input: &str, span: TokenSpan, kind: CaptureTokenKind) -> ExtractedToken {
    ExtractedToken {
        span,
        raw: input[span.byte_start..span.byte_end].to_string(),
        kind,
    }
}

const fn merge_spans(first: TokenSpan, last: TokenSpan) -> TokenSpan {
    TokenSpan {
        byte_start: first.byte_start,
        byte_end: last.byte_end,
        char_start: first.char_start,
        char_end: last.char_end,
    }
}

fn parse_tag_token(token: &str) -> Option<&str> {
    let name = token.strip_prefix('#')?;
    if name.is_empty() {
        return None;
    }
    if name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/'))
    {
        Some(name)
    } else {
        None
    }
}

/// Parses an effort shorthand token (`~15m`, `~1h`, `~1h30m`, `~45min`).
fn parse_effort_token(token: &str) -> Option<u16> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();

    if let Some(h_idx) = lower.find('h') {
        let hours_str = &lower[..h_idx];
        if hours_str.is_empty() || !hours_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let hours: u32 = hours_str.parse().ok()?;
        let after_h = &lower[h_idx + 1..];
        let after_h = after_h
            .strip_prefix("rs")
            .or_else(|| after_h.strip_prefix('r'))
            .unwrap_or(after_h);

        let mins: u32 = if after_h.is_empty() {
            0
        } else {
            let m_part = after_h
                .strip_suffix("mins")
                .or_else(|| after_h.strip_suffix("min"))
                .or_else(|| after_h.strip_suffix('m'))?;
            if m_part.is_empty() || !m_part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            m_part.parse().ok()?
        };

        let total = hours.checked_mul(60)?.checked_add(mins)?;
        if total == 0 {
            return None;
        }
        return u16::try_from(total).ok();
    }

    let mins_str = lower
        .strip_suffix("mins")
        .or_else(|| lower.strip_suffix("min"))
        .or_else(|| lower.strip_suffix('m'))?;
    if mins_str.is_empty() || !mins_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: u16 = mins_str.parse().ok()?;
    if mins == 0 { None } else { Some(mins) }
}

fn is_url_like(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("ftps://")
        || lower.starts_with("file://")
        || lower.starts_with("mailto:")
        || lower.starts_with("www.")
    {
        return true;
    }
    if let Some((scheme, rest)) = lower.split_once("://") {
        return !scheme.is_empty()
            && !rest.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    }
    false
}

fn scan_segments(input: &str) -> Vec<RawSegment<'_>> {
    let mut segments = Vec::new();
    let mut chars = input.char_indices().peekable();
    let mut char_pos: usize = 0;

    while let Some(&(byte_idx, ch)) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            char_pos += 1;
            continue;
        }

        let byte_start = byte_idx;
        let char_start = char_pos;

        // Double-quoted literal: `"..."` (plus any immediately attached non-whitespace punctuation).
        if ch == '"' {
            chars.next();
            char_pos += 1;
            let mut closed = false;
            while let Some(&(_, c)) = chars.peek() {
                chars.next();
                char_pos += 1;
                if c == '"' {
                    closed = true;
                    break;
                }
            }
            if closed {
                while let Some(&(_, c)) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    chars.next();
                    char_pos += 1;
                }
            }
            let byte_end = chars.peek().map_or(input.len(), |&(b, _)| b);
            let terminated = chars.peek().is_some_and(|&(_, c)| c.is_whitespace());
            segments.push(RawSegment {
                text: &input[byte_start..byte_end],
                span: TokenSpan {
                    byte_start,
                    byte_end,
                    char_start,
                    char_end: char_pos,
                },
                quoted: true,
                terminated_by_whitespace: terminated,
            });
            continue;
        }

        // Quoted project form: `@"Project Name"`
        if ch == '@' {
            let after_at = byte_idx + ch.len_utf8();
            if input[after_at..].starts_with('"') {
                // Consume `@` and opening `"`
                chars.next();
                char_pos += 1;
                chars.next();
                char_pos += 1;
                while let Some(&(_, c)) = chars.peek() {
                    chars.next();
                    char_pos += 1;
                    if c == '"' {
                        break;
                    }
                }
                while let Some(&(_, c)) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    chars.next();
                    char_pos += 1;
                }
                let byte_end = chars.peek().map_or(input.len(), |&(b, _)| b);
                let terminated = chars.peek().is_some_and(|&(_, c)| c.is_whitespace());
                segments.push(RawSegment {
                    text: &input[byte_start..byte_end],
                    span: TokenSpan {
                        byte_start,
                        byte_end,
                        char_start,
                        char_end: char_pos,
                    },
                    quoted: false,
                    terminated_by_whitespace: terminated,
                });
                continue;
            }
        }

        // Standard non-whitespace segment.
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            chars.next();
            char_pos += 1;
        }
        let byte_end = chars.peek().map_or(input.len(), |&(b, _)| b);
        let terminated = chars.peek().is_some_and(|&(_, c)| c.is_whitespace());
        segments.push(RawSegment {
            text: &input[byte_start..byte_end],
            span: TokenSpan {
                byte_start,
                byte_end,
                char_start,
                char_end: char_pos,
            },
            quoted: false,
            terminated_by_whitespace: terminated,
        });
    }

    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::LocalWallTime;
    use crate::model::PlanningBucket;
    use crate::parser::date::parse_natural_date;
    use crate::parser::paste::split_paste_lines;

    fn d(y: i32, m: u8, day: u8) -> CalendarDate {
        CalendarDate::new(y, m, day).unwrap()
    }

    fn t(h: u8, m: u8) -> LocalWallTime {
        LocalWallTime::new(h, m).unwrap()
    }

    fn sample_projects() -> Vec<ProjectRef> {
        vec![
            ProjectRef {
                id: ProjectId::new(),
                title: "OpenDing Core".to_string(),
            },
            ProjectRef {
                id: ProjectId::new(),
                title: "Backend".to_string(),
            },
        ]
    }

    fn assert_spans_consistent(input: &str, result: &CaptureParseResult) {
        let chars: Vec<char> = input.chars().collect();
        for tok in &result.extracted_tokens {
            assert!(input.is_char_boundary(tok.span.byte_start));
            assert!(input.is_char_boundary(tok.span.byte_end));
            assert!(tok.span.byte_start <= tok.span.byte_end);
            assert!(tok.span.char_start <= tok.span.char_end);
            assert_eq!(&input[tok.span.byte_start..tok.span.byte_end], tok.raw);
            let by_chars: String = chars[tok.span.char_start..tok.span.char_end]
                .iter()
                .collect();
            assert_eq!(by_chars, tok.raw);
        }
    }

    #[test]
    fn absorbs_all_token_kinds_with_exact_spans() {
        let today = d(2026, 11, 27); // Friday
        let projects = sample_projects();
        let input = "Ship parser #core #deep-work ~1h30m @backend !dec 2 next fri 14:30 ";

        let res = absorb_capture_tokens(input, today, &projects);
        assert_spans_consistent(input, &res);

        assert_eq!(res.clean_title, "Ship parser");
        assert_eq!(res.tags, vec!["core", "deep-work"]);
        assert_eq!(res.effort_minutes, Some(90));
        assert_eq!(res.project_id, Some(projects[1].id));
        assert_eq!(res.deadline, Some(d(2026, 12, 2)));
        assert_eq!(
            res.when,
            Some(ParsedWhen {
                planning: PlanningBucket::Scheduled(d(2026, 12, 4)),
                evening_intent: false,
                reminder_time: Some(t(14, 30)),
            })
        );
        assert_eq!(res.extracted_tokens.len(), 6);
    }

    #[test]
    fn boundary_safety_never_eats_half_typed_trailing_tokens() {
        let today = d(2026, 11, 27);
        let projects = sample_projects();

        for input in [
            "Buy milk #gro",
            "Write tests ~15m",
            "Write tests ~1h",
            "Fix bug @backend",
            "Fix bug @OpenDing Core",
            "Ship !fri",
            "Ship !dec 2",
            "Ship !tomorrow",
            "Ship !2026-12-02",
            "Ship tonight",
            "Ship tomorrow",
            "Ship next fri",
            "Ship +3d",
        ] {
            let res = absorb_capture_tokens(input, today, &projects);
            assert!(
                res.extracted_tokens.is_empty(),
                "must not absorb unterminated trailing token in: {input:?}"
            );
            assert_eq!(res.clean_title, input);
        }

        // Once whitespace-terminated, tokens absorb cleanly.
        let terminated = absorb_capture_tokens("Ship !dec 2 next fri ", today, &projects);
        assert_eq!(terminated.clean_title, "Ship");
        assert_eq!(terminated.deadline, Some(d(2026, 12, 2)));
        assert_eq!(
            terminated.when.as_ref().and_then(ParsedWhen::date),
            Some(d(2026, 12, 4))
        );

        // Finalize mode absorbs end-of-input tokens on submit.
        let finalized = finalize_capture_tokens("Ship !dec 2 #core ~15m +3d", today, &projects);
        assert_eq!(finalized.clean_title, "Ship");
        assert_eq!(finalized.deadline, Some(d(2026, 12, 2)));
        assert_eq!(finalized.tags, vec!["core"]);
        assert_eq!(finalized.effort_minutes, Some(15));
        assert_eq!(
            finalized.when.as_ref().and_then(ParsedWhen::date),
            Some(d(2026, 11, 30))
        );
    }

    #[test]
    fn matches_multi_word_and_quoted_projects_case_insensitively() {
        let today = d(2026, 11, 27);
        let projects = sample_projects();

        let res1 = absorb_capture_tokens("Audit @opending core #rust ", today, &projects);
        assert_spans_consistent("Audit @opending core #rust ", &res1);
        assert_eq!(res1.clean_title, "Audit");
        assert_eq!(res1.project_id, Some(projects[0].id));
        assert_eq!(res1.tags, vec!["rust"]);

        let res2 = absorb_capture_tokens("Audit @\"OpenDing Core\" ", today, &projects);
        assert_spans_consistent("Audit @\"OpenDing Core\" ", &res2);
        assert_eq!(res2.clean_title, "Audit");
        assert_eq!(res2.project_id, Some(projects[0].id));

        // Unknown @project is NOT absorbed.
        let res3 = absorb_capture_tokens("Ping @unknown_project ", today, &projects);
        assert_eq!(res3.clean_title, "Ping @unknown_project");
        assert_eq!(res3.project_id, None);
        assert!(res3.extracted_tokens.is_empty());
    }

    #[test]
    fn preserves_urls_and_quoted_literals_verbatim() {
        let today = d(2026, 11, 27);
        let projects = sample_projects();

        let url_input =
            "Check https://example.com#anchor and http://docs.rs/foo?x=1#section #docs ";
        let res_url = absorb_capture_tokens(url_input, today, &projects);
        assert_spans_consistent(url_input, &res_url);
        assert_eq!(
            res_url.clean_title,
            "Check https://example.com#anchor and http://docs.rs/foo?x=1#section"
        );
        assert_eq!(res_url.tags, vec!["docs"]);

        let quoted_input = "Review \"tomorrow #fake @backend !fri ~15m\" notes #real ";
        let res_quoted = absorb_capture_tokens(quoted_input, today, &projects);
        assert_spans_consistent(quoted_input, &res_quoted);
        assert_eq!(
            res_quoted.clean_title,
            "Review \"tomorrow #fake @backend !fri ~15m\" notes"
        );
        assert_eq!(res_quoted.tags, vec!["real"]);
        assert_eq!(res_quoted.project_id, None);
        assert_eq!(res_quoted.deadline, None);
        assert_eq!(res_quoted.effort_minutes, None);
        assert_eq!(res_quoted.when, None);

        // Email address with interior `@` is preserved.
        let email_input = "Email alice@backend.dev #comms ";
        let res_email = absorb_capture_tokens(email_input, today, &projects);
        assert_eq!(res_email.clean_title, "Email alice@backend.dev");
        assert_eq!(res_email.project_id, None);
        assert_eq!(res_email.tags, vec!["comms"]);
    }

    #[test]
    fn computes_exact_byte_and_char_spans_with_multibyte_utf8() {
        let today = d(2026, 11, 27);
        let input = "🎉 Café #日本語 ~45m tonight ";
        let res = absorb_capture_tokens(input, today, &[]);
        assert_spans_consistent(input, &res);

        assert_eq!(res.clean_title, "🎉 Café");
        assert_eq!(res.tags, vec!["日本語"]);
        assert_eq!(res.effort_minutes, Some(45));
        assert!(res.when.as_ref().is_some_and(|w| w.evening_intent));

        // Verify exact byte vs char offset divergence after `🎉` (4 bytes, 1 char) and `é` (2 bytes, 1 char).
        let tag_tok = &res.extracted_tokens[0];
        assert_eq!(tag_tok.raw, "#日本語");
        assert_eq!(tag_tok.span.byte_start, "🎉 Café ".len());
        assert_eq!(tag_tok.span.char_start, "🎉 Café ".chars().count());

        // Multibyte UTF-8 immediately before and after `#tag`, including ideographic whitespace
        // terminator (`\u{3000}`) and non-whitespace adjacency checks.
        let surrounded = "日本語 #タグ\u{3000}完了 🚀 #core/rust 🎉 ";
        let res_surrounded = absorb_capture_tokens(surrounded, today, &[]);
        assert_spans_consistent(surrounded, &res_surrounded);
        assert_eq!(res_surrounded.clean_title, "日本語 完了 🚀 🎉");
        assert_eq!(res_surrounded.tags, vec!["タグ", "core/rust"]);

        let attached = "🎉#notatag #tag🎉 #rust日本語 ";
        let res_attached = absorb_capture_tokens(attached, today, &[]);
        assert_spans_consistent(attached, &res_attached);
        assert_eq!(res_attached.clean_title, "🎉#notatag #tag🎉");
        assert_eq!(res_attached.tags, vec!["rust日本語"]);
    }

    #[test]
    fn preserves_complex_urls_with_query_hash_and_absorbs_leap_deadlines_and_efforts() {
        let today = d(2024, 2, 29);
        let projects = sample_projects();

        // URLs with credentials, query strings, anchors, and capture-like substrings stay verbatim.
        let complex_url_input = "Inspect https://user@backend.dev/v1/search?when=tomorrow&eff=~15m#anchor-1 \
            www.example.com/docs?a=1&b=2#sec \
            obsidian://open?vault=notes&file=today#heading \
            !feb 29 #Rust #rust ~1h ";
        let res = absorb_capture_tokens(complex_url_input, today, &projects);
        assert_spans_consistent(complex_url_input, &res);
        assert_eq!(
            res.clean_title,
            "Inspect https://user@backend.dev/v1/search?when=tomorrow&eff=~15m#anchor-1 \
            www.example.com/docs?a=1&b=2#sec \
            obsidian://open?vault=notes&file=today#heading"
        );
        assert_eq!(res.deadline, Some(d(2024, 2, 29)));
        assert_eq!(res.tags, vec!["Rust"]);
        assert_eq!(res.effort_minutes, Some(60));
        assert_eq!(res.project_id, None);
        assert_eq!(res.when, None);

        // Finalize mode rejects invalid non-leap Feb 29 deadline and handles effort boundaries.
        let fin_invalid = finalize_capture_tokens("Check !2025-02-29 ~0m ~1092h16m", today, &[]);
        assert_spans_consistent("Check !2025-02-29 ~0m ~1092h16m", &fin_invalid);
        assert_eq!(fin_invalid.clean_title, "Check !2025-02-29 ~0m ~1092h16m");
        assert_eq!(fin_invalid.deadline, None);
        assert_eq!(fin_invalid.effort_minutes, None);

        let fin_max = finalize_capture_tokens("Big task ~1092h15m !2024-02-29", today, &[]);
        assert_spans_consistent("Big task ~1092h15m !2024-02-29", &fin_max);
        assert_eq!(fin_max.clean_title, "Big task");
        assert_eq!(fin_max.effort_minutes, Some(u16::MAX));
        assert_eq!(fin_max.deadline, Some(d(2024, 2, 29)));
    }

    #[test]
    fn fuzz_style_arbitrary_utf8_zero_panics() {
        let today = d(2026, 11, 27);
        let projects = sample_projects();

        let pathological_inputs = [
            "",
            " ",
            "\t\r\n\u{00A0}\u{2003}",
            "#",
            "##",
            "~",
            "~0m",
            "~99999999999999999999999999h",
            "!",
            "!!",
            "!99999999-99-99",
            "@",
            "@\"",
            "@\"unclosed",
            "\"",
            "\"unclosed #tag tomorrow ",
            "\"\"",
            "\"\" ",
            "https://example.com#🔥/path?a=1&b=2#frag ",
            "ftp://user@host/path#anchor ",
            "custom+scheme://foo#bar ",
            "🔥🎉🚀 #🚀 !2026-02-29 ~1h999999m +99999999999d ",
            "日本語 한국어 العربية #タグ/サブ ~1h30m !dec 2 ",
            "a\0b\u{FEFF}c\u{200D}d #tag ",
            "--- *** +++ ••• [ ] [x] 1. 2) 999999999999999999999. ",
            "tomorrow at at at 99:99pm ",
            "in 9999999999999999999999999999999 days ",
            "+🎉 ",
            "+3🎉 ",
            "in 🎉 ",
            "~1h🎉 ",
            "!+🎉 ",
        ];

        for s in pathological_inputs {
            let live = absorb_capture_tokens(s, today, &projects);
            assert_spans_consistent(s, &live);
            let fin = finalize_capture_tokens(s, today, &projects);
            assert_spans_consistent(s, &fin);
            let _ = parse_natural_date(s, today);
            let _ = split_paste_lines(s);
        }

        // Deterministic pseudo-random UTF-8 corpus (1,000 generated strings across ASCII,
        // punctuation, shorthands, and multibyte Unicode scalars).
        let alphabet: &[char] = &[
            ' ', '\t', '\n', '\r', '#', '~', '@', '!', '"', '\'', ':', '/', '-', '+', '.', ')',
            '[', ']', '0', '1', '2', '9', 'a', 'd', 'e', 'f', 'h', 'i', 'm', 'n', 'o', 'p', 'r',
            't', 'w', 'x', 'é', '•', '☐', '日', '本', '語', '🎉', '🔥', '\u{200D}',
        ];
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        for case_idx in 0..1_000usize {
            let len = (case_idx * 7) % 64;
            let mut s = String::with_capacity(len * 2);
            for _ in 0..len {
                // SplitMix64 step
                seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = seed;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^= z >> 31;
                let ch = alphabet[(z as usize) % alphabet.len()];
                s.push(ch);
            }
            let live = absorb_capture_tokens(&s, today, &projects);
            assert_spans_consistent(&s, &live);
            let fin = finalize_capture_tokens(&s, today, &projects);
            assert_spans_consistent(&s, &fin);
            let _ = parse_natural_date(&s, today);
            let _ = split_paste_lines(&s);
        }
    }
}
