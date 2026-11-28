//! Backup configuration parsing and pure-Rust 5-field UTC cron schedule matcher.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use thiserror::Error;
use zeroize::Zeroize;

/// Environment variable configuring the 5-field UTC cron schedule (default: `0 3 * * *`).
pub const BACKUP_CRON_ENV: &str = "OPENDING_BACKUP_CRON";
/// Environment variable configuring the local filesystem backup directory.
pub const BACKUP_LOCAL_DIR_ENV: &str = "OPENDING_BACKUP_LOCAL_DIR";
/// Environment variable configuring the S3-compatible target bucket name.
pub const BACKUP_S3_BUCKET_ENV: &str = "OPENDING_BACKUP_S3_BUCKET";
/// Environment variable configuring an optional custom S3 endpoint (R2, B2, MinIO, etc.).
pub const BACKUP_S3_ENDPOINT_ENV: &str = "OPENDING_BACKUP_S3_ENDPOINT";
/// Environment variable configuring the S3 signing region (default: `us-east-1`).
pub const BACKUP_S3_REGION_ENV: &str = "OPENDING_BACKUP_S3_REGION";
/// Environment variable configuring the S3 access key ID.
pub const BACKUP_S3_ACCESS_KEY_ENV: &str = "OPENDING_BACKUP_S3_ACCESS_KEY";
/// Environment variable configuring the S3 secret access key.
pub const BACKUP_S3_SECRET_KEY_ENV: &str = "OPENDING_BACKUP_S3_SECRET_KEY";
/// Environment variable configuring an optional S3 object key prefix.
pub const BACKUP_S3_PREFIX_ENV: &str = "OPENDING_BACKUP_S3_PREFIX";
/// Environment variable configuring backup retention window in days (default: `30`).
pub const BACKUP_RETENTION_DAYS_ENV: &str = "OPENDING_BACKUP_RETENTION_DAYS";
/// Environment variable configuring optional at-rest AES-256-GCM backup encryption key material.
pub const BACKUP_ENCRYPTION_KEY_ENV: &str = "OPENDING_BACKUP_ENCRYPTION_KEY";

/// Default cron schedule when backups are enabled without an explicit `OPENDING_BACKUP_CRON`: daily 03:00 UTC.
pub const DEFAULT_BACKUP_CRON: &str = "0 3 * * *";
/// Default backup retention period in days.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
/// Hard lower bound of verified backup snapshots always preserved regardless of age.
pub const MIN_KEEP_BACKUPS: usize = 3;
/// Default AWS signing region when `OPENDING_BACKUP_S3_REGION` is unset.
pub const DEFAULT_S3_REGION: &str = "us-east-1";

/// Errors produced when parsing a 5-field cron expression.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CronError {
    /// Expression did not have exactly 5 whitespace-separated fields.
    #[error("cron expression must contain exactly 5 fields (minute hour dom month dow), got {0}")]
    InvalidFieldCount(usize),
    /// A field token could not be parsed or was outside its valid bounds.
    #[error("invalid cron {field} field '{token}': {reason}")]
    InvalidField {
        /// Cron field name.
        field: &'static str,
        /// Offending token.
        token: String,
        /// Reason for rejection.
        reason: String,
    },
}

/// Errors produced when loading [`BackupConfig`] from environment variables.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BackupConfigError {
    /// Invalid cron schedule syntax.
    #[error("invalid {BACKUP_CRON_ENV}: {0}")]
    InvalidCron(#[from] CronError),
    /// Invalid environment variable value.
    #[error("invalid value for {key}: {message}")]
    InvalidValue {
        /// Environment variable name.
        key: &'static str,
        /// Validation failure description.
        message: String,
    },
    /// Required paired environment variable was missing.
    #[error("missing required {missing} when {trigger} is configured")]
    MissingRequired {
        /// Missing environment variable name.
        missing: &'static str,
        /// Triggering environment variable name.
        trigger: &'static str,
    },
}

/// Zeroizing wrapper holding raw `OPENDING_BACKUP_ENCRYPTION_KEY` secret bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupEncryptionKey {
    bytes: Vec<u8>,
}

