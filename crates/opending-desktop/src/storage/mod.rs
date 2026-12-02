//! Local desktop persistence layer: SQLite WAL [`SqliteStorage`] and OS [`CredentialStore`].

pub mod credentials;
pub mod sqlite;

pub use credentials::{
    CredentialError, CredentialStore, DEFAULT_SERVICE_NAME, EncryptedFileCredentialStore,
    KeyringCredentialStore, MemoryCredentialStore, SYNC_TOKEN_ACCOUNT, default_credentials_path,
};
pub use sqlite::{
    ClientViewKind, ClientViewQuery, DispatchResult, EntityDeltas, EntityKey, EntityRecord,
    HeadingTrashLinkRecord, ImportSummary, OrderContextRecord, OutboxEntry, OutboxStatus,
    QuickEntryParsed, RejectedOpError, RemoteApplySummary, SqliteStorage, SqliteTransaction,
    SyncMeta, UserPlanKey, ViewCounts, ViewSnapshot, default_db_path,
};
