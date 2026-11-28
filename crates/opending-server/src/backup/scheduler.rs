//! Backup orchestrator, cron-driven background scheduler, and atomic Prometheus metrics.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::backup::config::BackupConfig;
use crate::backup::crypto::{BackupCipher, encode_backup, sha256_hex};
use crate::backup::local::LocalBackupSink;
use crate::backup::retention::{RetentionPolicy, RetentionReport, prune_sink};
use crate::backup::s3::S3BackupSink;
use crate::backup::sqlite_hot::create_hot_snapshot;
use crate::backup::{BackupError, BackupResult, BackupSink, format_backup_filename};

/// Prometheus gauge name for the Unix timestamp (seconds) of the last successful backup.
pub const METRIC_LAST_SUCCESS_TIMESTAMP: &str = "opending_backup_last_success_timestamp";
/// Prometheus gauge name for the artifact size in bytes of the last successful backup.
pub const METRIC_LAST_BACKUP_SIZE_BYTES: &str = "opending_backup_last_backup_size_bytes";
/// Prometheus counter name for total failed backup runs.
pub const METRIC_FAILURES_TOTAL: &str = "opending_backup_failures_total";
/// Prometheus counter name for total successful backup runs.
pub const METRIC_SUCCESSES_TOTAL: &str = "opending_backup_successes_total";

/// Lock-free atomic metrics counters/gauges exposed for Prometheus `/metrics` scraping.
#[derive(Debug, Default)]
pub struct BackupMetrics {
    /// Unix epoch timestamp (seconds) of the last verified & uploaded backup (`0` if none yet).
    pub last_success_timestamp: AtomicI64,
    /// Compressed (and optionally encrypted) byte size of the last successful backup.
    pub last_backup_size_bytes: AtomicU64,
    /// Cumulative number of failed backup attempts.
    pub failures_total: AtomicU64,
    /// Cumulative number of successful backup runs.
    pub successes_total: AtomicU64,
}

impl BackupMetrics {
    /// Creates a new zero-initialized [`BackupMetrics`] instance.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a completed backup run.
    pub fn record_success(&self, timestamp_unix: i64, size_bytes: u64) {
        self.last_success_timestamp
            .store(timestamp_unix, Ordering::Release);
        self.last_backup_size_bytes
            .store(size_bytes, Ordering::Release);
        self.successes_total.fetch_add(1, Ordering::AcqRel);
    }

    /// Records a failed backup run.
    pub fn record_failure(&self) {
        self.failures_total.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns a point-in-time snapshot of all backup metrics.
    #[must_use]
    pub fn snapshot(&self) -> BackupMetricsSnapshot {
        BackupMetricsSnapshot {
            last_success_timestamp: self.last_success_timestamp.load(Ordering::Acquire),
            last_backup_size_bytes: self.last_backup_size_bytes.load(Ordering::Acquire),
            failures_total: self.failures_total.load(Ordering::Acquire),
            successes_total: self.successes_total.load(Ordering::Acquire),
        }
    }
}

/// Plain serializable snapshot of [`BackupMetrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct BackupMetricsSnapshot {
    /// Unix epoch seconds of last successful backup (`0` if none yet).
    pub last_success_timestamp: i64,
    /// Artifact size in bytes of last successful backup.
    pub last_backup_size_bytes: u64,
    /// Total failed backup runs.
    pub failures_total: u64,
    /// Total successful backup runs.
    pub successes_total: u64,
}

/// Detailed report produced by a single [`BackupService::run_backup_once`] execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRunReport {
    /// Generated canonical filename uploaded to all sinks.
    pub filename: String,
    /// Compressed (and optionally encrypted) artifact size in bytes.
    pub size_bytes: u64,
    /// Uncompressed SQLite snapshot size in bytes.
    pub uncompressed_size_bytes: u64,
    /// Lowercase hex SHA-256 digest of the uploaded artifact bytes.
    pub sha256: String,
    /// Whether AES-256-GCM encryption (`ODBK\x01`) was applied.
    pub encrypted: bool,
    /// UTC timestamp of the backup run.
    pub completed_at: Timestamp,
    /// Labels of sinks that received the verified backup.
    pub uploaded_sinks: Vec<String>,
    /// Per-sink retention pruning reports (`(sink_label, report)`).
    pub retention_reports: Vec<(String, RetentionReport)>,
}

/// End-to-end automated backup engine & cron scheduler.
#[derive(Debug)]
pub struct BackupService {
    source_db_path: PathBuf,
    config: BackupConfig,
    cipher: Option<BackupCipher>,
    sinks: Vec<Arc<dyn BackupSink>>,
    metrics: Arc<BackupMetrics>,
    temp_dir: PathBuf,
}

impl BackupService {
    /// Constructs a [`BackupService`] from a file-backed SQLite path and [`BackupConfig`].
    pub fn from_config(
        source_db_path: PathBuf,
        config: BackupConfig,
        metrics: Arc<BackupMetrics>,
    ) -> BackupResult<Self> {
        let mut sinks: Vec<Arc<dyn BackupSink>> = Vec::new();
        if let Some(ref local_dir) = config.local_dir {
            sinks.push(Arc::new(LocalBackupSink::new(local_dir.clone())));
        }
        if let Some(ref s3_cfg) = config.s3 {
            sinks.push(Arc::new(S3BackupSink::new(s3_cfg.clone())?));
        }
        if sinks.is_empty() {
            return Err(BackupError::NoSinkConfigured);
        }

        let cipher = match &config.encryption_key {
            Some(key) => Some(BackupCipher::from_secret_key(key.as_bytes())?),
            None => None,
        };

        let temp_dir = config.local_dir.clone().unwrap_or_else(std::env::temp_dir);

        Ok(Self {
            source_db_path,
            config,
            cipher,
            sinks,
            metrics,
            temp_dir,
        })
    }

