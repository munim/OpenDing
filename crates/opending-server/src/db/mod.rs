//! Server storage layer: repository traits, SQLite WAL adapter, optional PostgreSQL adapter.

mod codec;
pub mod error;
pub mod models;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod repository;
pub mod sqlite;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::config::{DatabaseBackend, ServerConfig};
pub use error::{DbError, DbResult};
pub use models::{
    AppendSyncOpResult, CalendarFeed, CalendarFeedDirection, CompactionWatermark, EmailInbox,
    FieldClock, NewSyncOp, OidcIdentity, PersonalAccessToken, ShareInvite, SyncOpRecord,
    SyncOpStatus, TaggedItemType, TaskSearchHit, User, UserRole, UserSession, Webhook,
    WebhookDelivery, WebhookDeliveryStatus,
};
#[cfg(feature = "postgres")]
pub use postgres::PostgresRepository;
pub use repository::{IntegrationRepo, Repository, ShareRepo, SyncOpRepo, UserRepo, WorkspaceRepo};
pub use sqlite::SqliteRepository;

/// Connects to the configured storage backend (SQLite WAL or PostgreSQL) and applies migrations.
pub async fn connect_repository(config: &ServerConfig) -> DbResult<Arc<dyn Repository>> {
    match config.database_backend {
        DatabaseBackend::Sqlite => {
            let repo =
                SqliteRepository::connect(&config.database_url, config.sqlite_reader_connections)
                    .await?;
            Ok(Arc::new(repo))
        }
        DatabaseBackend::Postgres => {
            #[cfg(feature = "postgres")]
            {
                let repo = PostgresRepository::connect(
                    &config.database_url,
                    config.postgres_max_connections,
                )
                .await?;
                Ok(Arc::new(repo))
            }
            #[cfg(not(feature = "postgres"))]
            {
                Err(DbError::Connection(
                    "PostgreSQL URL configured, but opending-server was built without the 'postgres' feature"
                        .to_string(),
                ))
            }
        }
    }
}
