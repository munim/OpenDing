//! Atomic local filesystem backup sink with `0o600` permissions and newest-first listing.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use jiff::Timestamp;
use uuid::Uuid;

use crate::backup::sqlite_hot::{TempFileGuard, set_mode_0600};
use crate::backup::{
    BackupError, BackupObject, BackupResult, BackupSink, is_backup_filename,
    parse_backup_filename_timestamp, validate_backup_key,
};

/// Local directory backup sink writing artifacts atomically via temp file + `rename` with `0o600` mode.
#[derive(Debug, Clone)]
pub struct LocalBackupSink {
    dir: PathBuf,
}

impl LocalBackupSink {
    /// Creates a new [`LocalBackupSink`] targeting `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Returns the configured backup directory path.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns the full filesystem path for a validated backup key.
    pub fn object_path(&self, key: &str) -> BackupResult<PathBuf> {
        validate_backup_key(key)?;
        Ok(self.dir.join(key))
    }

    /// Reads the raw bytes of a stored backup artifact by key.
    pub fn read_bytes(&self, key: &str) -> BackupResult<Vec<u8>> {
        let path = self.object_path(key)?;
        fs::read(&path).map_err(|source| BackupError::Io { path, source })
    }

    fn put_sync(&self, filename: &str, data: &[u8]) -> BackupResult<BackupObject> {
        validate_backup_key(filename)?;
        fs::create_dir_all(&self.dir).map_err(|source| BackupError::Io {
            path: self.dir.clone(),
            source,
        })?;

        let tmp_path = self.dir.join(format!(".tmp-{}-{filename}", Uuid::new_v4()));
        let mut guard = TempFileGuard::new(tmp_path);

        let mut file = File::create(guard.path()).map_err(|source| BackupError::Io {
            path: guard.path().to_path_buf(),
            source,
        })?;
        set_mode_0600(guard.path())?;
        file.write_all(data).map_err(|source| BackupError::Io {
            path: guard.path().to_path_buf(),
            source,
        })?;
        file.sync_all().map_err(|source| BackupError::Io {
            path: guard.path().to_path_buf(),
            source,
        })?;
        drop(file);

        let final_path = self.dir.join(filename);
        fs::rename(guard.path(), &final_path).map_err(|source| BackupError::Io {
            path: final_path.clone(),
            source,
        })?;
        guard.disarm();
        set_mode_0600(&final_path)?;

        let created_at = parse_backup_filename_timestamp(filename).unwrap_or_else(Timestamp::now);

        Ok(BackupObject {
            key: filename.to_string(),
            size_bytes: data.len() as u64,
            created_at,
        })
    }

    fn list_sync(&self) -> BackupResult<Vec<BackupObject>> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }

        let entries = fs::read_dir(&self.dir).map_err(|source| BackupError::Io {
            path: self.dir.clone(),
            source,
        })?;

        let mut backups = Vec::new();
        for entry_res in entries {
            let entry = entry_res.map_err(|source| BackupError::Io {
                path: self.dir.clone(),
                source,
            })?;
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') || !is_backup_filename(&name) {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(m) if m.is_file() => m,
                Ok(_) => continue,
                Err(source) => return Err(BackupError::Io { path, source }),
            };

            let created_at = parse_backup_filename_timestamp(&name)
                .or_else(|| {
                    metadata
                        .modified()
                        .ok()
                        .and_then(|st| Timestamp::try_from(st).ok())
                })
                .unwrap_or(Timestamp::UNIX_EPOCH);

            backups.push(BackupObject {
                key: name,
                size_bytes: metadata.len(),
                created_at,
            });
        }

        backups.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.key.cmp(&a.key))
        });
        Ok(backups)
    }

    fn delete_sync(&self, key: &str) -> BackupResult<()> {
        let path = self.object_path(key)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(BackupError::Io { path, source }),
        }
    }
}

#[async_trait]
impl BackupSink for LocalBackupSink {
    fn label(&self) -> String {
        format!("local:{}", self.dir.display())
    }

    async fn put(&self, filename: &str, data: &[u8]) -> BackupResult<BackupObject> {
        let sink = self.clone();
        let filename = filename.to_string();
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || sink.put_sync(&filename, &data))
            .await
            .map_err(|err| BackupError::Io {
                path: self.dir.clone(),
                source: std::io::Error::other(err.to_string()),
            })?
    }

    async fn list(&self) -> BackupResult<Vec<BackupObject>> {
        let sink = self.clone();
        tokio::task::spawn_blocking(move || sink.list_sync())
            .await
            .map_err(|err| BackupError::Io {
                path: self.dir.clone(),
                source: std::io::Error::other(err.to_string()),
            })?
    }

    async fn delete(&self, key: &str) -> BackupResult<()> {
        let sink = self.clone();
        let key = key.to_string();
        tokio::task::spawn_blocking(move || sink.delete_sync(&key))
            .await
            .map_err(|err| BackupError::Io {
                path: self.dir.clone(),
                source: std::io::Error::other(err.to_string()),
            })?
    }
}
