//! RFC 822 / `.eml`, structured JSON webhook (Cloudflare Email Workers, Postmark, generic),
//! and `multipart/form-data` (Mailgun, Postal) email parser with strict HTML-to-Markdown
//! XSS sanitization, quoted-reply & signature stripping, and size guards.

use std::collections::HashMap;

use mail_parser::{AddressList, MessageParser};
use opending_core::CalendarDate;
use opending_core::parser::{ParsedWhen, ProjectRef, finalize_capture_tokens};
use serde::Deserialize;

use crate::auth::crypto::sha256_hex;
use crate::email_ingest::error::EmailIngestError;

/// Maximum raw inbound payload size accepted (1 MiB).
pub const MAX_RAW_PAYLOAD_BYTES: usize = 1024 * 1024;

/// Maximum email body size accepted (64 KiB).
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Maximum character length for a generated task title.
const MAX_TITLE_CHARS: usize = 500;

/// Normalized inbound email extracted from RFC 822, JSON, or multipart payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundEmail {
    /// Normalized sender email address (lowercase, e.g. `alice@example.com`).
    pub from: String,
    /// Optional human display header (e.g. `Alice <alice@example.com>`).
    pub from_display: Option<String>,
    /// Normalized recipient email addresses (lowercase).
    pub to: Vec<String>,
    /// Decoded email subject line (UTF-8).
    pub subject: String,
    /// Plaintext body if provided.
    pub text_body: Option<String>,
    /// HTML body if provided.
    pub html_body: Option<String>,
    /// RFC 5322 `Message-ID` header value, if present.
    pub message_id: Option<String>,
}

/// Parsing & capture options applied when turning an [`InboundEmail`] into a task.
#[derive(Debug, Clone)]
pub struct ParseOptions {
    /// Strip leading `Re:` / `Fwd:` / `Fw:` prefixes from the email subject.
    pub strip_reply_forward_prefixes: bool,
    /// Run `opending_core::parser::finalize_capture_tokens` on the cleaned subject.
    pub parse_capture_tokens: bool,
    /// Local calendar date used to resolve relative date tokens (`tomorrow`, `next fri`, etc.).
    pub local_today: CalendarDate,
    /// Known projects for `@project` token matching.
    pub known_projects: Vec<ProjectRef>,
}

impl ParseOptions {
    /// Default parsing options for a given `local_today`.
    #[must_use]
    pub fn new(local_today: CalendarDate) -> Self {
        Self {
            strip_reply_forward_prefixes: true,
            parse_capture_tokens: true,
            local_today,
            known_projects: Vec::new(),
        }
    }
}

/// Sanitized task payload ready for `DomainAction::CreateTask`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmailTask {
    /// Final task title.
    pub title: String,
    /// Sanitized task notes prefixed with `From: <sender>`.
    pub notes: String,
    /// Normalized sender email address.
    pub from_email: String,
    /// Normalized `Message-ID` (or deterministic synthetic ID when header is absent).
    pub message_id: String,
    /// Deduplicated tag names extracted from the subject via capture token parsing.
    pub tags: Vec<String>,
    /// Effort estimate in minutes extracted from the subject, if any.
    pub effort_minutes: Option<u16>,
    /// Hard deadline extracted from the subject, if any.
    pub deadline: Option<CalendarDate>,
    /// Natural-language schedule extracted from the subject, if any.
    pub when: Option<ParsedWhen>,
}

/// Key-value fields collected from a `multipart/form-data` inbound webhook (Mailgun / Postal).
#[derive(Debug, Clone, Default)]
pub struct MultipartEmailFields {
    /// Case-folded field map (keys stored in lowercase).
    pub fields: HashMap<String, String>,
    /// Optional raw RFC 822 MIME payload field (`body-mime`, `raw_message`, `raw`, `email`).
    pub raw_mime: Option<Vec<u8>>,
}

