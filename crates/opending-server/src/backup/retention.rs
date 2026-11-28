//! Backup retention policy and safe post-verification pruning.
//!
//! Hard invariant: retention pruning MUST ALWAYS preserve at least [`MIN_KEEP_BACKUPS`] (`3`)
//! verified snapshots regardless of age, and MUST NEVER run when a newly created backup fails
//! integrity verification or upload.

use jiff::Timestamp;

use crate::backup::config::{DEFAULT_RETENTION_DAYS, MIN_KEEP_BACKUPS};
use crate::backup::{BackupObject, BackupResult, BackupSink};

/// Seconds in a standard UTC calendar day.
const SECS_PER_DAY: i64 = 86_400;

/// Retention pruning configuration guaranteeing a hard minimum of [`MIN_KEEP_BACKUPS`] snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Maximum backup age in days before becoming eligible for deletion.
    pub retention_days: u32,
    /// Minimum number of newest snapshots always kept regardless of age (clamped `>= 3`).
    pub min_keep: usize,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_RETENTION_DAYS)
    }
}

impl RetentionPolicy {
    /// Creates a [`RetentionPolicy`] with `retention_days` and `min_keep = MIN_KEEP_BACKUPS (3)`.
    #[must_use]
    pub fn new(retention_days: u32) -> Self {
        Self {
            retention_days,
            min_keep: MIN_KEEP_BACKUPS,
        }
    }

    /// Creates a [`RetentionPolicy`] with an explicit `min_keep`, always enforced `>= MIN_KEEP_BACKUPS (3)`.
    #[must_use]
    pub fn with_min_keep(retention_days: u32, min_keep: usize) -> Self {
        Self {
            retention_days,
            min_keep: min_keep.max(MIN_KEEP_BACKUPS),
        }
    }

    /// Returns the enforced minimum snapshot floor (always `>= 3`).
    #[must_use]
    pub fn effective_min_keep(&self) -> usize {
        self.min_keep.max(MIN_KEEP_BACKUPS)
    }
}

/// Summary of a retention pruning pass against a single backup sink.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RetentionReport {
    /// Number of snapshots preserved on the sink after pruning.
    pub kept: usize,
    /// Backup keys deleted because they exceeded `retention_days` beyond `min_keep`.
    pub deleted: Vec<String>,
    /// Any deletion errors encountered (`(key, error_message)`).
    pub failed_deletes: Vec<(String, String)>,
}

/// Selects expired backups eligible for deletion under `policy` as of `now`.
///
/// Backups are sorted newest-first; the newest `policy.effective_min_keep()` (`>= 3`) snapshots
/// are unconditionally preserved even when all backups are older than `retention_days`.
#[must_use]
pub fn select_expired_backups(
    backups: &[BackupObject],
    now: Timestamp,
    policy: &RetentionPolicy,
) -> Vec<BackupObject> {
    let min_keep = policy.effective_min_keep();
    if backups.len() <= min_keep {
        return Vec::new();
    }

    let mut sorted = backups.to_vec();
    sorted.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.key.cmp(&a.key))
    });

    let cutoff_sec = now
        .as_second()
        .saturating_sub(i64::from(policy.retention_days).saturating_mul(SECS_PER_DAY));
    let cutoff = Timestamp::from_second(cutoff_sec).unwrap_or(Timestamp::UNIX_EPOCH);

    sorted
        .into_iter()
        .skip(min_keep)
        .filter(|obj| obj.created_at < cutoff)
        .collect()
}

/// Lists backups on `sink` and deletes those selected by [`select_expired_backups`].
///
/// Callers MUST only invoke this AFTER a newly generated backup has passed `PRAGMA integrity_check`
/// and uploaded successfully to `sink`.
pub async fn prune_sink(
    sink: &dyn BackupSink,
    now: Timestamp,
    policy: &RetentionPolicy,
) -> BackupResult<RetentionReport> {
    let all_backups = sink.list().await?;
    let total = all_backups.len();
    let expired = select_expired_backups(&all_backups, now, policy);

    let mut report = RetentionReport {
        kept: total,
        deleted: Vec::new(),
        failed_deletes: Vec::new(),
    };

    for obj in expired {
        match sink.delete(&obj.key).await {
            Ok(()) => {
                report.kept = report.kept.saturating_sub(1);
                report.deleted.push(obj.key);
            }
            Err(err) => {
                tracing::warn!(
                    sink = %sink.label(),
                    key = %obj.key,
                    error = %err,
                    "failed to delete expired backup during retention prune"
                );
                report.failed_deletes.push((obj.key, err.to_string()));
            }
        }
    }

    Ok(report)
}
