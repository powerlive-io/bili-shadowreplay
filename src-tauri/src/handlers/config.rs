#[cfg(feature = "gui")]
use crate::config::LlmProvider;
use crate::config::{Config, LlmConfig, StorageConfig};
#[cfg(feature = "headless")]
use crate::constants::API_PORT;
use crate::danmu2ass::{Danmu2AssOptions, DanmuDisplayArea};
use crate::state::State;
use crate::state_type;
use crate::subtitle_generator::SubtitleGeneratorType;

#[cfg(feature = "gui")]
use tauri::State as TauriState;

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_config(state: state_type!()) -> Result<Config, ()> {
    let storage = state
        .recorder_manager
        .archive_storage()
        .configuration()
        .await
        .map_err(|error| {
            log::error!("Failed to read recording storage configuration: {error}");
        })?;
    let mut config = state.config.read().await.clone();
    config.storage = storage;
    config.transcribe = config.transcribe.redacted();
    config.llm = config.llm.redacted();
    Ok(config)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_storage_initialization_status(
    state: state_type!(),
) -> Result<StorageInitializationStatus, String> {
    // Reading startup state must never wait for the storage configuration gate
    // or perform remote I/O: the UI calls this while S3 is still connecting.
    let error = state
        .db
        .catalog_startup_error
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    Ok(StorageInitializationStatus {
        loading: error.is_none()
            && state
                .db
                .catalog_startup_blocked
                .load(std::sync::atomic::Ordering::Acquire),
        error,
    })
}

#[derive(serde::Serialize)]
pub struct StorageInitializationStatus {
    pub loading: bool,
    pub error: Option<String>,
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_storage_catalog_status(
    state: state_type!(),
    refresh: Option<bool>,
) -> Result<Vec<crate::database::catalog::runtime::Status>, String> {
    // An active recording/transfer may legitimately defer a refresh. Preserve
    // its last status rather than stopping it for a settings-page health check.
    if refresh.unwrap_or(false)
        && !state
            .db
            .catalog_startup_blocked
            .load(std::sync::atomic::Ordering::Acquire)
    {
        if let Err(error) = state
            .recorder_manager
            .archive_storage()
            .refresh_catalogs(false)
            .await
        {
            log::debug!("Storage catalog refresh deferred: {error}");
        }
    }
    state
        .db
        .catalog_status()
        .await
        .map_err(|error| error.to_string())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn sync_storage_catalog(
    state: state_type!(),
    id: String,
) -> Result<Option<crate::database::catalog::import::LegacyImportReport>, String> {
    state
        .recorder_manager
        .archive_storage()
        .sync_catalog(id)
        .await
        .map_err(|error| error.to_string())
}

/// Show the settings in the main window, scrolled to the option `target`.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn request_settings(state: state_type!(), target: Option<String>) -> Result<(), String> {
    state
        .events
        .publish(crate::events::AppEvent::SettingsRequested { target });
    crate::handlers::utils::focus_main_window(&state);
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_mcp_server_status(
    state: state_type!(),
) -> Result<crate::mcp::McpServerStatus, String> {
    Ok(state.mcp_server.status(&state).await)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_mcp_server(
    state: state_type!(),
    enabled: bool,
    port: Option<u16>,
) -> Result<crate::mcp::McpServerStatus, String> {
    #[cfg(feature = "headless")]
    if state.readonly {
        return Err("MCP settings cannot be changed in readonly mode".into());
    }
    #[cfg(feature = "gui")]
    let app_state = state.inner().clone();
    #[cfg(feature = "headless")]
    let app_state = state.clone();
    state.mcp_server.set_enabled(app_state, enabled, port).await
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_llm_config(state: state_type!()) -> Result<LlmConfig, ()> {
    Ok(state.config.read().await.llm.redacted())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_llm_config(
    state: state_type!(),
    provider: String,
    endpoint: Option<String>,
    api_key: Option<String>,
    model: String,
) -> Result<(), String> {
    state
        .config
        .write()
        .await
        .set_llm_config(provider, endpoint, api_key, model)
}

#[cfg(feature = "gui")]
#[derive(serde::Deserialize)]
struct OpenAiModelList {
    #[serde(default)]
    data: Vec<OpenAiModel>,
}

#[cfg(feature = "gui")]
#[derive(serde::Deserialize)]
struct OpenAiModel {
    id: String,
}

#[cfg(feature = "gui")]
#[derive(serde::Deserialize)]
struct OllamaModelList {
    #[serde(default)]
    models: Vec<OllamaModel>,
}

#[cfg(feature = "gui")]
#[derive(serde::Deserialize)]
struct OllamaModel {
    name: String,
}

// Discovery contacts a caller-selected provider; expose it over desktop IPC only.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn list_llm_models(
    state: state_type!(),
    provider: String,
    endpoint: Option<String>,
    api_key: Option<String>,
) -> Result<Vec<String>, String> {
    let config =
        state
            .config
            .read()
            .await
            .llm
            .with_settings(provider, endpoint, api_key, String::new())?;
    let connection = config.connection()?;
    let endpoint = connection.endpoint;
    let client = reqwest::Client::new();
    let mut models: Vec<String> = match connection.provider {
        LlmProvider::Ollama => {
            let response = client
                .get(format!("{endpoint}/api/tags"))
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json::<OllamaModelList>()
                .await
                .map_err(|e| e.to_string())?;
            response
                .models
                .into_iter()
                .map(|model| model.name)
                .collect()
        }
        _ => {
            let response = client
                .get(format!("{endpoint}/models"))
                .bearer_auth(connection.api_key)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json::<OpenAiModelList>()
                .await
                .map_err(|e| e.to_string())?;
            response.data.into_iter().map(|model| model.id).collect()
        }
    };
    models.sort();
    models.dedup();
    Ok(models)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_static_port(_state: state_type!()) -> Result<u16, ()> {
    #[cfg(feature = "headless")]
    {
        Ok(API_PORT)
    }
    #[cfg(not(feature = "headless"))]
    {
        Ok(_state.static_server.port)
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn set_storage_config(
    state: state_type!(),
    storage: StorageConfig,
    expected: StorageConfig,
    credentials: Option<std::collections::HashMap<String, recording_storage::StorageCredentials>>,
) -> Result<StorageConfig, String> {
    state.db.ensure_catalog_startup_complete()?;
    #[cfg(feature = "headless")]
    if state.readonly {
        return Err("只读模式不能修改录制存储设置".into());
    }
    let registry = state.recorder_manager.archive_storage().clone();
    // Retain the configuration gate through catalog detach/attach even if the
    // HTTP client disconnects or the desktop invocation is abandoned.
    tokio::spawn(async move {
        registry
            .replace_configuration_with_credentials(
                storage,
                &expected,
                &credentials.unwrap_or_default(),
            )
            .await
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(all(test, feature = "headless"))]
mod storage_settings_tests {
    use super::*;
    use crate::config::RecordingBackendConfig;
    use crate::state::test_state as fixture;
    use std::sync::Arc;

    #[tokio::test]
    async fn initialization_status_stays_responsive_and_settles_success_or_failure() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        state
            .db
            .catalog_startup_blocked
            .store(true, std::sync::atomic::Ordering::Release);
        // Background initialization can be holding configuration locks during
        // slow I/O; polling its status must still complete immediately.
        let config_guard = state.config.write().await;
        let status = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            get_storage_initialization_status(state.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(status.loading);
        assert!(status.error.is_none());
        assert!(state.db.ensure_catalog_startup_complete().is_err());
        let storage = config_guard.storage.clone();
        let error = set_storage_config(state.clone(), storage.clone(), storage, None)
            .await
            .unwrap_err();
        assert!(error.contains("元数据尚未就绪"));
        let error = state
            .recorder_manager
            .add_recorder_with_selection(
                &recorder::account::Account::default(),
                recorder::platforms::PlatformType::Rtmp,
                "startup",
                "",
                true,
                Some(None),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("元数据尚未就绪"));
        let error = crate::handlers::storage_transfer::start_storage_transfer(
            state.clone(),
            "default".into(),
            "other".into(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("元数据尚未就绪"));

        *state.db.catalog_startup_error.write().unwrap() = Some("catalog failed".into());
        let status = get_storage_initialization_status(state.clone())
            .await
            .unwrap();
        assert!(
            !status.loading,
            "a fatal startup error must end the spinner"
        );
        assert_eq!(status.error.as_deref(), Some("catalog failed"));
        assert!(state
            .db
            .catalog_startup_blocked
            .load(std::sync::atomic::Ordering::Acquire));

        *state.db.catalog_startup_error.write().unwrap() = None;
        state
            .db
            .catalog_startup_blocked
            .store(false, std::sync::atomic::Ordering::Release);
        let status = get_storage_initialization_status(state.clone())
            .await
            .unwrap();
        assert!(!status.loading);
        assert!(status.error.is_none());
        assert!(state.db.ensure_catalog_startup_complete().is_ok());
    }

    #[tokio::test]
    async fn archive_list_skips_webdav_reads_unless_calendar_requests_timing() {
        use crate::handlers::recorder::get_archives;
        use recorder::platforms::PlatformType;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let reads = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new().fallback({
            let reads = reads.clone();
            move |uri: axum::http::Uri| {
                assert!(uri.path().ends_with("/playlist.m3u8"));
                reads.fetch_add(1, Ordering::Relaxed);
                async { "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PROGRAM-DATE-TIME:2026-01-01T12:00:00Z\n#EXTINF:4,\n0.ts\n#EXT-X-ENDLIST\n" }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/dav/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let storage = state.recorder_manager.archive_storage();
        let current = storage.configuration().await.unwrap();
        let mut next = current.clone();
        next.backends.insert(
            "dav".into(),
            RecordingBackendConfig {
                kind: "webdav".into(),
                root: String::new(),
                s3: None,
                webdav: Some(recording_storage::WebDavConfig {
                    endpoint,
                    prefix: String::new(),
                }),
            },
        );
        storage
            .replace_configuration_with_credentials(
                next,
                &current,
                &std::collections::HashMap::from([(
                    "dav".into(),
                    recording_storage::WebDavCredentials {
                        username: "test".into(),
                        password: "test".into(),
                    }
                    .into(),
                )]),
            )
            .await
            .unwrap();
        for i in 0..100 {
            let live = i.to_string();
            state
                .db
                .bind_recording_storage("bilibili", "room", &live, "dav")
                .await
                .unwrap();
            state
                .db
                .add_record(
                    PlatformType::BiliBili,
                    "parent",
                    &live,
                    "room",
                    "title",
                    None,
                )
                .await
                .unwrap();
        }

        for timing in [None, Some(false)] {
            let rows = get_archives(state.clone(), "".into(), 0, 100, None, timing)
                .await
                .unwrap();
            assert_eq!(rows.len(), 100);
            assert!(rows.iter().all(|row| row.record.storage_available
                && row.recording_started_at.is_none()
                && row.recording_ended_at.is_none()));
            assert_eq!(reads.load(Ordering::Relaxed), 0);
        }
        let rows = get_archives(
            state,
            "room".into(),
            0,
            1,
            Some("bilibili".into()),
            Some(true),
        )
        .await
        .unwrap();
        assert_eq!(
            rows[0].recording_ended_at.unwrap() - rows[0].recording_started_at.unwrap(),
            4000
        );
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        server.abort();
    }

    #[tokio::test]
    #[ignore = "requires RustFS and explicit S3_TEST_* credentials for the test harness"]
    async fn live_s3_settings_save_and_reload() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let initial = get_config(state.clone()).await.unwrap().storage;
        let mut next = initial.clone();
        next.backends.insert(
            "rustfs".into(),
            RecordingBackendConfig {
                webdav: None,
                kind: "s3".into(),
                root: String::new(),
                s3: Some(recording_storage::S3Config {
                    endpoint: std::env::var("S3_TEST_ENDPOINT").expect("set S3_TEST_ENDPOINT"),
                    bucket: std::env::var("S3_TEST_BUCKET").expect("set S3_TEST_BUCKET"),
                    region: "us-east-1".into(),
                    prefix: format!("settings-test-{}", uuid::Uuid::new_v4()),
                    path_style: true,
                }),
            },
        );
        next.default_backend = "rustfs".into();
        let credentials = recording_storage::S3Credentials {
            access_key_id: std::env::var("S3_TEST_ACCESS_KEY_ID")
                .expect("set S3_TEST_ACCESS_KEY_ID"),
            secret_access_key: std::env::var("S3_TEST_SECRET_ACCESS_KEY")
                .expect("set S3_TEST_SECRET_ACCESS_KEY"),
            session_token: String::new(),
        };
        let response = set_storage_config(
            state.clone(),
            next,
            initial,
            Some(std::collections::HashMap::from([(
                "rustfs".into(),
                credentials.clone().into(),
            )])),
        )
        .await
        .unwrap();
        let public = serde_json::to_string(&get_config(state.clone()).await.unwrap()).unwrap();
        assert!(!public.contains(&credentials.secret_access_key));
        assert!(!public.contains(&credentials.access_key_id));
        assert!(
            !std::fs::read_to_string(directory.path().join("config.toml"))
                .unwrap()
                .contains(&credentials.secret_access_key)
        );
        assert!(response.credential_revisions.contains_key("rustfs"));
        let store = state
            .recorder_manager
            .archive_storage()
            .selected_store(None)
            .await
            .unwrap();
        let recording = store.recording("bilibili", "test", "live").unwrap();
        recording.prepare().await.unwrap();
        recording.write("segment.ts", b"0123456789").await.unwrap();
        recording
            .open_log("events.jsonl")
            .await
            .unwrap()
            .append(b"first\n")
            .await
            .unwrap();
        // Resolve through a fresh registry, whose only credential source is the DB.
        let reopened =
            crate::archive_storage::ArchiveStorage::new(state.db.clone(), state.config.clone());
        let restored = reopened
            .recording("bilibili", "test", "live")
            .await
            .unwrap();
        assert_eq!(
            restored.read_range("segment.ts", 3..7).await.unwrap(),
            b"3456"
        );
        assert_eq!(restored.read_log("events.jsonl").await.unwrap(), b"first\n");
        restored.remove_all().await.unwrap();
        assert!(restored.list("", None, 10).await.unwrap().keys.is_empty());
    }

    #[tokio::test]
    async fn storage_transfer_readonly_and_cancellation_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let mut readonly = state.clone();
        readonly.readonly = true;
        assert!(crate::handlers::storage_transfer::start_storage_transfer(
            readonly,
            "default".into(),
            "archive".into()
        )
        .await
        .is_err());
        assert!(state.db.get_tasks().await.unwrap().is_empty());
        let task = crate::handlers::storage_transfer::start_storage_transfer(
            state.clone(),
            "default".into(),
            "archive".into(),
        )
        .await
        .unwrap();
        assert_eq!(task.task_type, "storage_transfer");
        let metadata: serde_json::Value = serde_json::from_str(&task.metadata).unwrap();
        assert_eq!(metadata["source_backend_id"], "default");
        assert!(
            crate::handlers::video::cancel(state.clone(), task.id.clone())
                .await
                .is_err()
        );
        assert_eq!(state.db.get_task(&task.id).await.unwrap().status, "pending");
        assert!(crate::handlers::storage_transfer::start_storage_transfer(
            state.clone(),
            "default".into(),
            "archive".into()
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn storage_settings_save_without_redirecting_old_archives_or_output() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let old = state
            .recorder_manager
            .recording_storage(recorder::platforms::PlatformType::BiliBili, "room", "old")
            .await
            .unwrap();
        old.write("playlist.m3u8", b"old archive").await.unwrap();
        let output = state.config.read().await.output.clone();
        let mut storage = state.config.read().await.storage.clone();
        storage.backends.insert(
            "archive".into(),
            RecordingBackendConfig {
                kind: "local".into(),
                s3: None,
                webdav: None,
                root: directory
                    .path()
                    .join("archive")
                    .to_string_lossy()
                    .into_owned(),
            },
        );
        storage.default_backend = "archive".into();
        assert_eq!(
            set_storage_config(
                state.clone(),
                storage.clone(),
                get_config(state.clone()).await.unwrap().storage,
                None,
            )
            .await
            .unwrap(),
            storage
        );
        let reloaded = Config::load(
            &directory.path().join("config.toml"),
            directory.path(),
            directory.path(),
        )
        .unwrap();
        assert_ne!(reloaded.storage, storage);
        assert_eq!(get_config(state.clone()).await.unwrap().storage, storage);
        assert_eq!(reloaded.output, output);
        assert_eq!(
            state
                .recorder_manager
                .recording_storage(recorder::platforms::PlatformType::BiliBili, "room", "old",)
                .await
                .unwrap()
                .read("playlist.m3u8")
                .await
                .unwrap(),
            b"old archive"
        );
        let selected = state
            .recorder_manager
            .archive_storage()
            .selected_store(None)
            .await
            .unwrap();
        assert_eq!(selected.identity(), Some("archive"));
    }

    #[tokio::test]
    async fn readonly_invalid_and_failed_saves_leave_storage_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let initial = state.config.read().await.storage.clone();
        let mut invalid = initial.clone();
        invalid.backends.get_mut("default").unwrap().root = "another-root".into();
        assert!(
            set_storage_config(state.clone(), invalid, initial.clone(), None)
                .await
                .is_err()
        );
        let mut readonly = state.clone();
        readonly.readonly = true;
        assert!(
            set_storage_config(readonly, initial.clone(), initial.clone(), None)
                .await
                .is_err()
        );
        let mut proposed = initial.clone();
        proposed.backends.insert(
            "new".into(),
            RecordingBackendConfig {
                kind: "local".into(),
                s3: None,
                webdav: None,
                root: directory.path().join("new").to_string_lossy().into_owned(),
            },
        );
        state.config.write().await.config_path = directory.path().to_string_lossy().into_owned();
        // Unrelated TOML write failures do not block DB-owned storage changes.
        set_storage_config(
            state.clone(),
            proposed.clone(),
            get_config(state.clone()).await.unwrap().storage,
            None,
        )
        .await
        .unwrap();
        assert_eq!(state.db.storage_config().await.unwrap(), proposed);
    }

    #[tokio::test]
    async fn stale_storage_snapshot_cannot_overwrite_newer_settings() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let original = get_config(state.clone()).await.unwrap().storage;
        let mut changed = original.clone();
        changed.backends.insert(
            "second".into(),
            RecordingBackendConfig {
                kind: "local".into(),
                s3: None,
                webdav: None,
                root: directory
                    .path()
                    .join("second")
                    .to_string_lossy()
                    .into_owned(),
            },
        );
        set_storage_config(state.clone(), changed.clone(), original.clone(), None)
            .await
            .unwrap();
        let error = set_storage_config(state.clone(), original.clone(), original, None)
            .await
            .unwrap_err();
        assert!(error.contains("configuration changed"));
        assert_eq!(get_config(state).await.unwrap().storage, changed);
    }

    #[tokio::test]
    async fn recorder_choice_is_persisted_on_the_row_and_can_return_to_inheritance() {
        let directory = tempfile::tempdir().unwrap();
        let state = fixture(directory.path()).await;
        let mut storage = state.config.read().await.storage.clone();
        storage.backends.insert(
            "archive".into(),
            RecordingBackendConfig {
                kind: "local".into(),
                s3: None,
                webdav: None,
                root: directory
                    .path()
                    .join("archive")
                    .to_string_lossy()
                    .into_owned(),
            },
        );
        set_storage_config(
            state.clone(),
            storage,
            get_config(state.clone()).await.unwrap().storage,
            None,
        )
        .await
        .unwrap();
        state
            .db
            .add_recorder_with_storage(
                recorder::platforms::PlatformType::BiliBili,
                "room",
                "",
                None,
            )
            .await
            .unwrap();
        let row = crate::handlers::recorder::set_recorder_storage(
            state.clone(),
            "bilibili".into(),
            "room".into(),
            Some("archive".into()),
        )
        .await
        .unwrap();
        assert_eq!(row.storage_backend_id.as_deref(), Some("archive"));
        assert_eq!(
            state
                .recorder_manager
                .archive_storage()
                .recorder_store("bilibili", "room")
                .await
                .unwrap()
                .identity(),
            Some("archive")
        );
        let row = crate::handlers::recorder::set_recorder_storage(
            state.clone(),
            "bilibili".into(),
            "room".into(),
            None,
        )
        .await
        .unwrap();
        assert!(row.storage_backend_id.is_none());
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
#[allow(dead_code)]
pub async fn set_output_path(state: state_type!(), output_path: String) -> Result<(), String> {
    #[cfg(feature = "gui")]
    let state = state.inner().clone();
    // Once publication starts, request cancellation must not drop staged files
    // after a database commit or leave output configuration half switched.
    tokio::spawn(set_output_path_inner(state, output_path))
        .await
        .map_err(|error| error.to_string())?
}

async fn set_output_path_inner(state: State, output_path: String) -> Result<(), String> {
    let _change = crate::material::output_change().await;
    // Read the old path and release the lock immediately: holding the write
    // lock across the migration would block every config reader for its whole
    // duration.
    let old_output_path = state.config.read().await.output.clone();
    log::info!("Try to set output path: {old_output_path} -> {output_path}");
    if old_output_path == output_path {
        return Ok(());
    }

    let old_output_path_obj = std::path::Path::new(&old_output_path);
    let new_output_path_obj = std::path::Path::new(&output_path);
    // check if new output path is under old output path
    if new_output_path_obj.starts_with(old_output_path_obj) {
        log::error!("New output path is under old output path: {old_output_path} -> {output_path}");
        return Err("New output path cannot be under old output path".to_string());
    }
    // An alias must not turn a retry into deleting the published files.
    tokio::fs::create_dir_all(new_output_path_obj)
        .await
        .map_err(|error| error.to_string())?;
    let new_root = tokio::fs::canonicalize(new_output_path_obj)
        .await
        .map_err(|error| error.to_string())?;
    match tokio::fs::canonicalize(old_output_path_obj).await {
        Ok(old_root) if old_root == new_root => return Ok(()),
        Ok(old_root) if new_root.starts_with(&old_root) || old_root.starts_with(&new_root) => {
            return Err("新旧素材目录不能互相包含".into());
        }
        Ok(_) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.to_string()),
    }

    state
        .db
        .new_message(
            "切片目录切换",
            "切片正在迁移中，根据数据量情况可能花费较长时间",
        )
        .await?;

    let sources = crate::handlers::upload::source::prepare_relocation(
        &state.db,
        old_output_path_obj,
        new_output_path_obj,
    )
    .await?;
    let mut pending = match crate::handlers::migrate::prepare_output(
        &state.db,
        &sources.covers,
        old_output_path_obj,
        new_output_path_obj,
    )
    .await
    {
        Ok(pending) => pending,
        Err(e) => {
            log::error!("Output migration failed: {e}");
            state
                .db
                .new_message("切片目录切换", &format!("切片迁移失败：{e}"))
                .await?;
            return Err(e);
        }
    };

    let publication = async {
        // Copies are complete before taking the config lock. Publish config
        // and DB paths without exposing a half-switched view to readers.
        let mut config = state.config.write().await;
        let mut next = config.clone();
        next.output = output_path.clone();
        next.try_save()?;
        let previous = match sources.commit(&state.db).await {
            Ok(previous) => previous,
            Err(error) => {
                if let Err(restore) = config.try_save() {
                    // The settings file may now point at the new directory.
                    // Both versions must remain readable.
                    pending.preserve_copies();
                    return Err(format!("{error}; 恢复原目录配置失败: {restore}"));
                }
                return Err(error);
            }
        };
        *config = next;
        Ok::<_, String>(previous)
    }
    .await;
    let published = publication.is_ok();
    let moved = tokio::task::spawn_blocking(move || pending.finish(published))
        .await
        .map_err(|error| error.to_string())?;
    let sources = publication?;
    log::info!("Output migration done: {moved} entries published");
    for (previous, next) in sources {
        if let Err(error) = crate::handlers::upload::source::cleanup_relocated_source(
            &state.db,
            old_output_path_obj,
            &previous,
            &next,
        )
        .await
        {
            log::warn!("清理迁移投稿源文件失败: {error}");
        }
    }
    if let Err(error) = state.db.new_message("切片目录切换", "切片切换完成").await {
        log::warn!("保存切片目录切换完成消息失败: {error}");
    }

    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_notify(
    state: state_type!(),
    live_start_notify: bool,
    live_end_notify: bool,
    clip_notify: bool,
    post_notify: bool,
) -> Result<(), ()> {
    let mut config = state.config.write().await;
    config.live_start_notify = live_start_notify;
    config.live_end_notify = live_end_notify;
    config.clip_notify = clip_notify;
    config.post_notify = post_notify;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_whisper_model(state: state_type!(), whisper_model: String) -> Result<(), ()> {
    let mut config = state.config.write().await;
    config.whisper_model = whisper_model;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_subtitle_setting(state: state_type!(), auto_subtitle: bool) -> Result<(), ()> {
    let mut config = state.config.write().await;
    config.auto_subtitle = auto_subtitle;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_clip_name_format(
    state: state_type!(),
    clip_name_format: String,
) -> Result<(), ()> {
    let mut config = state.config.write().await;
    config.clip_name_format = clip_name_format;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_whisper_prompt(state: state_type!(), whisper_prompt: String) -> Result<(), ()> {
    let mut config = state.config.write().await;
    config.whisper_prompt = whisper_prompt;
    config.save();
    Ok(())
}

/// Save one PowerLive dictionary and return it as stored, not the merged list.
/// Omit both scope keys for global, or supply both for a room.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_powerlive_hotwords(
    state: state_type!(),
    hotwords: Vec<String>,
    platform: Option<String>,
    room_id: Option<String>,
) -> Result<Vec<String>, String> {
    let mut config = state.config.write().await;
    let hotwords =
        config.set_powerlive_hotwords(hotwords, platform.as_deref(), room_id.as_deref())?;
    config.try_save()?;
    Ok(hotwords)
}

/// Save the PowerLive subtitle line length and return it as stored.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_powerlive_sentence_max_length(
    state: state_type!(),
    sentence_max_length: u32,
) -> Result<u32, String> {
    let length =
        crate::subtitle_generator::powerlive::clamp_sentence_max_length(sentence_max_length);
    let mut config = state.config.write().await;
    config.powerlive_sentence_max_length = length;
    config.try_save()?;
    Ok(length)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_subtitle_generator_type(
    state: state_type!(),
    subtitle_generator_type: String,
) -> Result<(), String> {
    let generator_type = SubtitleGeneratorType::parse(&subtitle_generator_type)?;
    if generator_type.is_powerlive() {
        crate::powerlive::require_login(&state.db).await?;
    }
    log::info!(
        "Updating subtitle generator type to {}",
        generator_type.as_str()
    );
    let mut config = state.config.write().await;
    let mut next = config.clone();
    next.subtitle_generator_type = generator_type.as_str().to_string();
    next.try_save()?;
    *config = next;
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_transcribe_credentials(
    state: state_type!(),
    credentials: crate::config::TranscribeCredentials,
) -> Result<(), String> {
    let mut config = state.config.write().await;
    let mut next = config.clone();
    next.transcribe.update(credentials)?;
    next.try_save()?;
    *config = next;
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_openai_api_key(state: state_type!(), openai_api_key: String) -> Result<(), ()> {
    log::info!("Updating openai api key");
    let mut config = state.config.write().await;
    config.openai_api_key = openai_api_key;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_openai_api_endpoint(
    state: state_type!(),
    openai_api_endpoint: String,
) -> Result<(), ()> {
    log::info!("Updating openai api endpoint to {openai_api_endpoint}");
    let mut config = state.config.write().await;
    config.openai_api_endpoint = openai_api_endpoint;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_auto_generate(
    state: state_type!(),
    enabled: bool,
    encode_danmu: bool,
    render_settings: Option<crate::project::RenderSettings>,
) -> Result<(), String> {
    let mut config = state.config.write().await;
    let mut next = config.clone();
    next.auto_generate.enabled = enabled;
    next.auto_generate.encode_danmu = encode_danmu;
    if let Some(settings) = render_settings {
        next.auto_generate.render_settings = settings;
    }
    next.auto_generate.render_settings.validate()?;
    // Persist first so validation or I/O errors cannot partially change the
    // running configuration. Omitted settings retain the latest saved value.
    next.try_save()?;
    *config = next;
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_stream_ipv4_only(state: state_type!(), enabled: bool) -> Result<(), String> {
    state.config.write().await.set_stream_ipv4_only(enabled)?;
    log::info!("IPv4-only stream downloads: {enabled}");
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_status_check_interval(
    state: state_type!(),
    interval: u64,
) -> Result<(), String> {
    let mut config = state.config.write().await;
    config.set_status_check_interval(interval)?;
    log::info!(
        "Status check interval set to {} seconds",
        config.status_check_interval
    );
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_whisper_language(
    state: state_type!(),
    whisper_language: String,
) -> Result<(), ()> {
    log::info!("Updating whisper language to {whisper_language}");
    state
        .config
        .write()
        .await
        .set_whisper_language(&whisper_language);
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_webhook_url(state: state_type!(), webhook_url: String) -> Result<(), ()> {
    log::info!("Updating webhook url to {webhook_url}");
    let _ = state
        .webhook_poster
        .update_config(crate::webhook::poster::WebhookConfig {
            url: webhook_url.clone(),
            ..Default::default()
        })
        .await;
    let mut config = state.config.write().await;
    config.webhook_url = webhook_url;
    config.save();
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_danmu_ass_options(
    state: state_type!(),
    font_size: f64,
    opacity: f64,
    display_area: Option<DanmuDisplayArea>,
) -> Result<(), String> {
    log::info!("Updating danmu ass options");
    let mut config = state.config.write().await;
    let options = Danmu2AssOptions {
        font_size,
        opacity,
        display_area: display_area.unwrap_or(config.danmu_ass_options.display_area),
    };
    config.set_danmu_ass_options(options)
}