impl MultipartEmailFields {
    /// Inserts a text field normalizing its key to ASCII lowercase.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.fields
            .insert(key.into().to_ascii_lowercase(), value.into());
    }

    fn get_any(&self, keys: &[&str]) -> Option<String> {
        for key in keys {
            if let Some(val) = self.fields.get(*key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }
}

/// Enforces the raw 1 MiB payload guard.
pub fn check_raw_payload_size(len: usize) -> Result<(), EmailIngestError> {
    if len > MAX_RAW_PAYLOAD_BYTES {
        return Err(EmailIngestError::payload_too_large(
            "payload_too_large",
            format!("inbound email payload exceeds maximum {MAX_RAW_PAYLOAD_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// Enforces the 64 KiB body guard.
pub fn check_body_size(body: &str) -> Result<(), EmailIngestError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(EmailIngestError::payload_too_large(
            "body_too_large",
            format!("email body exceeds maximum {MAX_BODY_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// Parses a raw RFC 5322 / RFC 822 `.eml` byte stream into an [`InboundEmail`].
pub fn parse_rfc822(raw: &[u8]) -> Result<InboundEmail, EmailIngestError> {
    check_raw_payload_size(raw.len())?;

    if raw.is_empty() {
        return Err(EmailIngestError::bad_request(
            "empty_email",
            "raw RFC 822 email payload is empty",
        ));
    }

    let message = MessageParser::new().parse(raw).ok_or_else(|| {
        EmailIngestError::bad_request("invalid_rfc822", "failed to parse RFC 822 email message")
    })?;

    let (from_email, from_display) = extract_first_address(message.from());
    let to = extract_all_addresses(message.to());
    let subject = message.subject().unwrap_or_default().trim().to_string();
    let message_id = message
        .message_id()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let text_body = join_text_bodies(&message);
    let html_body = join_html_bodies(&message);

    if let Some(ref text) = text_body {
        check_body_size(text)?;
    }
    if let Some(ref html) = html_body {
        check_body_size(html)?;
    }

    Ok(InboundEmail {
        from: from_email,
        from_display,
        to,
        subject,
        text_body,
        html_body,
        message_id,
    })
}

fn join_text_bodies(message: &mail_parser::Message<'_>) -> Option<String> {
    let mut parts = Vec::new();
    for i in 0..message.text_body().len() {
        if let Some(part) = message.body_text(i) {
            let s = part.as_ref();
            if !s.trim().is_empty() {
                parts.push(s.to_string());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn join_html_bodies(message: &mail_parser::Message<'_>) -> Option<String> {
    let mut parts = Vec::new();
    for i in 0..message.html_body().len() {
        if let Some(part) = message.body_html(i) {
            let s = part.as_ref();
            if !s.trim().is_empty() {
                parts.push(s.to_string());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn extract_first_address(addr: Option<AddressList<'_>>) -> (String, Option<String>) {
    let Some(addr) = addr else {
        return (String::new(), None);
    };
    if let Some(first) = addr.first() {
        let email = first
            .address()
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let display = match first.name().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) if !email.is_empty() => Some(format!("{name} <{email}>")),
            _ if !email.is_empty() => Some(email.clone()),
            _ => None,
        };
        (email, display)
    } else {
        (String::new(), None)
    }
}

fn extract_all_addresses(addr: Option<AddressList<'_>>) -> Vec<String> {
    let Some(addr) = addr else {
        return Vec::new();
    };
    addr.mailboxes()
        .filter_map(|item| item.address())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Debug, Deserialize)]
struct PostmarkAddress {
    #[serde(alias = "Email", alias = "email", default)]
    email: String,
    #[serde(alias = "Name", alias = "name", default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct PostmarkHeader {
    #[serde(alias = "Name", alias = "name", default)]
    name: String,
    #[serde(alias = "Value", alias = "value", default)]
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StringOrVec {
    One(String),
    Many(Vec<String>),
}

impl StringOrVec {
    fn into_addresses(self) -> Vec<String> {
        match self {
            Self::One(s) => s
                .split(',')
                .map(extract_email_address)
                .filter(|a| !a.is_empty())
                .collect(),
            Self::Many(list) => list
                .into_iter()
                .flat_map(|s| {
                    s.split(',')
                        .map(extract_email_address)
                        .filter(|a| !a.is_empty())
                        .collect::<Vec<_>>()
                })
                .collect(),
        }
    }
}

/// Flexible JSON webhook schema accepting Cloudflare Email Workers, Postmark, and generic payloads.
#[derive(Debug, Deserialize)]
struct JsonEmailPayload {
    #[serde(alias = "From", alias = "sender", alias = "mail_from", default)]
    from: Option<String>,
    #[serde(alias = "FromFull", alias = "from_full", default)]
    from_full: Option<PostmarkAddress>,
    #[serde(alias = "To", alias = "recipient", alias = "rcpt_to", default)]
    to: Option<StringOrVec>,
    #[serde(alias = "Subject", default)]
    subject: Option<String>,
    #[serde(
        alias = "TextBody",
        alias = "text_body",
        alias = "plain",
        alias = "plain_body",
        alias = "body_plain",
        alias = "body_text",
        default
    )]
    text: Option<String>,
    #[serde(alias = "HtmlBody", alias = "html_body", alias = "body_html", default)]
    html: Option<String>,
    #[serde(
        alias = "MessageID",
        alias = "messageId",
        alias = "Message-Id",
        alias = "message-id",
        default
    )]
    message_id: Option<String>,
    #[serde(alias = "Headers", default)]
    headers: Vec<PostmarkHeader>,
    /// Raw RFC 822 string forwarded by Cloudflare Email Workers (`{ raw, from, to }`).
    #[serde(alias = "raw_message", alias = "rawEmail", default)]
    raw: Option<String>,
}

/// Parses a structured JSON webhook payload (Cloudflare Email Workers, Postmark, or generic).
pub fn parse_json_webhook(raw: &[u8]) -> Result<InboundEmail, EmailIngestError> {
    check_raw_payload_size(raw.len())?;

    let payload: JsonEmailPayload = serde_json::from_slice(raw).map_err(|err| {
        EmailIngestError::bad_request(
            "invalid_json_email",
            format!("invalid JSON email payload: {err}"),
        )
    })?;

    if let Some(raw_rfc822) = payload.raw.as_deref().filter(|s| !s.trim().is_empty()) {
        let mut parsed = parse_rfc822(raw_rfc822.as_bytes())?;
        if parsed.from.is_empty()
            && let Some(ref envelope_from) = payload.from
        {
            parsed.from = extract_email_address(envelope_from);
            parsed.from_display = Some(envelope_from.trim().to_string());
        }
        if parsed.to.is_empty()
            && let Some(to) = payload.to
        {
            parsed.to = to.into_addresses();
        }
        if parsed.message_id.is_none() {
            parsed.message_id = payload
                .message_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        return Ok(parsed);
    }

    let (from_email, from_display) = if let Some(full) = payload.from_full
        && !full.email.trim().is_empty()
    {
        let email = extract_email_address(&full.email);
        let display = if !full.name.trim().is_empty() {
            Some(format!("{} <{email}>", full.name.trim()))
        } else {
            Some(email.clone())
        };
        (email, display)
    } else if let Some(raw_from) = payload.from {
        let trimmed = raw_from.trim().to_string();
        let email = extract_email_address(&trimmed);
        let display = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        (email, display)
    } else {
        (String::new(), None)
    };

    let to = payload
        .to
        .map(StringOrVec::into_addresses)
        .unwrap_or_default();

    let header_message_id = payload
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("message-id"))
        .map(|h| h.value.trim().to_string())
        .filter(|s| !s.is_empty());

    let message_id = payload
        .message_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(header_message_id);

    let text_body = payload.text.filter(|s| !s.trim().is_empty());
    let html_body = payload.html.filter(|s| !s.trim().is_empty());

    if let Some(ref text) = text_body {
        check_body_size(text)?;
    }
    if let Some(ref html) = html_body {
        check_body_size(html)?;
    }

    Ok(InboundEmail {
        from: from_email,
        from_display,
        to,
        subject: payload.subject.unwrap_or_default().trim().to_string(),
        text_body,
        html_body,
        message_id,
    })
}

/// Parses Mailgun / Postal `multipart/form-data` fields into an [`InboundEmail`].
pub fn parse_multipart_fields(
    fields: MultipartEmailFields,
) -> Result<InboundEmail, EmailIngestError> {
    if let Some(raw_mime) = fields.raw_mime.as_deref().filter(|b| !b.is_empty()) {
        let mut parsed = parse_rfc822(raw_mime)?;
        if parsed.from.is_empty()
            && let Some(sender) = fields.get_any(&["from", "sender", "mail_from"])
        {
            parsed.from = extract_email_address(&sender);
            parsed.from_display = Some(sender);
        }
        return Ok(parsed);
    }

    let raw_from = fields
        .get_any(&["from", "sender", "mail_from"])
        .unwrap_or_default();
    let from = extract_email_address(&raw_from);
    let from_display = if raw_from.is_empty() {
        None
    } else {
        Some(raw_from)
    };

    let to = fields
        .get_any(&["to", "recipient", "rcpt_to"])
        .map(|raw| {
            raw.split(',')
                .map(extract_email_address)
                .filter(|a| !a.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let subject = fields.get_any(&["subject"]).unwrap_or_default();
    let text_body = fields.get_any(&["stripped-text", "body-plain", "plain_body", "text"]);
    let html_body = fields.get_any(&["stripped-html", "body-html", "html_body", "html"]);
    let message_id = fields.get_any(&["message-id", "message_id", "messageid"]);

    if let Some(ref text) = text_body {
        check_body_size(text)?;
    }
    if let Some(ref html) = html_body {
        check_body_size(html)?;
    }

    Ok(InboundEmail {
        from,
        from_display,
        to,
        subject,
        text_body,
        html_body,
        message_id,
    })
}

/// Converts a normalized [`InboundEmail`] into a sanitized [`ParsedEmailTask`].
pub fn email_to_task(
    email: &InboundEmail,
    opts: &ParseOptions,
) -> Result<ParsedEmailTask, EmailIngestError> {
    // 1. Validate raw body sizes before sanitization.
    if let Some(ref text) = email.text_body {
        check_body_size(text)?;
    }
    if let Some(ref html) = email.html_body {
        check_body_size(html)?;
    }

    // 2. Clean subject and optionally run capture token parsing.
    let raw_subject = email.subject.trim();
    let cleaned_subject = if opts.strip_reply_forward_prefixes {
        strip_subject_prefixes(raw_subject)
    } else {
        raw_subject.to_string()
    };

    let mut title = if cleaned_subject.is_empty() {
        "(No subject)".to_string()
    } else {
        cleaned_subject.clone()
    };
    let mut tags = Vec::new();
    let mut effort_minutes = None;
    let mut deadline = None;
    let mut when = None;

    if opts.parse_capture_tokens && !cleaned_subject.is_empty() {
        let parsed =
            finalize_capture_tokens(&cleaned_subject, opts.local_today, &opts.known_projects);
        if !parsed.clean_title.trim().is_empty() {
            title = parsed.clean_title.trim().to_string();
        }
        tags = parsed.tags;
        effort_minutes = parsed.effort_minutes;
        deadline = parsed.deadline;
        when = parsed.when;
    }

    if title.chars().count() > MAX_TITLE_CHARS {
        title = title.chars().take(MAX_TITLE_CHARS).collect();
    }

    // 3. Extract body: prefer plaintext; fall back to HTML -> clean Markdown sanitizer.
    let raw_body = match (&email.text_body, &email.html_body) {
        (Some(text), _) if !text.trim().is_empty() => strip_quotes_and_signature(text),
        (_, Some(html)) if !html.trim().is_empty() => {
            let md = html_to_clean_markdown(html);
            strip_quotes_and_signature(&md)
        }
        _ => String::new(),
    };

    check_body_size(&raw_body)?;

    // 4. Build notes prefixed with `From: <sender>` context.
    let sender_label = email
        .from_display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!email.from.is_empty()).then_some(email.from.as_str()))
        .unwrap_or("unknown");

    let notes = if raw_body.is_empty() {
        format!("From: {sender_label}")
    } else {
        format!("From: {sender_label}\n\n{raw_body}")
    };

    if notes.len() > MAX_BODY_BYTES + 512 {
        return Err(EmailIngestError::payload_too_large(
            "body_too_large",
            format!("formatted task notes exceed maximum {MAX_BODY_BYTES} bytes"),
        ));
    }

    // 5. Canonical Message-ID (or deterministic synthetic fallback for headerless payloads).
    let message_id = email
        .message_id
        .as_deref()
        .map(normalize_message_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let synthetic_input = format!(
                "synthetic:{}\0{}\0{}",
                email.from,
                email.subject,
                raw_body.chars().take(256).collect::<String>()
            );
            format!("synthetic-{}", sha256_hex(synthetic_input.as_bytes()))
        });

    Ok(ParsedEmailTask {
        title,
        notes,
        from_email: email.from.clone(),
        message_id,
        tags,
        effort_minutes,
        deadline,
        when,
    })
}

/// Normalizes an RFC 5322 `Message-ID` by trimming whitespace and surrounding `<...>` brackets.
#[must_use]
pub fn normalize_message_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed);
    stripped.trim().to_ascii_lowercase()
}

/// Strips repeated leading `Re:`, `Fwd:`, `Fw:`, `Aw:` prefixes from an email subject.
#[must_use]
pub fn strip_subject_prefixes(subject: &str) -> String {
    let mut current = subject.trim();
    loop {
        let lower = current.to_ascii_lowercase();
        let next =
            if lower.starts_with("re:") || lower.starts_with("fw:") || lower.starts_with("aw:") {
                Some(&current[3..])
            } else if lower.starts_with("fwd:") {
                Some(&current[4..])
            } else {
                None
            };
        match next {
            Some(rest) => current = rest.trim_start(),
            None => break,
        }
    }
    current.trim().to_string()
}

/// Extracts and normalizes the lowercase email address from `"Display <user@domain.com>"` or `"user@domain.com"`.
#[must_use]
pub fn extract_email_address(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.rfind('<')
        && let Some(end_rel) = trimmed[start + 1..].find('>')
    {
        return trimmed[start + 1..start + 1 + end_rel]
            .trim()
            .to_ascii_lowercase();
    }
    trimmed.trim_matches('"').trim().to_ascii_lowercase()
}

/// Checks whether `sender_email` is permitted by `allowlist`.
///
/// An empty allowlist allows all senders. Entries may be exact email addresses
/// (`alice@example.com`) or domain rules (`@example.com` or `example.com`), matched case-insensitively.
#[must_use]
pub fn matches_sender_allowlist(sender_email: &str, allowlist: &[String]) -> bool {
    if allowlist.is_empty() {
        return true;
    }
    let sender = extract_email_address(sender_email);
    if sender.is_empty() {
        return false;
    }
    let sender_domain = sender.rsplit_once('@').map(|(_, d)| d).unwrap_or("");

    for entry in allowlist {
        let rule = entry.trim().to_ascii_lowercase();
        if rule.is_empty() {
            continue;
        }
        if let Some(domain) = rule.strip_prefix('@') {
            if !domain.is_empty() && sender_domain == domain {
                return true;
            }
        } else if rule.contains('@') {
            if sender == rule {
                return true;
            }
        } else if !sender_domain.is_empty() && sender_domain == rule {
            return true;
        }
    }
    false
}

/// Checks whether any recipient in `recipients` matches an optional IMAP plus-address filter.
///
/// Supports either a full address (`alice+opending@example.com`) or a plus-tag suffix (`+opending`).
#[must_use]
pub fn matches_plus_address(recipients: &[String], filter: &str) -> bool {
    let needle = filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    for rcpt in recipients {
        let addr = extract_email_address(rcpt);
        if needle.contains('@') {
            if addr == needle {
                return true;
            }
        } else if let Some((local, _)) = addr.split_once('@') {
            let tag = if needle.starts_with('+') {
                needle.as_str()
            } else {
                // Allow bare tag name like "opending" to match "+opending".
                if local.ends_with(&format!("+{needle}")) {
                    return true;
                }
                continue;
            };
            if local.ends_with(tag) {
                return true;
            }
        }
    }
    false
}

/// Strips quoted email reply blocks and `-- ` / Outlook signatures cleanly.
#[must_use]
pub fn strip_quotes_and_signature(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Standard RFC 3676 signature delimiter (`-- ` or standalone `--`).
        if line == "-- " || line == "--" || trimmed == "--" {
            break;
        }

        // Outlook / Exchange original message separator.
        if trimmed.eq_ignore_ascii_case("-----original message-----")
            || trimmed.starts_with("-----Original Message-----")
            || (trimmed.len() >= 16 && trimmed.chars().all(|c| c == '_'))
        {
            break;
        }

        // "On <date>, <sender> wrote:" reply header (single-line or wrapped across 2 lines).
        if is_reply_attribution_header(&lines, i) {
            break;
        }

        // Drop quoted lines (`> ...`).
        if trimmed.starts_with('>') {
            // If everything remaining is blank or quoted, stop here.
            if lines[i..]
                .iter()
                .all(|l| l.trim().is_empty() || l.trim().starts_with('>'))
            {
                break;
            }
            i += 1;
            continue;
        }

        kept.push(line.trim_end());
        i += 1;
    }

    collapse_blank_lines(&kept.join("\n"))
}

fn is_reply_attribution_header(lines: &[&str], idx: usize) -> bool {
    let line = lines[idx].trim();
    if !line.starts_with("On ") && !line.starts_with("on ") {
        return false;
    }
    if line.ends_with("wrote:") {
        return true;
    }
    // Check 2-line wrapped "On ..., ...\n<name> wrote:" header.
    if idx + 1 < lines.len() && lines[idx + 1].trim().ends_with("wrote:") {
        return true;
    }
    false
}

/// Converts untrusted HTML email content into clean, XSS-free Markdown.
///
/// - Completely drops `<script>`, `<style>`, `<noscript>`, `<iframe>`, `<object>`,
///   `<embed>`, `<svg>`, `<math>`, `<template>`, and `<head>` blocks (including inner contents).
/// - Strips all HTML tags and event handlers (`onerror`, `onload`, `onclick`, etc.).
/// - Allows `<a href="...">` links ONLY for `http://`, `https://`, and `mailto:` URLs after
///   entity decoding (strictly blocking `javascript:`, `vbscript:`, `data:`, etc.).
#[must_use]
pub fn html_to_clean_markdown(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(html.len().min(MAX_BODY_BYTES));
    let mut i = 0;

    // Stack for skipped dangerous containers like <script>...</script>.
    let mut skip_tag: Option<String> = None;
    // Active sanitized link href while inside <a href="...">...</a>.
    let mut active_link_href: Option<String> = None;
    let mut active_link_text = String::new();
    let mut in_pre = false;

    while i < len {
        if bytes[i] == b'<' {
            // HTML comment <!-- ... -->
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i += 4 + end + 3;
                } else {
                    break;
                }
                continue;
            }

            // A genuine HTML tag starts with `<` followed immediately by ASCII letter, `/`, `!`, or `?`.
            // Bare `<` before space/digits (e.g. "Budget < 5000") is literal text, never a tag.
            let is_tag_start = bytes
                .get(i + 1)
                .is_some_and(|&b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'));

            // Locate closing '>' respecting quoted attributes (without swallowing another unquoted '<').
            let tag_end_opt = if is_tag_start {
                find_tag_end(&html[i..])
            } else {
                None
            };
            let Some(tag_end_rel) = tag_end_opt else {
                // Literal or unclosed '<': never truncate body; emit escaped "&lt;"
                // (unless inside a skipped dangerous container).
                if skip_tag.is_none() {
                    push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "&lt;",
                    );
                }
                i += 1;
                continue;
            };
            let raw_tag = &html[i + 1..i + tag_end_rel];
            i += tag_end_rel + 1;

            let trimmed_tag = raw_tag.trim();
            if trimmed_tag.is_empty()
                || trimmed_tag.starts_with('!')
                || trimmed_tag.starts_with('?')
            {
                continue;
            }

            let is_closing = trimmed_tag.starts_with('/');
            let tag_body = if is_closing {
                trimmed_tag[1..].trim_start()
            } else {
                trimmed_tag
            };
            let self_closing = !is_closing && tag_body.ends_with('/');
            let tag_name_end = tag_body
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(tag_body.len());
            let tag_name = tag_body[..tag_name_end].to_ascii_lowercase();
            let attrs = &tag_body[tag_name_end..];

            if let Some(ref skipping) = skip_tag {
                if is_closing && tag_name == *skipping {
                    skip_tag = None;
                }
                continue;
            }

            if !is_closing && is_dropped_container_tag(&tag_name) {
                if !self_closing {
                    skip_tag = Some(tag_name);
                }
                continue;
            }

            if is_closing {
                match tag_name.as_str() {
                    "a" => {
                        let link_text = active_link_text.trim().to_string();
                        let href = active_link_href.take();
                        active_link_text.clear();
                        match (href, link_text.is_empty()) {
                            (Some(url), false) => {
                                if link_text == url {
                                    out.push_str(&url);
                                } else {
                                    out.push('[');
                                    out.push_str(&link_text);
                                    out.push_str("](");
                                    out.push_str(&url);
                                    out.push(')');
                                }
                            }
                            (Some(url), true) => out.push_str(&url),
                            (None, false) => out.push_str(&link_text),
                            (None, true) => {}
                        }
                    }
                    "strong" | "b" => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "**",
                    ),
                    "em" | "i" => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "*",
                    ),
                    "code" if !in_pre => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "`",
                    ),
                    "pre" => {
                        in_pre = false;
                        out.push_str("\n```\n\n");
                    }
                    "p" | "div" | "section" | "article" | "header" | "footer" | "tr" | "table"
                    | "ul" | "ol" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        if !out.ends_with("\n\n") {
                            if !out.ends_with('\n') {
                                out.push('\n');
                            }
                            out.push('\n');
                        }
                    }
                    "li" if !out.ends_with('\n') => {
                        out.push('\n');
                    }
                    _ => {}
                }
            } else {
                match tag_name.as_str() {
                    "br" => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "\n",
                    ),
                    "hr" => out.push_str("\n---\n\n"),
                    "h1" => {
                        ensure_paragraph_break(&mut out);
                        out.push_str("# ");
                    }
                    "h2" => {
                        ensure_paragraph_break(&mut out);
                        out.push_str("## ");
                    }
                    "h3" => {
                        ensure_paragraph_break(&mut out);
                        out.push_str("### ");
                    }
                    "h4" | "h5" | "h6" => {
                        ensure_paragraph_break(&mut out);
                        out.push_str("#### ");
                    }
                    "p" | "div" | "section" | "article" => {
                        ensure_paragraph_break(&mut out);
                    }
                    "li" => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("- ");
                    }
                    "blockquote" => {
                        ensure_paragraph_break(&mut out);
                        out.push_str("> ");
                    }
                    "strong" | "b" => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "**",
                    ),
                    "em" | "i" => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "*",
                    ),
                    "code" if !in_pre => push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        "`",
                    ),
                    "pre" => {
                        in_pre = true;
                        ensure_paragraph_break(&mut out);
                        out.push_str("```\n");
                    }
                    "a" => {
                        let safe_href = extract_href_attribute(attrs)
                            .and_then(|raw| sanitize_link_url(&decode_html_entities(&raw)));
                        active_link_href = safe_href;
                        active_link_text.clear();
                    }
                    _ => {}
                }
            }
        } else {
            // Read text chunk up to next '<'.
            let next_lt = html[i..].find('<').map_or(len, |rel| i + rel);
            if skip_tag.is_none() {
                let raw_text = &html[i..next_lt];
                // Preserve `&lt;` / `&gt;` safely so HTML-escaped tags like `&lt;script&gt;`
                // never turn into raw `<script>` tags in Markdown output.
                let decoded = decode_html_entities_preserving_angles(raw_text);
                if in_pre {
                    out.push_str(&decoded);
                } else {
                    let collapsed = collapse_inline_whitespace(&decoded);
                    push_to_target(
                        &mut out,
                        &mut active_link_text,
                        active_link_href.is_some(),
                        &collapsed,
                    );
                }
            }
            i = next_lt;
        }
    }

    // Flush any unclosed <a> tag text safely.
    if !active_link_text.is_empty() {
        out.push_str(active_link_text.trim());
    }

    collapse_blank_lines(&out)
}

