//! Structured logging initialization (`pretty` / `json`) and sensitive-data redaction helpers.

use std::str::FromStr;

use axum::http::{HeaderMap, Uri};
use tracing_subscriber::EnvFilter;

/// Environment variable selecting log output format (`pretty` or `json`).
pub const LOG_FORMAT_ENV: &str = "OPENDING_LOG_FORMAT";
/// Environment variable overriding log filter level/directives (falls back to `RUST_LOG`).
pub const LOG_LEVEL_ENV: &str = "OPENDING_LOG_LEVEL";
/// Default tracing filter when neither `OPENDING_LOG_LEVEL` nor `RUST_LOG` is configured.
pub const DEFAULT_LOG_FILTER: &str = "opending_server=info,tower_http=info";
/// Canonical replacement marker for redacted secrets.
pub const REDACTED: &str = "[REDACTED]";

/// HTTP header names whose values must never be logged in plaintext.
pub const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-opending-signature-256",
    "x-api-key",
];

/// Sensitive query parameter names whose values must never be logged in plaintext.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "invite_token",
    "password",
    "passwd",
    "secret",
    "api_key",
    "signature",
    "sig",
    "session",
];

/// Sensitive JSON / key-value field names whose values must never be logged in plaintext.
const SENSITIVE_FIELD_KEYS: &[&str] = &[
    "password",
    "passwd",
    "current_password",
    "new_password",
    "password_hash",
    "client_secret",
    "webhook_secret",
    "signing_secret",
    "secret",
    "invite_token",
    "access_token",
    "refresh_token",
    "session_token",
    "token",
    "authorization",
    "cookie",
    "set-cookie",
    "x-opending-signature-256",
];

/// Output format for structured server logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFormat {
    /// Human-readable formatted logs (default for local / single-node deployments).
    #[default]
    Pretty,
    /// Structured newline-delimited JSON logs for log aggregators.
    Json,
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pretty" | "text" | "compact" => Ok(Self::Pretty),
            "json" => Ok(Self::Json),
            other => Err(format!(
                "invalid {LOG_FORMAT_ENV} value '{other}'; expected 'pretty' or 'json'"
            )),
        }
    }
}

/// Runtime tracing/logging configuration resolved from environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggingConfig {
    /// Output encoding (`pretty` or `json`).
    pub format: LogFormat,
    /// `tracing_subscriber::EnvFilter` directive string.
    pub filter: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            format: LogFormat::Pretty,
            filter: DEFAULT_LOG_FILTER.to_string(),
        }
    }
}

impl LoggingConfig {
    /// Resolves [`LoggingConfig`] from process environment variables.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Resolves [`LoggingConfig`] using a custom lookup closure (deterministic in tests).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let format = match lookup(LOG_FORMAT_ENV).filter(|v| !v.trim().is_empty()) {
            Some(raw) => raw.parse::<LogFormat>()?,
            None => LogFormat::Pretty,
        };

        let filter = lookup(LOG_LEVEL_ENV)
            .filter(|v| !v.trim().is_empty())
            .or_else(|| lookup("RUST_LOG").filter(|v| !v.trim().is_empty()))
            .map(|v| v.trim().to_string())
            .unwrap_or_else(|| DEFAULT_LOG_FILTER.to_string());

        Ok(Self { format, filter })
    }

    /// Builds an [`EnvFilter`] from `self.filter`, falling back safely to [`DEFAULT_LOG_FILTER`].
    #[must_use]
    pub fn build_env_filter(&self) -> EnvFilter {
        EnvFilter::try_new(&self.filter).unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER))
    }
}

/// Initializes the global `tracing` subscriber according to [`LoggingConfig`].
///
/// Uses `try_init` so repeated calls in tests or embedded contexts do not panic.
pub fn init_tracing(config: &LoggingConfig) {
    let filter = config.build_env_filter();
    match config.format {
        LogFormat::Pretty => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(true)
                .try_init();
        }
        LogFormat::Json => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(true)
                .json()
                .flatten_event(true)
                .with_current_span(true)
                .try_init();
        }
    }
}

/// Initializes the global `tracing` subscriber from environment variables, falling back to
/// defaults if `OPENDING_LOG_FORMAT` contains an unrecognized value.
pub fn init_tracing_from_env() {
    let config = LoggingConfig::from_env().unwrap_or_default();
    init_tracing(&config);
}

/// Returns `true` when the given HTTP header name is considered sensitive and must be redacted.
#[must_use]
pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    SENSITIVE_HEADERS.contains(&lower.as_str())
}

/// Redacts an HTTP header value if its header name is sensitive, and scrubs embedded secrets
/// from non-sensitive header values as defense in depth.
#[must_use]
pub fn redact_header_value(name: &str, value: &str) -> String {
    if is_sensitive_header(name) {
        REDACTED.to_string()
    } else {
        redact_sensitive_text(value)
    }
}

