use crate::events::{AppEvent, DataChange, EventBus};
use sqlx::SqlitePool;
use thiserror::Error;

pub mod account;
pub mod audio;
pub mod bilibili_user;
pub mod catalog;
#[cfg_attr(
    not(feature = "credential-encryption"),
    path = "credentials_plaintext.rs"
)]
pub mod credentials;
pub mod message;
pub mod project;
pub mod record;
pub mod recorder;
pub mod storage;
pub mod storage_transfer;
pub mod summary;
pub mod task;
pub mod upload;
pub mod video;

pub struct Database {
    pool: SqlitePool,
    credentials: credentials::CredentialCipher,
    events: EventBus,
    storage_initialized: tokio::sync::OnceCell<()>,
    pub(crate) catalogs: tokio::sync::OnceCell<std::sync::Arc<catalog::runtime::CatalogRuntime>>,
    pub(crate) catalog_startup_blocked: std::sync::atomic::AtomicBool,
    pub(crate) catalog_startup_error: std::sync::RwLock<Option<String>>,
    pub(crate) startup_preview: catalog::preview::StartupPreview,
}

#[derive(Error, Debug)]
pub enum DatabaseError {
    #[error("Entry insert failed")]
    Insert,
    #[error("Entry not found")]
    NotFound,
    #[error("任务尚未结束，无法删除；请先取消任务或等待完成")]
    TaskNotFinished,
    #[error("Cookies are invalid")]
    InvalidCookies,
    #[error("Number exceed i64 range")]
    NumberExceedI64Range,
    #[error("Credential storage error: {0}")]
    Credentials(#[from] std::io::Error),
    #[error("Database contains encrypted credentials; enable the credential-encryption feature")]
    EncryptionRequired,
    #[error("Recording is already bound to a different storage ID")]
    StorageBindingConflict,
    #[error("Recording was deleted and cannot be resumed")]
    RecordingDeleted,
    #[error("Storage ID {0} is reserved (removed or assigned to another backend); use a new ID")]
    StorageBackendConflict(String),
    #[error("Invalid storage configuration: {0}")]
    InvalidStorageConfig(String),
    #[error("Recording catalog error: {0}")]
    Catalog(String),
    #[error("DB error: {0}")]
    DB(#[from] sqlx::Error),
    #[error("SQL is incorret: {sql}")]
    Sql { sql: String },
}

impl From<DatabaseError> for String {
    fn from(err: DatabaseError) -> Self {
        err.to_string()
    }
}

#[cfg(test)]
mod event_tests;

/// An in-memory database with every embedded migration applied.
#[cfg(test)]
pub(crate) async fn memory_pool() -> SqlitePool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for migration in crate::get_migrations() {
        sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
    }
    pool
}

impl Database {
    /// Each startup path clears the gate only after its catalogs are ready.
    pub(crate) async fn recover_on_startup(&self) -> Result<(), DatabaseError> {
        self.catalog_startup_blocked
            .store(true, std::sync::atomic::Ordering::Release);
        self.migrate_account_credentials().await?;
        self.finish_pending_tasks().await?;
        self.fail_interrupted_uploads().await?;
        self.finish_pending_record_summaries().await
    }

    /// The desktop accepts commands while legacy scans/cutover are running.
    /// Keep user changes from starting a producer or changing its source then.
    pub fn ensure_catalog_startup_complete(&self) -> Result<(), DatabaseError> {
        if self
            .catalog_startup_blocked
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(DatabaseError::Catalog(
                "存储元数据尚未就绪，请稍后重试".into(),
            ));
        }
        Ok(())
    }

    pub fn notify_change(&self, change: DataChange) {
        self.events.publish(AppEvent::DataChanged(change));
    }

    pub fn notify_coalesced_change(&self, change: DataChange) {
        self.events.publish_coalesced_change(change);
    }

    pub fn new(
        pool: SqlitePool,
        credentials: credentials::CredentialCipher,
        events: EventBus,
    ) -> Database {
        Database {
            pool,
            credentials,
            events,
            storage_initialized: tokio::sync::OnceCell::new(),
            catalogs: tokio::sync::OnceCell::new(),
            catalog_startup_blocked: std::sync::atomic::AtomicBool::new(false),
            catalog_startup_error: std::sync::RwLock::new(None),
            startup_preview: Default::default(),
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    async fn database() -> Database {
        Database::new(
            memory_pool().await,
            credentials::CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        )
    }

    #[tokio::test]
    async fn interrupted_summary_and_task_fail_without_unblocking_catalogs() {
        let db = database().await;
        let task = db.generate_task("summary", "", "{}").await.unwrap();
        db.start_record_summary("bilibili", "1", "2", &task.id, false)
            .await
            .unwrap();

        db.recover_on_startup().await.unwrap();

        assert!(db.ensure_catalog_startup_complete().is_err());
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "failed");
        let summary = db.get_record_summary("bilibili", "1", "2").await.unwrap();
        assert_eq!(summary.unwrap().status, "failed");
    }

    #[tokio::test]
    async fn recovery_propagates_errors_and_keeps_catalogs_blocked() {
        let db = database().await;
        db.ensure_catalog_startup_complete().unwrap();
        db.pool.close().await;

        assert!(matches!(
            db.recover_on_startup().await,
            Err(DatabaseError::DB(sqlx::Error::PoolClosed))
        ));
        assert!(db.ensure_catalog_startup_complete().is_err());
    }
}