impl BackupEncryptionKey {
    /// Constructs a new encryption key wrapper from non-empty secret bytes.
    pub fn new(bytes: Vec<u8>) -> Result<Self, BackupConfigError> {
        if bytes.is_empty() {
            return Err(BackupConfigError::InvalidValue {
                key: BACKUP_ENCRYPTION_KEY_ENV,
                message: "encryption key must not be empty".to_string(),
            });
        }
        Ok(Self { bytes })
    }

    /// Exposes the raw key material slice for HKDF derivation.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for BackupEncryptionKey {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl fmt::Debug for BackupEncryptionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupEncryptionKey")
            .field("len", &self.bytes.len())
            .field("bytes", &"[REDACTED]")
            .finish()
    }
}

/// S3-compatible object storage destination configuration (AWS S3, R2, B2, MinIO).
#[derive(Clone, PartialEq, Eq)]
pub struct S3BackupConfig {
    /// Target bucket name.
    pub bucket: String,
    /// Optional custom endpoint URL (e.g. `https://<acct>.r2.cloudflarestorage.com` or `http://127.0.0.1:9000`).
    pub endpoint: Option<String>,
    /// AWS SigV4 signing region (default `us-east-1`; use `auto` for Cloudflare R2).
    pub region: String,
    /// Access key ID.
    pub access_key: String,
    /// Secret access key (zeroized on drop).
    secret_key: String,
    /// Optional normalized key prefix without leading/trailing slashes.
    pub prefix: String,
}

impl S3BackupConfig {
    /// Creates a new [`S3BackupConfig`], normalizing the optional prefix and endpoint.
    #[must_use]
    pub fn new(
        bucket: impl Into<String>,
        endpoint: Option<String>,
        region: impl Into<String>,
        access_key: impl Into<String>,
        secret_key: impl Into<String>,
        prefix: impl Into<String>,
    ) -> Self {
        let normalized_endpoint = endpoint
            .map(|e| e.trim().trim_end_matches('/').to_string())
            .filter(|e| !e.is_empty());
        let normalized_prefix = prefix.into().trim().trim_matches('/').to_string();
        Self {
            bucket: bucket.into().trim().to_string(),
            endpoint: normalized_endpoint,
            region: region.into().trim().to_string(),
            access_key: access_key.into().trim().to_string(),
            secret_key: secret_key.into(),
            prefix: normalized_prefix,
        }
    }

    /// Returns the secret access key for SigV4 HMAC signing.
    #[must_use]
    pub fn secret_key(&self) -> &str {
        &self.secret_key
    }
}

impl Drop for S3BackupConfig {
    fn drop(&mut self) {
        self.secret_key.zeroize();
    }
}

impl fmt::Debug for S3BackupConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3BackupConfig")
            .field("bucket", &self.bucket)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("access_key", &self.access_key)
            .field("secret_key", &"[REDACTED]")
            .field("prefix", &self.prefix)
            .finish()
    }
}

/// Runtime configuration for automated backups, sinks, retention, and optional encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupConfig {
    /// Parsed 5-field UTC cron schedule (defaults to `0 3 * * *`).
    pub cron: CronSchedule,
    /// Whether `OPENDING_BACKUP_CRON` was explicitly provided in the environment.
    pub cron_configured: bool,
    /// Optional local directory sink (`OPENDING_BACKUP_LOCAL_DIR`).
    pub local_dir: Option<PathBuf>,
    /// Optional S3-compatible sink (`OPENDING_BACKUP_S3_*`).
    pub s3: Option<S3BackupConfig>,
    /// Retention age window in days (default `30`).
    pub retention_days: u32,
    /// Minimum number of verified snapshots always preserved regardless of age (always `>= 3`).
    pub min_keep: usize,
    /// Optional AES-256-GCM at-rest encryption key (`OPENDING_BACKUP_ENCRYPTION_KEY`).
    pub encryption_key: Option<BackupEncryptionKey>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            cron: CronSchedule::from_str(DEFAULT_BACKUP_CRON)
                .expect("DEFAULT_BACKUP_CRON must be valid"),
            cron_configured: false,
            local_dir: None,
            s3: None,
            retention_days: DEFAULT_RETENTION_DAYS,
            min_keep: MIN_KEEP_BACKUPS,
            encryption_key: None,
        }
    }
}