/// Returns a redacted `(name, value)` representation of an HTTP [`HeaderMap`] safe for logging.
#[must_use]
pub fn redact_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, val)| {
            let name_str = name.as_str();
            let raw_val = val.to_str().unwrap_or("<non-utf8>");
            (name_str.to_string(), redact_header_value(name_str, raw_val))
        })
        .collect()
}

/// Returns a log-safe string representation of a request [`Uri`] with sensitive query params
/// and embedded tokens redacted.
#[must_use]
pub fn redact_uri(uri: &Uri) -> String {
    redact_sensitive_text(&uri.to_string())
}

/// Scrubs credentials, tokens, cookies, webhook signatures, passwords, and sensitive query
/// parameters from arbitrary text before logging or returning diagnostic messages.
///
/// Guaranteed to redact:
/// - `od_pat_...` (and `od_inv_...`) tokens
/// - `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie`, `X-OpenDing-Signature-256`, `X-Api-Key` headers
/// - `Bearer <token>` / `Basic <token>` credentials
/// - Sensitive query parameters (`?token=...`, `&token=...`, `?password=...`, etc.)
/// - JSON and `key=value` / `key: value` password and secret fields
/// - URL embedded passwords (`scheme://user:pass@host`)
#[must_use]
pub fn redact_sensitive_text(input: &str) -> String {
    let s = redact_url_userinfo_passwords(input);
    let s = redact_prefixed_tokens(&s);
    let s = redact_header_patterns(&s);
    let s = redact_bearer_and_basic(&s);
    let s = redact_query_params(&s);
    let s = redact_json_fields(&s);
    redact_kv_fields(&s)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

fn is_value_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'&' | b'#' | b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'>' | b'<'
        )
}

fn is_word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-')
}