    /// Constructs a [`BackupService`] with explicit sinks (useful for tests).
    pub fn with_sinks(
        source_db_path: PathBuf,
        config: BackupConfig,
        sinks: Vec<Arc<dyn BackupSink>>,
        metrics: Arc<BackupMetrics>,
        temp_dir: PathBuf,
    ) -> BackupResult<Self> {
        if sinks.is_empty() {
            return Err(BackupError::NoSinkConfigured);
        }
        let cipher = match &config.encryption_key {
            Some(key) => Some(BackupCipher::from_secret_key(key.as_bytes())?),
            None => None,
        };
        Ok(Self {
            source_db_path,
            config,
            cipher,
            sinks,
            metrics,
            temp_dir,
        })
    }

    /// Returns a shared handle to the atomic [`BackupMetrics`].
    #[must_use]
    pub fn metrics(&self) -> Arc<BackupMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Returns the configured [`BackupConfig`].
    #[must_use]
    pub fn config(&self) -> &BackupConfig {
        &self.config
    }

    /// Executes a single hot backup cycle:
    /// 1. Transactional SQLite `VACUUM INTO` snapshot + read-only `PRAGMA integrity_check == "ok"`.
    /// 2. Gzip compress + optional AES-256-GCM encryption (`ODBK\x01`) + SHA-256 checksum.
    /// 3. Atomic upload to every configured sink.
    /// 4. Retention pruning ONLY after the new backup has passed verification and uploaded.
    pub async fn run_backup_once(&self) -> BackupResult<BackupRunReport> {
        self.run_backup_at(Timestamp::now()).await
    }

    /// Executes a single hot backup cycle with an explicit UTC timestamp (for deterministic tests).
    pub async fn run_backup_at(&self, now: Timestamp) -> BackupResult<BackupRunReport> {
        let result = self.run_backup_inner(now).await;
        match &result {
            Ok(report) => {
                self.metrics
                    .record_success(report.completed_at.as_second(), report.size_bytes);
            }
            Err(err) => {
                self.metrics.record_failure();
                tracing::error!(
                    source_db = %self.source_db_path.display(),
                    error = %err,
                    "backup run failed; existing backups untouched and retention pruning skipped"
                );
            }
        }
        result
    }

    async fn run_backup_inner(&self, now: Timestamp) -> BackupResult<BackupRunReport> {
        // 1. Hot snapshot via VACUUM INTO + immediate read-only PRAGMA integrity_check.
        //    Any failure here returns immediately WITHOUT touching sinks or running retention!
        let raw_sqlite = create_hot_snapshot(&self.source_db_path, &self.temp_dir).await?;
        let uncompressed_size_bytes = raw_sqlite.len() as u64;

        // 2. Gzip + optional AES-256-GCM framing + SHA-256 digest.
        let encrypted = self.cipher.is_some();
        let artifact = encode_backup(&raw_sqlite, self.cipher.as_ref())?;
        let sha256 = sha256_hex(&artifact);
        let size_bytes = artifact.len() as u64;

        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let filename = format_backup_filename(now, short_id, encrypted);

        // 3. Upload to all sinks first; if ANY sink upload fails, abort before retention pruning!
        let mut uploaded_sinks = Vec::with_capacity(self.sinks.len());
        for sink in &self.sinks {
            sink.put(&filename, &artifact).await?;
            uploaded_sinks.push(sink.label());
        }

        // 4. Retention pruning runs ONLY AFTER verification AND all uploads succeeded.
        let policy =
            RetentionPolicy::with_min_keep(self.config.retention_days, self.config.min_keep);
        let mut retention_reports = Vec::with_capacity(self.sinks.len());
        for sink in &self.sinks {
            let report = prune_sink(sink.as_ref(), now, &policy).await?;
            retention_reports.push((sink.label(), report));
        }

        tracing::info!(
            filename = %filename,
            size_bytes,
            uncompressed_size_bytes,
            encrypted,
            sha256 = %sha256,
            sinks = ?uploaded_sinks,
            "completed verified SQLite hot backup"
        );

        Ok(BackupRunReport {
            filename,
            size_bytes,
            uncompressed_size_bytes,
            sha256,
            encrypted,
            completed_at: now,
            uploaded_sinks,
            retention_reports,
        })
    }

    /// Spawns the background cron backup scheduler loop attached to `shutdown_rx`.
    #[must_use]
    pub fn spawn_scheduler(
        self: Arc<Self>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            tracing::info!(
                cron = %self.config.cron.expression(),
                retention_days = self.config.retention_days,
                min_keep = self.config.min_keep,
                encrypted = self.cipher.is_some(),
                sinks = ?self.sinks.iter().map(|s| s.label()).collect::<Vec<_>>(),
                "starting automated SQLite backup scheduler"
            );

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }

                let now = Timestamp::now();
                let Some(next_fire) = self.config.cron.next_fire_after(now) else {
                    tracing::error!(
                        cron = %self.config.cron.expression(),
                        "backup cron schedule has no future fire time; stopping scheduler"
                    );
                    break;
                };

                let wait_secs = (next_fire.as_second() - now.as_second()).max(1) as u64;
                tracing::debug!(
                    next_fire = %next_fire,
                    wait_secs,
                    "backup scheduler sleeping until next cron tick"
                );

                let sleep = tokio::time::sleep(Duration::from_secs(wait_secs));
                tokio::pin!(sleep);

                tokio::select! {
                    () = &mut sleep => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                        if let Err(err) = self.run_backup_once().await {
                            tracing::error!(error = %err, "scheduled backup failed");
                        }
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }

            tracing::info!("automated SQLite backup scheduler shut down cleanly");
        })
    }
}