impl BackupConfig {
    /// Loads backup configuration from process environment variables.
    pub fn from_env() -> Result<Self, BackupConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Loads backup configuration via a custom lookup closure (for deterministic tests).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, BackupConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let (cron, cron_configured) = match lookup(BACKUP_CRON_ENV).filter(|v| !v.trim().is_empty())
        {
            Some(raw) => (CronSchedule::from_str(raw.trim())?, true),
            None => (
                CronSchedule::from_str(DEFAULT_BACKUP_CRON)
                    .expect("DEFAULT_BACKUP_CRON must be valid"),
                false,
            ),
        };

        let local_dir = lookup(BACKUP_LOCAL_DIR_ENV)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let s3 = match lookup(BACKUP_S3_BUCKET_ENV)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            Some(bucket) => {
                let endpoint = lookup(BACKUP_S3_ENDPOINT_ENV)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty());
                if let Some(ref ep) = endpoint
                    && url::Url::parse(ep).is_err()
                {
                    return Err(BackupConfigError::InvalidValue {
                        key: BACKUP_S3_ENDPOINT_ENV,
                        message: format!("invalid URL '{ep}'"),
                    });
                }
                let region = lookup(BACKUP_S3_REGION_ENV)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| DEFAULT_S3_REGION.to_string());
                let access_key = lookup(BACKUP_S3_ACCESS_KEY_ENV)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .ok_or(BackupConfigError::MissingRequired {
                        missing: BACKUP_S3_ACCESS_KEY_ENV,
                        trigger: BACKUP_S3_BUCKET_ENV,
                    })?;
                let mut secret_key = lookup(BACKUP_S3_SECRET_KEY_ENV)
                    .filter(|v| !v.trim().is_empty())
                    .ok_or(BackupConfigError::MissingRequired {
                        missing: BACKUP_S3_SECRET_KEY_ENV,
                        trigger: BACKUP_S3_BUCKET_ENV,
                    })?;
                let trimmed_secret = secret_key.trim().to_string();
                secret_key.zeroize();
                let prefix = lookup(BACKUP_S3_PREFIX_ENV).unwrap_or_default();
                Some(S3BackupConfig::new(
                    bucket,
                    endpoint,
                    region,
                    access_key,
                    trimmed_secret,
                    prefix,
                ))
            }
            None => None,
        };

        let retention_days =
            match lookup(BACKUP_RETENTION_DAYS_ENV).filter(|v| !v.trim().is_empty()) {
                Some(raw) => {
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|err| BackupConfigError::InvalidValue {
                            key: BACKUP_RETENTION_DAYS_ENV,
                            message: err.to_string(),
                        })?
                }
                None => DEFAULT_RETENTION_DAYS,
            };

        let encryption_key = match lookup(BACKUP_ENCRYPTION_KEY_ENV) {
            Some(mut raw) => {
                let trimmed = raw.trim();
                let result = if trimmed.is_empty() {
                    None
                } else {
                    Some(BackupEncryptionKey::new(trimmed.as_bytes().to_vec())?)
                };
                raw.zeroize();
                result
            }
            None => None,
        };

        Ok(Self {
            cron,
            cron_configured,
            local_dir,
            s3,
            retention_days,
            min_keep: MIN_KEEP_BACKUPS,
            encryption_key,
        })
    }

    /// Returns `true` when at least one backup destination (local dir or S3) is configured.
    #[must_use]
    pub fn has_sink(&self) -> bool {
        self.local_dir.is_some() || self.s3.is_some()
    }

    /// Returns `true` when the scheduled backup runner should be started.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.has_sink()
    }
}

/// Bitmask representation of a parsed cron field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CronField {
    /// Bit `v` is set iff value `v` is matched by this field.
    mask: u64,
    /// Whether the original field was an unrestricted wildcard (`*`).
    is_wildcard: bool,
}

impl CronField {
    fn matches(&self, value: u8) -> bool {
        value < 64 && (self.mask & (1u64 << value)) != 0
    }

    fn next_ge(&self, start: u8, max: u8) -> Option<u8> {
        (start..=max).find(|&v| self.matches(v))
    }

    fn first(&self, min: u8, max: u8) -> Option<u8> {
        self.next_ge(min, max)
    }
}

/// Pure-Rust 5-field UTC cron schedule (`minute hour day-of-month month day-of-week`).
///
/// Supports `*`, `*/n`, single values, ranges (`a-b`), stepped ranges (`a-b/n`, `a/n`),
/// comma-separated lists, and `7` as an alias for Sunday (`0`) in day-of-week.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    expression: String,
    minutes: CronField,
    hours: CronField,
    days_of_month: CronField,
    months: CronField,
    days_of_week: CronField,
}