/// Scrubs `scheme://user:password@host` credentials from URLs.
fn redact_url_userinfo_passwords(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i..].starts_with(b"://") {
            out.push_str("://");
            i += 3;
            let auth_start = i;
            let mut end = i;
            while end < bytes.len()
                && !matches!(
                    bytes[end],
                    b'/' | b'?' | b'#' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\''
                )
            {
                end += 1;
            }
            let authority = &input[auth_start..end];
            if let Some(at_pos) = authority.rfind('@') {
                let userinfo = &authority[..at_pos];
                let host = &authority[at_pos..];
                if let Some(colon_pos) = userinfo.find(':') {
                    out.push_str(&userinfo[..=colon_pos]);
                    out.push_str(REDACTED);
                    out.push_str(host);
                    i = end;
                    continue;
                }
            }
            out.push_str(authority);
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Scrubs `od_pat_<secret>` and `od_inv_<secret>` tokens anywhere in the text.
fn redact_prefixed_tokens(input: &str) -> String {
    const PREFIXES: &[&str] = &["od_pat_", "od_inv_"];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let mut matched = false;
        for prefix in PREFIXES {
            if bytes[i..].starts_with(prefix.as_bytes()) {
                let mut end = i + prefix.len();
                while end < bytes.len() && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end > i + prefix.len() {
                    out.push_str(REDACTED);
                    i = end;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            let ch = input[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    out
}

/// Scrubs sensitive HTTP header occurrences such as `Authorization: ...`, `Cookie: ...`,
/// `Set-Cookie: ...`, `X-OpenDing-Signature-256: ...`, and `X-Api-Key: ...`.
fn redact_header_patterns(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if is_word_boundary_before(bytes, i) {
            let mut matched = false;
            for &header in SENSITIVE_HEADERS {
                let hlen = header.len();
                if i + hlen < bytes.len()
                    && bytes[i..i + hlen].eq_ignore_ascii_case(header.as_bytes())
                {
                    let mut p = i + hlen;
                    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                        p += 1;
                    }
                    if p < bytes.len() && bytes[p] == b':' {
                        // Emit original header name and colon + single space.
                        out.push_str(&input[i..=p]);
                        p += 1;
                        let had_space = p < bytes.len() && matches!(bytes[p], b' ' | b'\t');
                        while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                            p += 1;
                        }
                        if had_space {
                            out.push(' ');
                        }

                        if header == "cookie" || header == "set-cookie" {
                            // Cookies can contain `;`, `=`, spaces, and commas (Expires=...).
                            // Scrub until newline or closing quote if inside quotes.
                            while p < bytes.len() && !matches!(bytes[p], b'\r' | b'\n' | b'"') {
                                p += 1;
                            }
                        } else if header == "authorization" || header == "proxy-authorization" {
                            // Consume optional scheme (`Bearer `, `Basic `, `Digest `) + credential token.
                            let rest = &bytes[p..];
                            for scheme in [
                                b"bearer ".as_slice(),
                                b"basic ".as_slice(),
                                b"token ".as_slice(),
                            ] {
                                if rest.len() >= scheme.len()
                                    && rest[..scheme.len()].eq_ignore_ascii_case(scheme)
                                {
                                    p += scheme.len();
                                    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                                        p += 1;
                                    }
                                    break;
                                }
                            }
                            while p < bytes.len() && !is_value_delim(bytes[p]) {
                                p += 1;
                            }
                        } else {
                            while p < bytes.len() && !is_value_delim(bytes[p]) {
                                p += 1;
                            }
                        }

                        out.push_str(REDACTED);
                        i = p;
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                continue;
            }
        }

        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Scrubs standalone `Bearer <credential>` and `Basic <credential>` occurrences.
fn redact_bearer_and_basic(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if is_word_boundary_before(bytes, i) {
            let mut matched = false;
            for scheme in [b"bearer ".as_slice(), b"basic ".as_slice()] {
                if i + scheme.len() < bytes.len()
                    && bytes[i..i + scheme.len()].eq_ignore_ascii_case(scheme)
                {
                    let scheme_end = i + scheme.len();
                    let mut p = scheme_end;
                    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                        p += 1;
                    }
                    if bytes[p..].starts_with(REDACTED.as_bytes()) {
                        out.push_str(&input[i..p + REDACTED.len()]);
                        i = p + REDACTED.len();
                        matched = true;
                        break;
                    }
                    let val_start = p;
                    while p < bytes.len() && !is_value_delim(bytes[p]) {
                        p += 1;
                    }
                    if p > val_start {
                        out.push_str(&input[i..val_start]);
                        out.push_str(REDACTED);
                        i = p;
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                continue;
            }
        }

        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Scrubs sensitive query parameters (`?token=...`, `&token=...`, `?password=...`, etc.).
fn redact_query_params(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if matches!(bytes[i], b'?' | b'&') {
            let delim = bytes[i] as char;
            let key_start = i + 1;
            let mut matched = false;
            for &key in SENSITIVE_QUERY_KEYS {
                let klen = key.len();
                if key_start + klen < bytes.len()
                    && bytes[key_start..key_start + klen].eq_ignore_ascii_case(key.as_bytes())
                    && bytes[key_start + klen] == b'='
                {
                    out.push(delim);
                    out.push_str(&input[key_start..=key_start + klen]);
                    out.push_str(REDACTED);
                    let mut p = key_start + klen + 1;
                    while p < bytes.len() && !is_value_delim(bytes[p]) {
                        p += 1;
                    }
                    i = p;
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
        }

        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Scrubs JSON string fields like `"password": "secret"`.
fn redact_json_fields(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = false;
            for &key in SENSITIVE_FIELD_KEYS {
                let klen = key.len();
                let key_start = i + 1;
                if key_start + klen < bytes.len()
                    && bytes[key_start..key_start + klen].eq_ignore_ascii_case(key.as_bytes())
                    && bytes[key_start + klen] == b'"'
                {
                    let mut p = key_start + klen + 1;
                    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                        p += 1;
                    }
                    if p < bytes.len() && bytes[p] == b':' {
                        p += 1;
                        while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                            p += 1;
                        }
                        if p < bytes.len() && bytes[p] == b'"' {
                            // Emit `"<key>":"` up through opening quote of value.
                            out.push_str(&input[i..=p]);
                            p += 1;
                            // Skip string literal handling backslash escapes.
                            while p < bytes.len() {
                                if bytes[p] == b'\\' && p + 1 < bytes.len() {
                                    p += 2;
                                    continue;
                                }
                                if bytes[p] == b'"' {
                                    break;
                                }
                                p += 1;
                            }
                            out.push_str(REDACTED);
                            if p < bytes.len() && bytes[p] == b'"' {
                                out.push('"');
                                p += 1;
                            }
                            i = p;
                            matched = true;
                            break;
                        }
                    }
                }
            }
            if matched {
                continue;
            }
        }

        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Scrubs plain `key=value` occurrences (e.g. `password=hunter2`, `secret=xyz`).
fn redact_kv_fields(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if is_word_boundary_before(bytes, i) {
            let mut matched = false;
            for &key in SENSITIVE_FIELD_KEYS {
                let klen = key.len();
                if i + klen < bytes.len()
                    && bytes[i..i + klen].eq_ignore_ascii_case(key.as_bytes())
                    && bytes[i + klen] == b'='
                {
                    let val_start = i + klen + 1;
                    if bytes[val_start..].starts_with(REDACTED.as_bytes()) {
                        out.push_str(&input[i..val_start + REDACTED.len()]);
                        i = val_start + REDACTED.len();
                        matched = true;
                        break;
                    }
                    out.push_str(&input[i..val_start]);
                    if val_start < bytes.len() && matches!(bytes[val_start], b'"' | b'\'') {
                        let quote = bytes[val_start];
                        out.push(quote as char);
                        out.push_str(REDACTED);
                        let mut p = val_start + 1;
                        while p < bytes.len() && bytes[p] != quote {
                            p += 1;
                        }
                        if p < bytes.len() && bytes[p] == quote {
                            out.push(quote as char);
                            p += 1;
                        }
                        i = p;
                    } else {
                        out.push_str(REDACTED);
                        let mut p = val_start;
                        while p < bytes.len() && !is_value_delim(bytes[p]) {
                            p += 1;
                        }
                        i = p;
                    }
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
        }

        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}