fn push_to_target(out: &mut String, link_buf: &mut String, in_link: bool, text: &str) {
    if in_link {
        link_buf.push_str(text);
    } else {
        out.push_str(text);
    }
}

fn ensure_paragraph_break(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if !out.ends_with("\n\n") {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
    }
}

fn is_dropped_container_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "math"
            | "template"
            | "head"
    )
}

fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().skip(1) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'<' {
            // Encountered a new unquoted '<' before closing '>': treat the outer '<' as unclosed.
            return None;
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

fn extract_href_attribute(attrs: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut search_start = 0;
    while let Some(pos) = lower[search_start..].find("href") {
        let abs = search_start + pos;
        let before_ok = abs == 0
            || attrs.as_bytes()[abs - 1].is_ascii_whitespace()
            || attrs.as_bytes()[abs - 1] == b'/';
        if !before_ok {
            search_start = abs + 4;
            continue;
        }
        let after = attrs[abs + 4..].trim_start();
        let Some(after_eq) = after.strip_prefix('=') else {
            search_start = abs + 4;
            continue;
        };
        let val_start = after_eq.trim_start();
        if let Some(rest) = val_start.strip_prefix('"') {
            let end = rest.find('"').unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
        if let Some(rest) = val_start.strip_prefix('\'') {
            let end = rest.find('\'').unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
        let end = val_start
            .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .unwrap_or(val_start.len());
        return Some(val_start[..end].to_string());
    }
    None
}

/// Permits ONLY `http://`, `https://`, and `mailto:` URLs; rejects `javascript:`, `data:`, etc.
fn sanitize_link_url(raw: &str) -> Option<String> {
    // Strip ASCII control chars & whitespace used to smuggle `java\tscript:`.
    let cleaned: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
    {
        // Escape parentheses to avoid breaking Markdown link syntax.
        Some(cleaned.replace('(', "%28").replace(')', "%29"))
    } else {
        None
    }
}

fn decode_html_entities(input: &str) -> String {
    decode_html_entities_inner(input, false)
}

fn decode_html_entities_preserving_angles(input: &str) -> String {
    decode_html_entities_inner(input, true)
}

fn decode_html_entities_inner(input: &str, preserve_angles: bool) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi > 0
            && semi <= 12
        {
            let entity = &after[..semi];
            if let Some(decoded) = decode_single_entity(entity, preserve_angles) {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str, preserve_angles: bool) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some(if preserve_angles { "&lt;" } else { "<" }.to_string()),
        "gt" => Some(if preserve_angles { "&gt;" } else { ">" }.to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some(" ".to_string()),
        "mdash" => Some("—".to_string()),
        "ndash" => Some("–".to_string()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| map_decoded_char(c, preserve_angles))
        }
        _ if entity.starts_with('#') => entity[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| map_decoded_char(c, preserve_angles)),
        _ => None,
    }
}

fn map_decoded_char(c: char, preserve_angles: bool) -> String {
    if preserve_angles {
        match c {
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            other => other.to_string(),
        }
    } else {
        c.to_string()
    }
}

fn collapse_inline_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_was_space = false;
    for ch in input.chars() {
        if ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    out
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = Vec::new();
    let mut blank_run = 0usize;
    for line in input.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push(String::new());
            }
        } else {
            blank_run = 0;
            out.push(trimmed_end.trim_start_matches(' ').to_string());
        }
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out.join("\n").trim().to_string()
}