impl CronSchedule {
    /// Returns the original normalized cron expression string.
    #[must_use]
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Returns `true` if the given UTC [`DateTime`] matches this schedule (ignoring seconds/subseconds).
    #[must_use]
    pub fn matches_datetime(&self, dt: DateTime) -> bool {
        let minute = dt.minute() as u8;
        let hour = dt.hour() as u8;
        let month = dt.month() as u8;
        if !self.minutes.matches(minute) || !self.hours.matches(hour) || !self.months.matches(month)
        {
            return false;
        }
        self.matches_date(dt.date())
    }

    fn matches_date(&self, date: Date) -> bool {
        let dom = date.day() as u8;
        let dow = date.weekday().to_sunday_zero_offset() as u8;
        let dom_match = self.days_of_month.matches(dom);
        let dow_match = self.days_of_week.matches(dow);

        // Standard Vixie cron semantics: when both DOM and DOW are restricted (non-wildcard),
        // either one matching satisfies the date; otherwise both must match.
        if !self.days_of_month.is_wildcard && !self.days_of_week.is_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    /// Computes the next UTC [`Timestamp`] strictly after `now` that matches this schedule.
    ///
    /// Always rounds forward to at least the next whole minute boundary (`:00` seconds).
    #[must_use]
    pub fn next_fire_after(&self, now: Timestamp) -> Option<Timestamp> {
        let next_min_sec = (now.as_second().div_euclid(60) + 1).checked_mul(60)?;
        let start_ts = Timestamp::from_second(next_min_sec).ok()?;
        let start_dt = TimeZone::UTC.to_datetime(start_ts);

        let mut year = start_dt.year();
        let mut month = start_dt.month() as u8;
        let mut day = start_dt.day() as u8;
        let mut hour = start_dt.hour() as u8;
        let mut minute = start_dt.minute() as u8;

        // Search up to 8 years ahead to cover leap-day schedules (e.g. Feb 29 across century boundary).
        let max_year = year.saturating_add(8);

        while year <= max_year {
            // 1. Align month
            if !self.months.matches(month) {
                if let Some(next_month) = self.months.next_ge(month + 1, 12) {
                    month = next_month;
                } else {
                    year = year.checked_add(1)?;
                    month = self.months.first(1, 12)?;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }

            // 2. Align day within month
            let Ok(first_of_month) = Date::new(year, month as i8, 1) else {
                return None;
            };
            let days_in_month = first_of_month.days_in_month() as u8;
            if day > days_in_month {
                if month == 12 {
                    year = year.checked_add(1)?;
                    month = 1;
                } else {
                    month += 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }

            let Ok(date) = Date::new(year, month as i8, day as i8) else {
                return None;
            };
            if !self.matches_date(date) {
                day += 1;
                hour = 0;
                minute = 0;
                continue;
            }

            // 3. Align hour
            if !self.hours.matches(hour) {
                if let Some(next_hour) = self.hours.next_ge(hour + 1, 23) {
                    hour = next_hour;
                    minute = 0;
                } else {
                    day += 1;
                    hour = 0;
                    minute = 0;
                }
                continue;
            }

            // 4. Align minute
            if !self.minutes.matches(minute) {
                if let Some(next_minute) = self.minutes.next_ge(minute + 1, 59) {
                    minute = next_minute;
                } else if hour < 23 {
                    hour += 1;
                    minute = 0;
                } else {
                    day += 1;
                    hour = 0;
                    minute = 0;
                }
                continue;
            }

            let candidate =
                DateTime::new(year, month as i8, day as i8, hour as i8, minute as i8, 0, 0).ok()?;
            return TimeZone::UTC.to_timestamp(candidate).ok();
        }

        None
    }
}

impl FromStr for CronSchedule {
    type Err = CronError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(CronError::InvalidFieldCount(parts.len()));
        }

        let minutes = parse_cron_field(parts[0], "minute", 0, 59, false)?;
        let hours = parse_cron_field(parts[1], "hour", 0, 23, false)?;
        let days_of_month = parse_cron_field(parts[2], "day_of_month", 1, 31, false)?;
        let months = parse_cron_field(parts[3], "month", 1, 12, false)?;
        let days_of_week = parse_cron_field(parts[4], "day_of_week", 0, 6, true)?;

        Ok(Self {
            expression: parts.join(" "),
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
        })
    }
}

fn parse_cron_field(
    token: &str,
    field: &'static str,
    min: u8,
    max: u8,
    allow_sunday_seven: bool,
) -> Result<CronField, CronError> {
    let is_wildcard = token == "*";
    let mut mask = 0u64;

    for segment in token.split(',') {
        if segment.is_empty() {
            return Err(CronError::InvalidField {
                field,
                token: token.to_string(),
                reason: "empty list element".to_string(),
            });
        }

        let (range_part, step) = match segment.split_once('/') {
            Some((lhs, rhs)) => {
                let parsed_step = rhs.parse::<u8>().map_err(|_| CronError::InvalidField {
                    field,
                    token: token.to_string(),
                    reason: format!("invalid step '{rhs}'"),
                })?;
                if parsed_step == 0 {
                    return Err(CronError::InvalidField {
                        field,
                        token: token.to_string(),
                        reason: "step must be >= 1".to_string(),
                    });
                }
                (lhs, parsed_step)
            }
            None => (segment, 1),
        };

        if range_part == "*" {
            let mut v = min;
            while v <= max {
                mask |= 1u64 << v;
                match v.checked_add(step) {
                    Some(next) => v = next,
                    None => break,
                }
            }
        } else if let Some((start_s, end_s)) = range_part.split_once('-') {
            let start_raw = parse_cron_raw(start_s, field, token)?;
            let end_raw = parse_cron_raw(end_s, field, token)?;
            let raw_max = if allow_sunday_seven { 7 } else { max };
            if start_raw < min || start_raw > raw_max {
                return Err(CronError::InvalidField {
                    field,
                    token: token.to_string(),
                    reason: format!("value {start_raw} out of range {min}..={raw_max}"),
                });
            }
            if end_raw < min || end_raw > raw_max {
                return Err(CronError::InvalidField {
                    field,
                    token: token.to_string(),
                    reason: format!("value {end_raw} out of range {min}..={raw_max}"),
                });
            }
            if start_raw > end_raw {
                return Err(CronError::InvalidField {
                    field,
                    token: token.to_string(),
                    reason: format!("range start {start_raw} exceeds end {end_raw}"),
                });
            }
            let mut v = start_raw;
            while v <= end_raw {
                let mapped = if allow_sunday_seven && v == 7 { 0 } else { v };
                mask |= 1u64 << mapped;
                match v.checked_add(step) {
                    Some(next) => v = next,
                    None => break,
                }
            }
        } else {
            let start = parse_cron_atom(range_part, field, token, min, max, allow_sunday_seven)?;
            if segment.contains('/') {
                let mut v = start;
                while v <= max {
                    mask |= 1u64 << v;
                    match v.checked_add(step) {
                        Some(next) => v = next,
                        None => break,
                    }
                }
            } else {
                mask |= 1u64 << start;
            }
        }
    }

    if mask == 0 {
        return Err(CronError::InvalidField {
            field,
            token: token.to_string(),
            reason: "field matched no values".to_string(),
        });
    }

    Ok(CronField { mask, is_wildcard })
}

fn parse_cron_raw(s: &str, field: &'static str, token: &str) -> Result<u8, CronError> {
    s.parse::<u8>().map_err(|_| CronError::InvalidField {
        field,
        token: token.to_string(),
        reason: format!("invalid integer '{s}'"),
    })
}

fn normalize_cron_value(
    raw: u8,
    field: &'static str,
    token: &str,
    min: u8,
    max: u8,
    allow_sunday_seven: bool,
) -> Result<u8, CronError> {
    if allow_sunday_seven && raw == 7 {
        return Ok(0);
    }
    if raw < min || raw > max {
        return Err(CronError::InvalidField {
            field,
            token: token.to_string(),
            reason: format!("value {raw} out of range {min}..={max}"),
        });
    }
    Ok(raw)
}

fn parse_cron_atom(
    s: &str,
    field: &'static str,
    token: &str,
    min: u8,
    max: u8,
    allow_sunday_seven: bool,
) -> Result<u8, CronError> {
    let raw = parse_cron_raw(s, field, token)?;
    normalize_cron_value(raw, field, token, min, max, allow_sunday_seven)
}
