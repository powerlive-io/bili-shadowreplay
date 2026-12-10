use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::config::Config;
use crate::database::Database;
use crate::recorder_manager::RecorderManager;
#[cfg(feature = "gui")]
use crate::static_server::StaticServer;
use crate::task::TaskManager;
use crate::webhook::poster::WebhookPoster;

use crate::events::EventBus;

#[derive(Clone)]
pub struct State {
    pub mcp_server: Arc<crate::mcp::McpServer>,
    pub(crate) agent_replay: crate::agent::ReplayCache,
    pub db: Arc<Database>,
    pub config: Arc<RwLock<Config>>,
    pub temp_storage: crate::temp_storage::TempStorage,
    pub webhook_poster: WebhookPoster,
    pub recorder_manager: Arc<RecorderManager>,
    pub task_manager: Arc<TaskManager>,
    pub resource_dir: PathBuf,
    #[cfg(feature = "gui")]
    pub static_server: Arc<StaticServer>,
    #[cfg(not(feature = "headless"))]
    pub app_handle: tauri::AppHandle,
    pub events: EventBus,
    #[cfg(feature = "headless")]
    pub readonly: bool,
}

#[cfg(all(test, feature = "headless"))]
pub(crate) async fn test_state(directory: &std::path::Path) -> State {
    use crate::database::credentials::CredentialCipher;
    use crate::webhook::poster::WebhookConfig;

    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for migration in crate::get_migrations() {
        sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
    }
    let events = EventBus::new();
    let db = Arc::new(Database::new(
        pool,
        CredentialCipher::new(&[0; 32]).unwrap(),
        events.clone(),
    ));
    let config = Arc::new(RwLock::new(
        Config::load(
            &directory.join("config.toml"),
            &directory.join("recordings"),
            &directory.join("output"),
        )
        .unwrap(),
    ));
    let task_manager = Arc::new(TaskManager::new());
    let webhook_poster = WebhookPoster::new(WebhookConfig::default()).unwrap();
    let recorder_manager = Arc::new(RecorderManager::new(
        events.clone(),
        db.clone(),
        config.clone(),
        task_manager.clone(),
        directory.to_path_buf(),
        webhook_poster.clone(),
    ));
    State {
        mcp_server: Arc::new(crate::mcp::McpServer::default()),
        agent_replay: Default::default(),
        temp_storage: crate::temp_storage::TempStorage::new().unwrap(),
        db,
        config,
        webhook_poster,
        recorder_manager,
        task_manager,
        events,
        resource_dir: directory.to_path_buf(),
        readonly: false,
    }
}
