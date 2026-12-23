use std::fmt::{self, Display};

use crate::{
    agent::{agent_chat, AgentRequest, AgentResponse},
    config::{Config, LlmConfig, StorageConfig},
    danmu2ass::DanmuDisplayArea,
    database::{
        audio::AudioRow,
        message::MessageRow,
        record::RecordRow,
        recorder::RecorderRow,
        summary::{RecordSummaryRow, RecordSummaryStatusRow},
        task::TaskRow,
        video::VideoRow,
    },
    feedback::{submit_feedback, FeedbackReceipt},
    handlers::{
        account::{
            add_account, get_account_count, get_accounts, get_qr, get_qr_status, remove_account,
        },
        audio::{
            delete_audio_file, get_audio_files, get_audio_peaks, get_audio_usage,
            import_audio_file, rename_audio_file,
        },
        config::{
            get_config, get_llm_config, get_mcp_server_status, get_static_port, request_settings,
            set_storage_config, update_auto_generate, update_clip_name_format,
            update_danmu_ass_options, update_llm_config, update_mcp_server, update_notify,
            update_openai_api_endpoint, update_openai_api_key, update_powerlive_hotwords,
            update_powerlive_sentence_max_length, update_status_check_interval,
            update_stream_ipv4_only, update_subtitle_generator_type, update_subtitle_setting,
            update_webhook_url, update_whisper_language, update_whisper_model,
            update_whisper_prompt,
        },
        // The AI cover suggestion must be reachable over HTTP too: the
        // web/Docker client invokes commands as `POST /api/<command>` instead
        // of the Tauri command table.
        cover_ai::{suggest_upload_cover, CoverSuggestion},
        message::{delete_message, get_messages, read_message},
        project::{
            create_project, delete_project, export_project, generate_materials, get_material_danmu,
            get_material_peaks, get_material_usage, get_media_list_item, get_project,
            get_project_frame_rate, get_projects, update_project_info,
            update_project_output_settings, update_project_timeline, ExportStarted,
            GeneratedMaterials, MediaKind, MediaListItem, OverlayImage, ProjectBrief,
            ProjectFrameRate, ProjectView,
        },
        recorder::{
            add_recorder, delete_archive, delete_archives, export_danmu, fetch_hls,
            generate_archive_subtitle, generate_whole_clip, get_archive, get_archive_disk_usage,
            get_archive_subtitle, get_archives, get_archives_by_parent_id, get_danmu_record,
            get_recent_record, get_recorder_list, get_recorder_status, get_room_info,
            get_today_record_count, get_total_length, remove_recorder, send_danmaku, set_enable,
            set_recorder_storage, ExportDanmuOptions,
        },
        sticker::{add_cover_sticker, delete_cover_sticker, get_cover_stickers, CoverSticker},
        subtitle_fonts::{get_subtitle_font_families, SubtitleFontFamily},
        summary::{
            delete_archive_summary, generate_archive_summary, get_archive_summary,
            get_archive_summary_statuses,
        },
        task::{delete_task, get_tasks},
        upload::{
            create_upload, delete_upload, get_upload, get_upload_archives, get_upload_seasons,
            get_uploads, post_upload, update_upload, update_upload_cover, update_upload_danmu,
            update_upload_render_settings, UploadView,
        },
        utils::{
            console_log, decode_data_url, get_disk_info, list_folder, sanitize_filename_advanced,
            StoragePoolInfo,
        },
        video::{
            batch_import_external_videos, cancel, clip_range, delete_video, encode_video_subtitle,
            generate_video_subtitle, get_all_videos, get_file_size, get_import_progress, get_video,
            get_video_cover, get_video_subtitle, get_video_typelist, get_videos,
            import_external_video, update_video_cover, update_video_note, upload_procedure,
        },
        AccountInfo,
    },
    http_server::websocket,
    material::Peaks,
    project::{RenderSettings, Timeline},
    recorder_manager::{
        ArchiveRecord, ClipRangeParams, GenerateWholeClipParams, RecorderList, RecorderStatus,
    },
    state::State,
};
use axum::extract::Query;
use axum::{
    extract::{DefaultBodyLimit, Json, Multipart, Path},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use recorder::{
    danmu::DanmuEntry,
    platforms::bilibili::{
        api::creator::{ArchivePage, Season},
        api::{QrInfo, QrStatus},
        profile::Profile,
        response::Typelist,
    },
    RecorderInfo,
};
use serde::{Deserialize, Serialize};
use tower_http::{limit::RequestBodyLimitLayer, services::ServeDir};

use super::access::ApiAccess;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiResponse<T> {
    code: u32,
    message: String,
    data: Option<T>,
}

impl<T> ApiResponse<T> {
    fn success(data: T) -> Self {
        Self {
            code: 0,
            message: "success".to_string(),
            data: Some(data),
        }
    }

    fn error(message: String) -> Self {
        Self {
            code: 1,
            message,
            data: None,
        }
    }
}

#[derive(Debug)]
struct ApiError(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        Json(ApiResponse::<()>::error(self.0)).into_response()
    }
}

impl From<String> for ApiError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<axum::extract::multipart::MultipartError> for ApiError {
    fn from(error: axum::extract::multipart::MultipartError) -> Self {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Self(format!("上传请求超过 {MAX_UPLOAD_GIB} GiB 限制"))
        } else {
            Self(error.body_text())
        }
    }
}

impl From<&str> for ApiError {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

async fn handler_get_accounts(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<AccountInfo>>, ApiError> {
    let mut accounts = get_accounts(state.0).await?;
    for account in accounts.accounts.iter_mut() {
        account.cookies = "".to_string();
    }
    Ok(Json(ApiResponse::success(accounts)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAccountRequest {
    platform: String,
    cookies: String,
}

async fn handler_add_account(
    state: axum::extract::State<State>,
    Json(param): Json<AddAccountRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    add_account(state.0, param.platform, &param.cookies).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveAccountRequest {
    platform: String,
    uid: String,
}

async fn handler_remove_account(
    state: axum::extract::State<State>,
    Json(account): Json<RemoveAccountRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    remove_account(state.0, account.platform, account.uid).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_account_count(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<u64>>, ApiError> {
    let count = get_account_count(state.0).await?;
    Ok(Json(ApiResponse::success(count)))
}

async fn handler_get_qr(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<QrInfo>>, ApiError> {
    let qr = get_qr(state.0)
        .await
        .map_err(|_| ApiError::from("Failed to get QR code"))?;
    Ok(Json(ApiResponse::success(qr)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetQrStatusRequest {
    qrcode_key: String,
}

async fn handler_get_qr_status(
    state: axum::extract::State<State>,
    Json(qr_info): Json<GetQrStatusRequest>,
) -> Result<Json<ApiResponse<QrStatus>>, ApiError> {
    let qr_status = get_qr_status(state.0, &qr_info.qrcode_key)
        .await
        .map_err(|_| ApiError::from("Failed to get QR status"))?;
    Ok(Json(ApiResponse::success(qr_status)))
}

async fn handler_get_config(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Config>>, ApiError> {
    let config = get_config(state.0)
        .await
        .map_err(|_| ApiError::from("Failed to get config"))?;
    Ok(Json(ApiResponse::success(config)))
}

/// Web clients can select a signed-in backend, but cannot manage its
/// PowerLive login or inspect the account identity, credit or credentials.
async fn handler_get_powerlive_status(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiError> {
    let logged_in = crate::powerlive::is_logged_in(&state.db).await?;
    Ok(Json(ApiResponse::success(
        serde_json::json!({ "logged_in": logged_in }),
    )))
}

#[derive(Deserialize)]
struct CatalogStatusRequest {
    refresh: Option<bool>,
}

#[derive(Deserialize)]
struct SyncStorageCatalogRequest {
    id: String,
}

async fn handler_sync_storage_catalog(
    state: axum::extract::State<State>,
    Json(param): Json<SyncStorageCatalogRequest>,
) -> Result<Json<ApiResponse<Option<crate::database::catalog::import::LegacyImportReport>>>, ApiError>
{
    Ok(Json(ApiResponse::success(
        crate::handlers::config::sync_storage_catalog(state.0, param.id).await?,
    )))
}

async fn handler_get_storage_catalog_status(
    state: axum::extract::State<State>,
    param: Option<Json<CatalogStatusRequest>>,
) -> Result<Json<ApiResponse<Vec<crate::database::catalog::runtime::Status>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::config::get_storage_catalog_status(
            state.0,
            param.and_then(|param| param.refresh),
        )
        .await?,
    )))
}

#[derive(Debug, Deserialize)]
struct RequestSettingsRequest {
    #[serde(default)]
    target: Option<String>,
}

async fn handler_get_storage_initialization_status(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<crate::handlers::config::StorageInitializationStatus>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::config::get_storage_initialization_status(state.0).await?,
    )))
}

async fn handler_request_settings(
    state: axum::extract::State<State>,
    Json(param): Json<RequestSettingsRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    request_settings(state.0, param.target).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_mcp_server_status(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<crate::mcp::McpServerStatus>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_mcp_server_status(state.0).await?,
    )))
}

#[derive(Deserialize)]
struct UpdateMcpServerRequest {
    enabled: bool,
    port: Option<u16>,
}

async fn handler_update_mcp_server(
    state: axum::extract::State<State>,
    Json(request): Json<UpdateMcpServerRequest>,
) -> Result<Json<ApiResponse<crate::mcp::McpServerStatus>>, ApiError> {
    Ok(Json(ApiResponse::success(
        update_mcp_server(state.0, request.enabled, request.port).await?,
    )))
}

async fn handler_get_llm_config(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<LlmConfig>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_llm_config(state.0)
            .await
            .map_err(|_| "Failed to get LLM config")?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateLlmConfigRequest {
    provider: String,
    endpoint: Option<String>,
    api_key: Option<String>,
    model: String,
}

async fn handler_update_llm_config(
    state: axum::extract::State<State>,
    Json(request): Json<UpdateLlmConfigRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_llm_config(
        state.0,
        request.provider,
        request.endpoint,
        request.api_key,
        request.model,
    )
    .await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_static_port(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<u16>>, ApiError> {
    let static_port = get_static_port(state.0)
        .await
        .map_err(|_| ApiError::from("Failed to get static port"))?;
    Ok(Json(ApiResponse::success(static_port)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateStatusCheckIntervalRequest {
    interval: u64,
}

async fn handler_update_status_check_interval(
    state: axum::extract::State<State>,
    Json(request): Json<UpdateStatusCheckIntervalRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_status_check_interval(state.0, request.interval).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Deserialize)]
struct UpdateStreamIpv4OnlyRequest {
    enabled: bool,
}

async fn handler_update_stream_ipv4_only(
    state: axum::extract::State<State>,
    Json(request): Json<UpdateStreamIpv4OnlyRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_stream_ipv4_only(state.0, request.enabled).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateNotifyRequest {
    live_start_notify: bool,
    live_end_notify: bool,
    clip_notify: bool,
    post_notify: bool,
}

async fn handler_update_notify(
    state: axum::extract::State<State>,
    Json(notify): Json<UpdateNotifyRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_notify(
        state.0,
        notify.live_start_notify,
        notify.live_end_notify,
        notify.clip_notify,
        notify.post_notify,
    )
    .await
    .map_err(|_| ApiError::from("Failed to update notify settings"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateWhisperModelRequest {
    whisper_model: String,
}

async fn handler_update_whisper_model(
    state: axum::extract::State<State>,
    Json(whisper_model): Json<UpdateWhisperModelRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_whisper_model(state.0, whisper_model.whisper_model)
        .await
        .map_err(|_| ApiError::from("Failed to update whisper model"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateWhisperLanguageRequest {
    whisper_language: String,
}

async fn handler_update_whisper_language(
    state: axum::extract::State<State>,
    Json(whisper_language): Json<UpdateWhisperLanguageRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_whisper_language(state.0, whisper_language.whisper_language)
        .await
        .map_err(|_| ApiError::from("Failed to update whisper language"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSubtitleSettingRequest {
    auto_subtitle: bool,
}

async fn handler_update_subtitle_setting(
    state: axum::extract::State<State>,
    Json(subtitle_setting): Json<UpdateSubtitleSettingRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_subtitle_setting(state.0, subtitle_setting.auto_subtitle)
        .await
        .map_err(|_| ApiError::from("Failed to update subtitle setting"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateClipNameFormatRequest {
    clip_name_format: String,
}

async fn handler_update_clip_name_format(
    state: axum::extract::State<State>,
    Json(clip_name_format): Json<UpdateClipNameFormatRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_clip_name_format(state.0, clip_name_format.clip_name_format)
        .await
        .map_err(|_| ApiError::from("Failed to update clip name format"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateWhisperPromptRequest {
    whisper_prompt: String,
}

async fn handler_update_whisper_prompt(
    state: axum::extract::State<State>,
    Json(whisper_prompt): Json<UpdateWhisperPromptRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_whisper_prompt(state.0, whisper_prompt.whisper_prompt)
        .await
        .map_err(|_| ApiError::from("Failed to update whisper prompt"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateWebhookUrlRequest {
    webhook_url: String,
}

async fn handler_update_webhook_url(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateWebhookUrlRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_webhook_url(state.0, param.webhook_url)
        .await
        .map_err(|_| ApiError::from("Failed to update webhook URL"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSubtitleGeneratorTypeRequest {
    subtitle_generator_type: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdatePowerLiveHotwordsRequest {
    hotwords: Vec<String>,
    platform: Option<String>,
    room_id: Option<String>,
}

#[cfg(test)]
mod powerlive_hotwords_request_tests {
    use super::UpdatePowerLiveHotwordsRequest;

    #[test]
    fn powerlive_http_scope_is_optional_and_uses_camel_case() {
        let global: UpdatePowerLiveHotwordsRequest =
            serde_json::from_value(serde_json::json!({"hotwords": ["global"]})).unwrap();
        assert_eq!(global.hotwords, ["global"]);
        assert!(global.platform.is_none());
        assert!(global.room_id.is_none());

        let room: UpdatePowerLiveHotwordsRequest = serde_json::from_value(
            serde_json::json!({"hotwords": ["room"], "platform": "bilibili", "roomId": "123"}),
        )
        .unwrap();
        assert_eq!(room.platform.as_deref(), Some("bilibili"));
        assert_eq!(room.room_id.as_deref(), Some("123"));
    }
}

async fn handler_update_powerlive_hotwords(
    state: axum::extract::State<State>,
    Json(param): Json<UpdatePowerLiveHotwordsRequest>,
) -> Result<Json<ApiResponse<Vec<String>>>, ApiError> {
    let hotwords =
        update_powerlive_hotwords(state.0, param.hotwords, param.platform, param.room_id).await?;
    Ok(Json(ApiResponse::success(hotwords)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdatePowerLiveSentenceMaxLengthRequest {
    sentence_max_length: u32,
}

async fn handler_update_powerlive_sentence_max_length(
    state: axum::extract::State<State>,
    Json(param): Json<UpdatePowerLiveSentenceMaxLengthRequest>,
) -> Result<Json<ApiResponse<u32>>, ApiError> {
    let length = update_powerlive_sentence_max_length(state.0, param.sentence_max_length).await?;
    Ok(Json(ApiResponse::success(length)))
}

async fn handler_update_subtitle_generator_type(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateSubtitleGeneratorTypeRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_subtitle_generator_type(state.0, param.subtitle_generator_type).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Deserialize)]
struct TranscribeCredentialsRequest {
    credentials: crate::config::TranscribeCredentials,
}

async fn handler_update_transcribe_credentials(
    state: axum::extract::State<State>,
    Json(param): Json<TranscribeCredentialsRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    crate::handlers::config::update_transcribe_credentials(state.0, param.credentials).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateOpenaiApiEndpointRequest {
    openai_api_endpoint: String,
}

async fn handler_update_openai_api_endpoint(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateOpenaiApiEndpointRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_openai_api_endpoint(state.0, param.openai_api_endpoint)
        .await
        .map_err(|_| ApiError::from("Failed to update OpenAI API endpoint"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateOpenaiApiKeyRequest {
    openai_api_key: String,
}

async fn handler_update_openai_api_key(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateOpenaiApiKeyRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_openai_api_key(state.0, param.openai_api_key)
        .await
        .map_err(|_| ApiError::from("Failed to update OpenAI API key"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateAutoGenerateRequest {
    #[serde(alias = "enable")]
    enabled: bool,
    encode_danmu: bool,
    #[serde(default)]
    render_settings: Option<RenderSettings>,
}

#[cfg(test)]
mod auto_generate_request_tests {
    use super::*;

    #[test]
    fn auto_generate_http_accepts_enabled_legacy_alias_and_render_settings() {
        for key in ["enabled", "enable"] {
            let mut wire = serde_json::json!({"encodeDanmu": true});
            wire[key] = true.into();
            let legacy: UpdateAutoGenerateRequest = serde_json::from_value(wire.clone()).unwrap();
            assert!(legacy.enabled && legacy.encode_danmu);
            assert!(legacy.render_settings.is_none());
            wire["renderSettings"] = serde_json::json!({
                "codec": "h264", "priority": "quality", "bitrate_kbps": 16000, "resolution": "original"
            });
            let current: UpdateAutoGenerateRequest = serde_json::from_value(wire).unwrap();
            let settings = current.render_settings.as_ref().unwrap();
            assert_eq!(settings.codec, crate::project::VideoCodec::H264);
            assert_eq!(settings.priority, crate::project::EncodingPriority::Quality);
            assert_eq!(settings.bitrate_kbps, 16_000);
            assert_eq!(
                settings.resolution,
                crate::project::RenderResolution::Original
            );
            let serialized = serde_json::to_value(current).unwrap();
            assert_eq!(serialized["enabled"], true);
            assert!(serialized.get("enable").is_none());
            assert!(serialized.get("renderSettings").is_some());
        }
    }
}

async fn handler_update_auto_generate(
    state: axum::extract::State<State>,
    Json(auto_generate): Json<UpdateAutoGenerateRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_auto_generate(
        state.0,
        auto_generate.enabled,
        auto_generate.encode_danmu,
        auto_generate.render_settings,
    )
    .await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_messages(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<MessageRow>>>, ApiError> {
    let messages = get_messages(state.0).await?;
    Ok(Json(ApiResponse::success(messages)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadMessageRequest {
    message_id: i64,
}

async fn handler_read_message(
    state: axum::extract::State<State>,
    Json(message): Json<ReadMessageRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    read_message(state.0, message.message_id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteMessageRequest {
    message_id: i64,
}

async fn handler_delete_message(
    state: axum::extract::State<State>,
    Json(message): Json<DeleteMessageRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_message(state.0, message.message_id).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_recorder_list(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<RecorderList>>, ApiError> {
    let recorders = get_recorder_list(state.0)
        .await
        .map_err(|_| ApiError::from("Failed to get recorder list"))?;
    Ok(Json(ApiResponse::success(recorders)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddRecorderRequest {
    platform: String,
    room_id: String,
    extra: String,
    #[serde(default)]
    storage_backend_id: Option<String>,
}

async fn handler_add_recorder(
    state: axum::extract::State<State>,
    Json(param): Json<AddRecorderRequest>,
) -> Result<Json<ApiResponse<RecorderRow>>, ApiError> {
    let recorder = add_recorder(
        state.0,
        param.platform,
        param.room_id,
        param.extra,
        param.storage_backend_id,
    )
    .await?;
    Ok(Json(ApiResponse::success(recorder)))
}

#[derive(Deserialize)]
struct StorageConfigRequest {
    storage: StorageConfig,
    expected: StorageConfig,
    credentials: Option<std::collections::HashMap<String, recording_storage::StorageCredentials>>,
}

#[cfg(test)]
mod storage_config_request_tests {
    use super::*;

    #[test]
    fn replacements_require_a_non_null_configuration_snapshot() {
        let storage = serde_json::json!({
            "default_backend": "default",
            "backends": {"default": {"type": "local", "root": "./cache"}}
        });
        assert!(serde_json::from_value::<StorageConfigRequest>(
            serde_json::json!({"storage": storage})
        )
        .is_err());
        assert!(serde_json::from_value::<StorageConfigRequest>(
            serde_json::json!({"storage": storage, "expected": null})
        )
        .is_err());
        let request: StorageConfigRequest =
            serde_json::from_value(serde_json::json!({"storage": storage, "expected": storage}))
                .unwrap();
        assert_eq!(request.storage, request.expected);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageTransferRequest {
    source_backend_id: String,
    target_backend_id: String,
}

async fn handler_preview_storage_transfer(
    state: axum::extract::State<State>,
    Json(param): Json<StorageTransferRequest>,
) -> Result<Json<ApiResponse<crate::archive_storage::StorageTransferPreview>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::storage_transfer::preview_storage_transfer(
            state.0,
            param.source_backend_id,
            param.target_backend_id,
        )
        .await?,
    )))
}

async fn handler_start_storage_transfer(
    state: axum::extract::State<State>,
    Json(param): Json<StorageTransferRequest>,
) -> Result<Json<ApiResponse<TaskRow>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::storage_transfer::start_storage_transfer(
            state.0,
            param.source_backend_id,
            param.target_backend_id,
        )
        .await?,
    )))
}

async fn handler_set_storage_config(
    state: axum::extract::State<State>,
    Json(param): Json<StorageConfigRequest>,
) -> Result<Json<ApiResponse<StorageConfig>>, ApiError> {
    Ok(Json(ApiResponse::success(
        set_storage_config(state.0, param.storage, param.expected, param.credentials).await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecorderAudioOnlyRequest {
    platform: String,
    room_id: String,
    enabled: bool,
}

async fn handler_set_recorder_audio_only(
    state: axum::extract::State<State>,
    Json(request): Json<RecorderAudioOnlyRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    crate::handlers::recorder::set_recorder_audio_only(
        state.0,
        request.platform,
        request.room_id,
        request.enabled,
    )
    .await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecorderStorageRequest {
    platform: String,
    room_id: String,
    storage_backend_id: Option<String>,
}

async fn handler_set_recorder_storage(
    state: axum::extract::State<State>,
    Json(param): Json<RecorderStorageRequest>,
) -> Result<Json<ApiResponse<RecorderRow>>, ApiError> {
    Ok(Json(ApiResponse::success(
        set_recorder_storage(
            state.0,
            param.platform,
            param.room_id,
            param.storage_backend_id,
        )
        .await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RtmpIngestRequest {
    room_id: String,
}

async fn handler_get_rtmp_ingest(
    state: axum::extract::State<State>,
    Json(param): Json<RtmpIngestRequest>,
) -> Result<Json<ApiResponse<crate::handlers::recorder::RtmpIngestInfo>>, ApiError> {
    let info = crate::handlers::recorder::get_rtmp_ingest(state.0, param.room_id).await?;
    Ok(Json(ApiResponse::success(info)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveRecorderRequest {
    platform: String,
    room_id: String,
}

async fn handler_remove_recorder(
    state: axum::extract::State<State>,
    Json(param): Json<RemoveRecorderRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    remove_recorder(state.0, param.platform, param.room_id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetRoomInfoRequest {
    platform: String,
    room_id: String,
}

async fn handler_get_room_info(
    state: axum::extract::State<State>,
    Json(param): Json<GetRoomInfoRequest>,
) -> Result<Json<ApiResponse<RecorderInfo>>, ApiError> {
    let room_info = get_room_info(state.0, param.platform, param.room_id).await?;
    Ok(Json(ApiResponse::success(room_info)))
}

async fn handler_get_archive_disk_usage(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<i64>>, ApiError> {
    let disk_usage = get_archive_disk_usage(state.0).await?;
    Ok(Json(ApiResponse::success(disk_usage)))
}

async fn handler_get_recorder_status(
    state: axum::extract::State<State>,
    Json(param): Json<GetRoomInfoRequest>,
) -> Result<Json<ApiResponse<RecorderStatus>>, ApiError> {
    let status = get_recorder_status(state.0, param.platform, param.room_id).await?;
    Ok(Json(ApiResponse::success(status)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetArchivesRequest {
    room_id: String,
    offset: i64,
    limit: i64,
    platform: Option<String>,
    include_timing: Option<bool>,
}

async fn handler_get_archives(
    state: axum::extract::State<State>,
    Json(param): Json<GetArchivesRequest>,
) -> Result<Json<ApiResponse<Vec<ArchiveRecord>>>, ApiError> {
    let archives = get_archives(
        state.0,
        param.room_id,
        param.offset,
        param.limit,
        param.platform,
        param.include_timing,
    )
    .await?;
    Ok(Json(ApiResponse::success(archives)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetArchiveRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_get_archive(
    state: axum::extract::State<State>,
    Json(param): Json<GetArchiveRequest>,
) -> Result<Json<ApiResponse<RecordRow>>, ApiError> {
    let archive = get_archive(state.0, param.platform, param.room_id, param.live_id).await?;
    Ok(Json(ApiResponse::success(archive)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetArchiveSubtitleRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_get_archive_subtitle(
    state: axum::extract::State<State>,
    Json(param): Json<GetArchiveSubtitleRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let subtitle =
        get_archive_subtitle(state.0, param.platform, param.room_id, param.live_id).await?;
    Ok(Json(ApiResponse::success(subtitle)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveSummaryRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_get_archive_summary(
    state: axum::extract::State<State>,
    Json(request): Json<ArchiveSummaryRequest>,
) -> Result<Json<ApiResponse<Option<RecordSummaryRow>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_archive_summary(state.0, request.platform, request.room_id, request.live_id).await?,
    )))
}

async fn handler_get_archive_summary_statuses(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<RecordSummaryStatusRow>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_archive_summary_statuses(state.0).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateArchiveSummaryRequest {
    platform: String,
    room_id: String,
    live_id: String,
    #[serde(default)]
    force: bool,
}

async fn handler_generate_archive_summary(
    state: axum::extract::State<State>,
    Json(request): Json<GenerateArchiveSummaryRequest>,
) -> Result<Json<ApiResponse<TaskRow>>, ApiError> {
    Ok(Json(ApiResponse::success(
        generate_archive_summary(
            state.0,
            request.platform,
            request.room_id,
            request.live_id,
            request.force,
        )
        .await?,
    )))
}

async fn handler_delete_archive_summary(
    state: axum::extract::State<State>,
    Json(request): Json<ArchiveSummaryRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_archive_summary(state.0, request.platform, request.room_id, request.live_id).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_agent_chat(
    state: axum::extract::State<State>,
    Json(request): Json<AgentRequest>,
) -> Result<Json<ApiResponse<AgentResponse>>, ApiError> {
    Ok(Json(ApiResponse::success(
        agent_chat(state.0, request).await?,
    )))
}

#[derive(Deserialize)]
struct InterruptAgentRequest {
    token: String,
    action: crate::agent::Interrupt,
}

async fn handler_interrupt_agent(
    axum::extract::State(state): axum::extract::State<State>,
    Json(request): Json<InterruptAgentRequest>,
) -> Json<ApiResponse<bool>> {
    Json(ApiResponse::success(crate::agent::interrupt_agent(
        state,
        request.token,
        request.action,
    )))
}

#[derive(Deserialize)]
struct ConfirmAgentToolRequest {
    name: String,
    args: serde_json::Value,
}

async fn handler_confirm_agent_tool(
    axum::extract::State(state): axum::extract::State<State>,
    Json(request): Json<ConfirmAgentToolRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiError> {
    let result = crate::agent::confirm_agent_tool(state, request.name, request.args).await?;
    Ok(Json(ApiResponse::success(result)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentArchiveRequest {
    room_id: String,
    live_id: String,
}

async fn handler_agent_archive(
    axum::extract::State(state): axum::extract::State<State>,
    Json(request): Json<AgentArchiveRequest>,
) -> Result<Json<ApiResponse<RecordRow>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::agent::get_agent_archive(state, request.room_id, request.live_id).await?,
    )))
}

async fn handler_agent_chat_stream(
    axum::extract::State(state): axum::extract::State<State>,
    Json(request): Json<AgentRequest>,
) -> impl IntoResponse {
    let frames = crate::agent::agent_frames(state, request);
    let lines = futures::stream::unfold(frames, |mut frames| async move {
        let frame = frames.recv().await?;
        let line = serde_json::to_vec(&frame).map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        });
        Some((line, frames))
    });
    (
        [
            ("content-type", "application/x-ndjson"),
            ("cache-control", "no-store"),
            ("x-accel-buffering", "no"),
        ],
        axum::body::Body::from_stream(lines),
    )
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateArchiveSubtitleRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_generate_archive_subtitle(
    state: axum::extract::State<State>,
    Json(param): Json<GenerateArchiveSubtitleRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let subtitle =
        generate_archive_subtitle(state.0, param.platform, param.room_id, param.live_id).await?;
    Ok(Json(ApiResponse::success(subtitle)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArchiveRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_delete_archive(
    state: axum::extract::State<State>,
    Json(param): Json<DeleteArchiveRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_archive(state.0, param.platform, param.room_id, param.live_id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArchivesRequest {
    platform: String,
    room_id: String,
    live_ids: Vec<String>,
}

async fn handler_delete_archives(
    state: axum::extract::State<State>,
    Json(param): Json<DeleteArchivesRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_archives(state.0, param.platform, param.room_id, param.live_ids).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetDanmuRecordRequest {
    platform: String,
    room_id: String,
    live_id: String,
}

async fn handler_get_danmu_record(
    state: axum::extract::State<State>,
    Json(param): Json<GetDanmuRecordRequest>,
) -> Result<Json<ApiResponse<Vec<DanmuEntry>>>, ApiError> {
    let danmu_record =
        get_danmu_record(state.0, param.platform, param.room_id, param.live_id).await?;
    Ok(Json(ApiResponse::success(danmu_record)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendDanmakuRequest {
    uid: String,
    room_id: String,
    message: String,
}

async fn handler_send_danmaku(
    state: axum::extract::State<State>,
    Json(param): Json<SendDanmakuRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    send_danmaku(state.0, param.uid, param.room_id, param.message).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_total_length(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<f64>>, ApiError> {
    let total_length = get_total_length(state.0).await?;
    Ok(Json(ApiResponse::success(total_length)))
}

async fn handler_get_today_record_count(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<i64>>, ApiError> {
    let today_record_count = get_today_record_count(state.0).await?;
    Ok(Json(ApiResponse::success(today_record_count)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetRecentRecordRequest {
    platform: Option<String>,
    room_id: String,
    offset: i64,
    limit: i64,
}

async fn handler_get_recent_record(
    state: axum::extract::State<State>,
    Json(param): Json<GetRecentRecordRequest>,
) -> Result<Json<ApiResponse<Vec<RecordRow>>>, ApiError> {
    let recent_record = get_recent_record(
        state.0,
        param.room_id,
        param.offset,
        param.limit,
        param.platform,
    )
    .await?;
    Ok(Json(ApiResponse::success(recent_record)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetEnableRequest {
    platform: String,
    room_id: String,
    enabled: bool,
}

async fn handler_set_enable(
    state: axum::extract::State<State>,
    Json(param): Json<SetEnableRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    set_enable(state.0, param.platform, param.room_id, param.enabled).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClipRangeRequest {
    event_id: String,
    params: ClipRangeParams,
}

async fn handler_clip_range(
    state: axum::extract::State<State>,
    Json(param): Json<ClipRangeRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    clip_range(state.0, param.event_id.clone(), param.params).await?;
    Ok(Json(ApiResponse::success(param.event_id)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadProcedureRequest {
    event_id: String,
    uid: String,
    room_id: String,
    video_id: i64,
    profile: Profile,
}

async fn handler_upload_procedure(
    state: axum::extract::State<State>,
    Json(param): Json<UploadProcedureRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    upload_procedure(
        state.0,
        param.event_id.clone(),
        param.uid,
        param.room_id,
        param.video_id,
        param.profile,
    )
    .await?;
    Ok(Json(ApiResponse::success(param.event_id)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelRequest {
    event_id: String,
}

async fn handler_cancel(
    state: axum::extract::State<State>,
    Json(param): Json<CancelRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    cancel(state.0, param.event_id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetVideoRequest {
    id: i64,
}

async fn handler_get_video(
    state: axum::extract::State<State>,
    Json(param): Json<GetVideoRequest>,
) -> Result<Json<ApiResponse<VideoRow>>, ApiError> {
    let video = get_video(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(video)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetVideosRequest {
    platform: String,
    room_id: String,
}

async fn handler_get_videos(
    state: axum::extract::State<State>,
    Json(param): Json<GetVideosRequest>,
) -> Result<Json<ApiResponse<Vec<VideoRow>>>, ApiError> {
    let videos = get_videos(state.0, param.platform, param.room_id).await?;
    Ok(Json(ApiResponse::success(videos)))
}

async fn handler_get_all_videos(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<VideoRow>>>, ApiError> {
    let videos = get_all_videos(state.0).await?;
    Ok(Json(ApiResponse::success(videos)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetVideoCoverRequest {
    id: i64,
}

async fn handler_get_video_cover(
    state: axum::extract::State<State>,
    Json(param): Json<GetVideoCoverRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let video_cover = get_video_cover(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(video_cover)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteVideoRequest {
    id: i64,
}

async fn handler_delete_video(
    state: axum::extract::State<State>,
    Json(param): Json<DeleteVideoRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_video(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_video_typelist(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<Typelist>>>, ApiError> {
    let video_typelist = get_video_typelist(state.0).await?;
    Ok(Json(ApiResponse::success(video_typelist)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateVideoCoverRequest {
    id: i64,
    cover: String,
}

async fn handler_update_video_cover(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateVideoCoverRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_video_cover(state.0, param.id, param.cover)
        .await
        .map_err(|_| ApiError::from("Failed to update video cover"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdRequest {
    id: i64,
}

#[derive(Deserialize)]
struct MediaListRequest {
    kind: MediaKind,
    id: i64,
}

async fn handler_media_list_item(
    state: axum::extract::State<State>,
    Json(param): Json<MediaListRequest>,
) -> Result<Json<ApiResponse<MediaListItem>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_media_list_item(state.0, param.kind, param.id).await?,
    )))
}

async fn handler_get_projects(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<ProjectView>>>, ApiError> {
    Ok(Json(ApiResponse::success(get_projects(state.0).await?)))
}

async fn handler_get_project(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<ProjectView>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_project(state.0, param.id).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateProjectRequest {
    title: String,
    room_id: String,
    platform: String,
    material_ids: Vec<i64>,
}

async fn handler_create_project(
    state: axum::extract::State<State>,
    Json(param): Json<CreateProjectRequest>,
) -> Result<Json<ApiResponse<ProjectView>>, ApiError> {
    let project = create_project(
        state.0,
        param.title,
        param.room_id,
        param.platform,
        param.material_ids,
    )
    .await?;
    Ok(Json(ApiResponse::success(project)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectInfoRequest {
    id: i64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    expected_title: Option<String>,
}

async fn handler_update_project_info(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateProjectInfoRequest>,
) -> Result<Json<ApiResponse<Option<String>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        update_project_info(
            state.0,
            param.id,
            param.title,
            param.note,
            param.expected_title,
        )
        .await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectTimelineRequest {
    id: i64,
    timeline: Timeline,
    #[serde(default)]
    base: Option<Timeline>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectOutputSettingsRequest {
    id: i64,
    danmu: Option<bool>,
    render_settings: Option<RenderSettings>,
}

async fn handler_update_project_output_settings(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateProjectOutputSettingsRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_project_output_settings(state.0, param.id, param.danmu, param.render_settings).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_update_project_timeline(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateProjectTimelineRequest>,
) -> Result<Json<ApiResponse<ProjectView>>, ApiError> {
    let project = update_project_timeline(state.0, param.id, param.timeline, param.base).await?;
    Ok(Json(ApiResponse::success(project)))
}

async fn handler_delete_project(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_project(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportProjectRequest {
    event_id: String,
    id: i64,
    timeline: Timeline,
    #[serde(default)]
    subtitle_ass: Option<String>,
    #[serde(default)]
    overlays: Option<Vec<OverlayImage>>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    base: Option<Timeline>,
}

async fn handler_export_project(
    state: axum::extract::State<State>,
    Json(param): Json<ExportProjectRequest>,
) -> Result<Json<ApiResponse<ExportStarted>>, ApiError> {
    let started = export_project(
        state.0,
        param.event_id,
        param.id,
        param.timeline,
        param.subtitle_ass,
        param.overlays,
        param.target,
        param.base,
    )
    .await?;
    Ok(Json(ApiResponse::success(started)))
}

#[derive(Deserialize)]
struct UploadArchivesRequest {
    uid: String,
    page: u32,
    keyword: String,
}

async fn handler_get_upload_archives(
    state: axum::extract::State<State>,
    Json(param): Json<UploadArchivesRequest>,
) -> Result<Json<ApiResponse<ArchivePage>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_upload_archives(state.0, param.uid, param.page, param.keyword).await?,
    )))
}

#[derive(Deserialize)]
struct UploadSeasonsRequest {
    uid: String,
}

async fn handler_get_upload_seasons(
    state: axum::extract::State<State>,
    Json(param): Json<UploadSeasonsRequest>,
) -> Result<Json<ApiResponse<Vec<Season>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_upload_seasons(state.0, param.uid).await?,
    )))
}

async fn handler_get_uploads(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<UploadView>>>, ApiError> {
    Ok(Json(ApiResponse::success(get_uploads(state.0).await?)))
}

async fn handler_get_upload(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_upload(state.0, param.id).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateUploadRequest {
    source: String,
    #[serde(default)]
    source_id: i64,
    #[serde(default)]
    file: String,
    profile: serde_json::Value,
}

async fn handler_create_upload(
    state: axum::extract::State<State>,
    Json(param): Json<CreateUploadRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    let upload = create_upload(
        state.0,
        param.source,
        param.source_id,
        param.file,
        param.profile,
    )
    .await?;
    Ok(Json(ApiResponse::success(upload)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateUploadRequest {
    id: i64,
    uid: String,
    profile: serde_json::Value,
    base_uid: String,
    base_profile: String,
}

async fn handler_update_upload(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateUploadRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let profile = update_upload(
        state.0,
        param.id,
        param.uid,
        param.profile,
        param.base_uid,
        param.base_profile,
    )
    .await?;
    Ok(Json(ApiResponse::success(profile)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateUploadCoverRequest {
    id: i64,
    cover: String,
    cover43: Option<String>,
}

async fn handler_update_upload_cover(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateUploadCoverRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    let upload = update_upload_cover(state.0, param.id, param.cover, param.cover43).await?;
    Ok(Json(ApiResponse::success(upload)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestUploadCoverRequest {
    id: i64,
    source: Option<crate::handlers::upload::draft::DraftSource>,
    profile: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct PreviewUploadRequest {
    source: crate::handlers::upload::draft::DraftSource,
    profile: serde_json::Value,
}

async fn handler_preview_upload(
    state: axum::extract::State<State>,
    Json(param): Json<PreviewUploadRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::upload::draft::preview_upload(state.0, param.source, param.profile)
            .await?,
    )))
}

#[derive(Deserialize)]
struct SaveDraftRequest {
    edit: crate::handlers::upload::draft::DraftEdit,
}

async fn handler_save_upload_draft(
    state: axum::extract::State<State>,
    Json(param): Json<SaveDraftRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::upload::draft::save_upload_draft(state.0, param.edit).await?,
    )))
}

// HTTP twin of the `suggest_upload_cover` Tauri command: the web/Docker
// client's invoker sends every command as `POST /api/<command>`, so without
// this route the AI cover button cannot work there at all.
async fn handler_suggest_upload_cover(
    state: axum::extract::State<State>,
    Json(param): Json<SuggestUploadCoverRequest>,
) -> Result<Json<ApiResponse<CoverSuggestion>>, ApiError> {
    let suggestion = suggest_upload_cover(state.0, param.id, param.source, param.profile).await?;
    Ok(Json(ApiResponse::success(suggestion)))
}

async fn handler_design_upload_cover(
    state: axum::extract::State<State>,
    Json(param): Json<SuggestUploadCoverRequest>,
) -> Result<Json<ApiResponse<crate::handlers::cover_ai::CoverDesign>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::cover_ai::design_upload_cover(
            state.0,
            param.id,
            param.source,
            param.profile,
        )
        .await?,
    )))
}

async fn handler_get_cover_stickers(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<CoverSticker>>>, ApiError> {
    let stickers = get_cover_stickers(state.0).await?;
    Ok(Json(ApiResponse::success(stickers)))
}

#[derive(Deserialize)]
struct SaveScreenshotRequest {
    name: String,
    image: String,
}

async fn handler_list_recording_screenshots(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<String>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        crate::handlers::screenshot::list_recording_screenshots(state.0).await?,
    )))
}

#[derive(Deserialize)]
struct DeleteScreenshotRequest {
    name: String,
}

async fn handler_delete_recording_screenshot(
    state: axum::extract::State<State>,
    Json(param): Json<DeleteScreenshotRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    crate::handlers::screenshot::delete_recording_screenshot(state.0, param.name).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_save_recording_screenshot(
    state: axum::extract::State<State>,
    Json(param): Json<SaveScreenshotRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    crate::handlers::screenshot::save_recording_screenshot(state.0, param.name, param.image)
        .await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddCoverStickerRequest {
    image: String,
}

async fn handler_add_cover_sticker(
    state: axum::extract::State<State>,
    Json(param): Json<AddCoverStickerRequest>,
) -> Result<Json<ApiResponse<CoverSticker>>, ApiError> {
    let sticker = add_cover_sticker(state.0, param.image).await?;
    Ok(Json(ApiResponse::success(sticker)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteCoverStickerRequest {
    id: String,
}

async fn handler_delete_cover_sticker(
    state: axum::extract::State<State>,
    Json(param): Json<DeleteCoverStickerRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_cover_sticker(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateUploadDanmuRequest {
    id: i64,
    danmu: bool,
}

async fn handler_update_upload_danmu(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateUploadDanmuRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    let upload = update_upload_danmu(state.0, param.id, param.danmu).await?;
    Ok(Json(ApiResponse::success(upload)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateUploadRenderSettingsRequest {
    id: i64,
    render_settings: RenderSettings,
}

async fn handler_update_upload_render_settings(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateUploadRenderSettingsRequest>,
) -> Result<Json<ApiResponse<UploadView>>, ApiError> {
    let upload = update_upload_render_settings(state.0, param.id, param.render_settings).await?;
    Ok(Json(ApiResponse::success(upload)))
}

async fn handler_delete_upload(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_upload(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PostUploadRequest {
    event_id: String,
    id: i64,
    #[serde(default)]
    subtitle_ass: Option<String>,
    #[serde(default)]
    overlays: Option<Vec<OverlayImage>>,
}

async fn handler_post_upload(
    state: axum::extract::State<State>,
    Json(param): Json<PostUploadRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    post_upload(
        state.0,
        param.event_id,
        param.id,
        param.subtitle_ass,
        param.overlays,
    )
    .await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_material_usage(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<Vec<ProjectBrief>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_material_usage(state.0, param.id).await?,
    )))
}

async fn handler_get_material_peaks(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<Peaks>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_material_peaks(state.0, param.id).await?,
    )))
}

async fn handler_get_audio_files(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<AudioRow>>>, ApiError> {
    Ok(Json(ApiResponse::success(get_audio_files(state.0).await?)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportAudioFileRequest {
    file_path: String,
    name: Option<String>,
}

async fn handler_import_audio_file(
    state: axum::extract::State<State>,
    Json(param): Json<ImportAudioFileRequest>,
) -> Result<Json<ApiResponse<AudioRow>>, ApiError> {
    Ok(Json(ApiResponse::success(
        import_audio_file(state.0, param.file_path, param.name).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameAudioFileRequest {
    id: i64,
    name: String,
}

async fn handler_rename_audio_file(
    state: axum::extract::State<State>,
    Json(param): Json<RenameAudioFileRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    rename_audio_file(state.0, param.id, param.name).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_delete_audio_file(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_audio_file(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_audio_usage(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<Vec<ProjectBrief>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_audio_usage(state.0, param.id).await?,
    )))
}

async fn handler_get_audio_peaks(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<Peaks>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_audio_peaks(state.0, param.id).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectFrameRateRequest {
    material_ids: Vec<i64>,
    #[serde(default)]
    danmu: bool,
    include_video_starts: Option<bool>,
}

async fn handler_get_project_frame_rate(
    state: axum::extract::State<State>,
    Json(param): Json<ProjectFrameRateRequest>,
) -> Result<Json<ApiResponse<ProjectFrameRate>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_project_frame_rate(
            state.0,
            param.material_ids,
            param.danmu,
            param.include_video_starts,
        )
        .await?,
    )))
}

async fn handler_get_material_danmu(
    state: axum::extract::State<State>,
    Json(param): Json<IdRequest>,
) -> Result<Json<ApiResponse<Vec<DanmuEntry>>>, ApiError> {
    Ok(Json(ApiResponse::success(
        get_material_danmu(state.0, param.id).await?,
    )))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateMaterialsRequest {
    event_id: String,
    params: ClipRangeParams,
    #[serde(default)]
    create_project: bool,
    #[serde(default)]
    merge: bool,
}

async fn handler_generate_materials(
    state: axum::extract::State<State>,
    Json(param): Json<GenerateMaterialsRequest>,
) -> Result<Json<ApiResponse<GeneratedMaterials>>, ApiError> {
    let generated = generate_materials(
        state.0,
        param.event_id,
        param.params,
        param.create_project,
        param.merge,
    )
    .await?;
    Ok(Json(ApiResponse::success(generated)))
}

// 处理base64图片数据的API
async fn handler_image_base64(
    Path(video_id): Path<i64>,
    state: axum::extract::State<State>,
) -> Result<impl IntoResponse, StatusCode> {
    // 获取视频封面
    let cover = match get_video_cover(state.0, video_id).await {
        Ok(cover) => cover,
        Err(_) => return Err(StatusCode::NOT_FOUND),
    };

    // 检查是否是base64数据URL
    if cover.starts_with("data:image/") {
        if let Ok(image_data) = decode_data_url(&cover) {
            // 确定MIME类型
            let content_type = if cover.contains("data:image/png") {
                "image/png"
            } else if cover.contains("data:image/jpeg") || cover.contains("data:image/jpg") {
                "image/jpeg"
            } else if cover.contains("data:image/gif") {
                "image/gif"
            } else if cover.contains("data:image/webp") {
                "image/webp"
            } else {
                "image/png" // 默认
            };

            let mut response = axum::response::Response::new(axum::body::Body::from(image_data));
            let headers = response.headers_mut();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static(content_type),
            );
            headers.insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("public, max-age=3600"),
            );

            return Ok(response);
        }
    }

    Err(StatusCode::NOT_FOUND)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateVideoSubtitleRequest {
    event_id: String,
    id: i64,
    #[serde(default)]
    powerlive: Option<crate::subtitle_generator::powerlive::PowerLiveOverrides>,
}

async fn handler_generate_video_subtitle(
    state: axum::extract::State<State>,
    Json(param): Json<GenerateVideoSubtitleRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let result =
        generate_video_subtitle(state.0, param.event_id.clone(), param.id, param.powerlive).await?;
    Ok(Json(ApiResponse::success(result)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetVideoSubtitleRequest {
    id: i64,
}

async fn handler_get_video_subtitle(
    state: axum::extract::State<State>,
    Json(param): Json<GetVideoSubtitleRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let video_subtitle = get_video_subtitle(state.0, param.id).await?;
    Ok(Json(ApiResponse::success(video_subtitle)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateVideoNoteRequest {
    id: i64,
    note: String,
}

async fn handler_update_video_note(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateVideoNoteRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_video_note(state.0, param.id, param.note)
        .await
        .map_err(|_| ApiError::from("Failed to update video note"))?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncodeVideoSubtitleRequest {
    event_id: String,
    id: i64,
    srt_style: String,
    render_settings: Option<crate::project::RenderSettings>,
}

async fn handler_encode_video_subtitle(
    state: axum::extract::State<State>,
    Json(encode_video_subtitle_param): Json<EncodeVideoSubtitleRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    encode_video_subtitle(
        state.0,
        encode_video_subtitle_param.event_id.clone(),
        encode_video_subtitle_param.id,
        encode_video_subtitle_param.srt_style,
        encode_video_subtitle_param.render_settings,
    )
    .await?;
    Ok(Json(ApiResponse::success(
        encode_video_subtitle_param.event_id,
    )))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeneratedSubtitlePreviewRequest {
    ass_content: String,
    time: f64,
    font_name: String,
    width: Option<u32>,
    height: Option<u32>,
}

async fn handler_render_generated_subtitle_preview(
    Json(param): Json<GeneratedSubtitlePreviewRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let image = crate::handlers::native_overlay_preview::render_generated_subtitle_preview(
        param.ass_content,
        param.time,
        param.font_name,
        param.width,
        param.height,
    )
    .await?;
    Ok(Json(ApiResponse::success(image)))
}

async fn handler_get_subtitle_font_families(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<SubtitleFontFamily>>>, ApiError> {
    let families = get_subtitle_font_families(state.0).await?;
    Ok(Json(ApiResponse::success(families)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportExternalVideoRequest {
    event_id: String,
    file_path: String,
    title: String,
    room_id: String,
}

async fn handler_import_external_video(
    state: axum::extract::State<State>,
    Json(param): Json<ImportExternalVideoRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    import_external_video(
        state.0,
        param.event_id.clone(),
        param.file_path.clone(),
        param.title,
        param.room_id,
    )
    .await?;
    Ok(Json(ApiResponse::success(param.event_id)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetFileSizeRequest {
    file_path: String,
}

async fn handler_generate_whole_clip(
    state: axum::extract::State<State>,
    Json(param): Json<GenerateWholeClipParams>,
) -> Result<Json<ApiResponse<TaskRow>>, ApiError> {
    let task = generate_whole_clip(
        state.0,
        param.encode_danmu,
        param.platform,
        param.room_id,
        param.parent_id,
        param.selected_live_ids,
        param.output_name,
        param.render_settings,
    )
    .await?;
    Ok(Json(ApiResponse::success(task)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetArchivesByParentIdRequest {
    platform: String,
    room_id: String,
    parent_id: String,
}

async fn handler_get_archives_by_parent_id(
    state: axum::extract::State<State>,
    Json(param): Json<GetArchivesByParentIdRequest>,
) -> Result<Json<ApiResponse<Vec<RecordRow>>>, ApiError> {
    let archives =
        get_archives_by_parent_id(state.0, param.platform, param.room_id, param.parent_id).await?;
    Ok(Json(ApiResponse::success(archives)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateDanmuAssOptionsRequest {
    font_size: f64,
    opacity: f64,
    display_area: Option<DanmuDisplayArea>,
}

async fn handler_update_danmu_ass_options(
    state: axum::extract::State<State>,
    Json(param): Json<UpdateDanmuAssOptionsRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    update_danmu_ass_options(state.0, param.font_size, param.opacity, param.display_area).await?;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchImportExternalVideosRequest {
    event_id: String,
    file_paths: Vec<String>,
    room_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportProgressResponse {
    task_id: Option<String>,
    file_name: Option<String>,
    file_size: Option<u64>,
    message: Option<String>,
    status: Option<String>,
    created_at: Option<String>,
}

async fn handler_get_file_size(
    _state: axum::extract::State<State>,
    Json(param): Json<GetFileSizeRequest>,
) -> Result<Json<ApiResponse<u64>>, ApiError> {
    let file_size = get_file_size(param.file_path).await?;
    Ok(Json(ApiResponse::success(file_size)))
}

async fn handler_batch_import_external_videos(
    state: axum::extract::State<State>,
    Json(param): Json<BatchImportExternalVideosRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    batch_import_external_videos(
        state.0,
        param.event_id.clone(),
        param.file_paths,
        param.room_id,
    )
    .await?;
    Ok(Json(ApiResponse::success(param.event_id)))
}

async fn handler_get_import_progress(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Option<ImportProgressResponse>>>, ApiError> {
    let progress = get_import_progress(state.0).await?;

    if let Some(progress_data) = progress {
        let response = ImportProgressResponse {
            task_id: progress_data
                .get("task_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            file_name: progress_data
                .get("file_name")
                .and_then(|v| v.as_str())
                .map(String::from),
            file_size: progress_data.get("file_size").and_then(|v| v.as_u64()),
            message: progress_data
                .get("message")
                .and_then(|v| v.as_str())
                .map(String::from),
            status: progress_data
                .get("status")
                .and_then(|v| v.as_str())
                .map(String::from),
            created_at: progress_data
                .get("created_at")
                .and_then(|v| v.as_str())
                .map(String::from),
        };
        Ok(Json(ApiResponse::success(Some(response))))
    } else {
        Ok(Json(ApiResponse::success(None)))
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadFilesResponse {
    uploaded_files: Vec<UploadedFileInfo>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadedFileInfo {
    file_path: String,
    original_name: String,
    size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadAndImportResponse {
    event_id: String,
    uploaded_files: Vec<UploadedFileInfo>,
}

impl UploadAndImportResponse {
    fn new(uploaded_files: Vec<UploadedFileInfo>) -> Self {
        Self {
            event_id: format!("upload_import_{}", uuid::Uuid::new_v4()),
            uploaded_files,
        }
    }
}

// 多文件上传处理器
async fn handler_upload_files(
    state: axum::extract::State<State>,
    multipart: Multipart,
) -> Result<Json<ApiResponse<UploadFilesResponse>>, ApiError> {
    if state.readonly {
        return Err(ApiError("Server is in readonly mode".to_string()));
    }
    let batch = receive_batch_upload(&state.temp_storage, multipart, None).await?;
    let (uploaded_files, _) = batch.retain()?;

    Ok(Json(ApiResponse::success(UploadFilesResponse {
        uploaded_files,
    })))
}

// 批量上传并直接导入的处理器
async fn handler_upload_and_import_files(
    state: axum::extract::State<State>,
    multipart: Multipart,
) -> Result<Json<ApiResponse<UploadAndImportResponse>>, ApiError> {
    if state.readonly {
        return Err(ApiError("Server is in readonly mode".to_string()));
    }
    let batch = receive_batch_upload(&state.temp_storage, multipart, Some("files")).await?;
    if batch.files.is_empty() {
        return Err(ApiError("没有上传任何文件".to_string()));
    }
    let (uploaded_files, room_id) = batch.retain()?;

    let file_paths: Vec<String> = uploaded_files.iter().map(|f| f.file_path.clone()).collect();
    let response = UploadAndImportResponse::new(uploaded_files);
    let event_id = response.event_id.clone();

    // 异步执行批量导入，不阻塞响应
    let state_clone = state.0.clone();
    tokio::spawn(async move {
        if let Err(e) =
            batch_import_external_videos(state_clone, event_id, file_paths, room_id).await
        {
            log::error!("批量导入上传文件失败: {}", e);
        }
    });

    Ok(Json(ApiResponse::success(response)))
}

/// A complete request remains guarded until the handler accepts it. Dropping
/// this value or cancelling reception removes every file, not just the last one.
struct PendingBatchUpload {
    directory: tempfile::TempDir,
    session: crate::temp_storage::TempStorage,
    files: Vec<UploadedFileInfo>,
    room_id: String,
}

impl PendingBatchUpload {
    /// Publish the complete batch atomically; returned paths belong to the
    /// session and remain usable by imports after the HTTP request has ended.
    fn retain(mut self) -> Result<(Vec<UploadedFileInfo>, String), ApiError> {
        if !self.files.is_empty() {
            let destination = self
                .session
                .root()
                .join("uploads")
                .join(uuid::Uuid::new_v4().to_string());
            for file in &mut self.files {
                // During reception file_path contains only the generated name.
                file.file_path = destination
                    .join(&file.file_path)
                    .to_string_lossy()
                    .into_owned();
            }
            std::fs::rename(self.directory.path(), destination)
                .map_err(|e| format!("保存上传文件失败: {e}"))?;
            // No await after publishing: cancellation cannot leave a partly
            // accepted batch. The guard's old hidden path no longer exists.
        }
        Ok((self.files, self.room_id))
    }
}

/// Both upload paths add a UUID after sanitizing. Budget the whole component
/// in UTF-8 bytes and keep the extension used to select the media importer.
fn upload_filename(sanitized: &str) -> String {
    const MAX_BYTES: usize = 255;
    let mut name = format!("{}_", uuid::Uuid::new_v4());
    let available = MAX_BYTES - name.len();
    let (stem, extension) = sanitized
        .rfind('.')
        .map(|dot| sanitized.split_at(dot))
        .filter(|(_, ext)| ext.len() <= available)
        .unwrap_or((sanitized, ""));
    name.push_str(&stem[..stem.floor_char_boundary(available - extension.len())]);
    name.push_str(extension);
    name
}

/// `file_field` preserves the endpoints' existing field selection: standalone
/// uploads accept any file field, while upload-and-import accepts only `files`.
async fn receive_batch_upload(
    session: &crate::temp_storage::TempStorage,
    mut multipart: Multipart,
    file_field: Option<&str>,
) -> Result<PendingBatchUpload, ApiError> {
    let uploads = session.root().join("uploads");
    tokio::fs::create_dir_all(&uploads)
        .await
        .map_err(|e| format!("创建上传目录失败: {e}"))?;
    let directory = tempfile::Builder::new()
        .prefix(".upload-batch-")
        .tempdir_in(&uploads)
        .map_err(|e| format!("创建上传目录失败: {e}"))?;
    let mut batch = PendingBatchUpload {
        directory,
        session: session.clone(),
        files: Vec::new(),
        room_id: String::new(),
    };
    while let Some(mut field) = multipart.next_field().await? {
        if file_field.is_some() && field.name() == Some("room_id") {
            // Only file contents may be large. Don't buffer an entire upload
            // in memory if it is sent under the metadata field name.
            let mut room_id = Vec::new();
            while let Some(chunk) = field.chunk().await? {
                if room_id.len() + chunk.len() > 1024 {
                    return Err(ApiError("直播间 ID 过长".into()));
                }
                room_id.extend_from_slice(&chunk);
            }
            batch.room_id = String::from_utf8_lossy(&room_id).into_owned();
            continue;
        }
        if file_field.is_some_and(|expected| field.name() != Some(expected)) {
            continue;
        }
        let Some(original_name) = field.file_name().map(str::to_owned) else {
            continue;
        };
        let extension = std::path::Path::new(&original_name)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_lowercase();
        let supported_extensions = ["mp4", "mkv", "avi", "mov", "wmv", "flv", "m4v", "webm"];
        if !supported_extensions.contains(&extension.as_str()) {
            return Err(ApiError(format!(
                "不支持的文件格式: {}。支持的格式: {}",
                extension,
                supported_extensions.join(", ")
            )));
        }
        let name = upload_filename(&sanitize_filename_advanced(&original_name, None));
        // Creating a directory entry must finish before cancellation can drop
        // the batch guard. Tokio's blocking create task can otherwise outlive
        // this future and race TempDir's cleanup. Keep payload writes async.
        let file = std::fs::File::create_new(batch.directory.path().join(&name))
            .map_err(|e| format!("创建文件失败: {e}"))?;
        let mut file = tokio::fs::File::from_std(file);
        let mut size = 0u64;
        while let Some(chunk) = field.chunk().await? {
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|e| format!("写入文件失败: {e}"))?;
            size += chunk.len() as u64;
        }
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|e| format!("刷新文件缓冲区失败: {e}"))?;
        batch.files.push(UploadedFileInfo {
            file_path: name,
            original_name,
            size,
        });
    }
    Ok(batch)
}

#[cfg(test)]
mod batch_upload_tests {
    use super::*;
    use crate::temp_storage::TempStorage;
    use axum::{body::Body, extract::FromRequest, http::Request};

    async fn multipart(body: Body) -> Multipart {
        Multipart::from_request(
            Request::builder()
                .header("content-type", "multipart/form-data; boundary=batch")
                .body(body)
                .unwrap(),
            &(),
        )
        .await
        .unwrap()
    }

    fn file(name: &str, content: &str) -> String {
        format!(
            "--batch\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\n\r\n{content}\r\n"
        )
    }

    fn assert_no_uploads(session: &TempStorage) {
        assert_eq!(
            std::fs::read_dir(session.root().join("uploads"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn upload_import_batches_have_independent_progress_ids() {
        let batch = || {
            UploadAndImportResponse::new(vec![UploadedFileInfo {
                file_path: "video.mp4".into(),
                original_name: "video.mp4".into(),
                size: 42,
            }])
        };
        let first = batch();
        let second = batch();
        assert_ne!(first.event_id, second.event_id);
        assert!(first.event_id.starts_with("upload_import_"));
        let json = serde_json::to_value(&first).unwrap();
        assert_eq!(json["eventId"], first.event_id);
        assert_eq!(json["uploadedFiles"][0]["filePath"], "video.mp4");
    }

    #[tokio::test]
    async fn complete_batches_keep_unique_files_until_session_cleanup() {
        for file_field in [None, Some("files")] {
            let session = TempStorage::new().unwrap();
            let body = format!(
                "{}{}--batch\r\nContent-Disposition: form-data; name=\"room_id\"\r\n\r\n42\r\n--batch--\r\n",
                file("../video.mp4", "first"),
                file("../video.mp4", "second"),
            );
            let batch =
                receive_batch_upload(&session, multipart(Body::from(body)).await, file_field)
                    .await
                    .unwrap();
            let (files, room) = batch.retain().unwrap();
            assert_eq!(room, if file_field.is_some() { "42" } else { "" });
            assert_eq!(files.len(), 2);
            assert_ne!(files[0].file_path, files[1].file_path);
            for (file, expected) in files.iter().zip(["first", "second"]) {
                assert!(std::path::Path::new(&file.file_path)
                    .starts_with(session.root().join("uploads")));
                assert_eq!(std::fs::read_to_string(&file.file_path).unwrap(), expected);
                assert_eq!(file.size, expected.len() as u64);
                assert_eq!(file.original_name, "../video.mp4");
                assert!(!file.file_path.contains(".upload-batch-"));
            }
            let lease = session.clone();
            drop(session);
            assert!(std::path::Path::new(&files[0].file_path).exists());
            drop(lease);
            assert!(!std::path::Path::new(&files[0].file_path).exists());
        }
    }

    #[tokio::test]
    async fn batch_upload_bounds_the_stored_name_but_keeps_the_original() {
        let session = TempStorage::new().unwrap();
        let original = format!("{}.webm", "录".repeat(80));
        let body = format!("{}--batch--\r\n", file(&original, "video"));
        let batch =
            receive_batch_upload(&session, multipart(Body::from(body)).await, Some("files"))
                .await
                .unwrap();
        let (files, _) = batch.retain().unwrap();
        assert_eq!(files[0].original_name, original);
        let path = std::path::Path::new(&files[0].file_path);
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.len() <= 255);
        assert!(name.ends_with("录.webm"));
        assert_eq!(std::fs::read(path).unwrap(), b"video");
    }

    #[tokio::test]
    async fn failed_batches_remove_completed_and_partial_files() {
        for file_field in [None, Some("files")] {
            for suffix in [
                file("partial.mp4", "truncated"),
                format!("{}--batch--\r\n", file("unsupported.txt", "invalid")),
                "--batch\r\nContent-Disposition: form-data; name=\"room_id\"\r\n\r\ntruncated"
                    .to_string(),
            ] {
                let session = TempStorage::new().unwrap();
                let body = format!("{}{suffix}", file("complete.mp4", "video"));
                assert!(receive_batch_upload(
                    &session,
                    multipart(Body::from(body)).await,
                    file_field
                )
                .await
                .is_err());
                assert_no_uploads(&session);
            }
        }
    }

    #[tokio::test]
    async fn dropping_an_unaccepted_batch_removes_its_files() {
        let session = TempStorage::new().unwrap();
        let body = format!("{}--batch--\r\n", file("video.mp4", "video"));
        let batch = receive_batch_upload(&session, multipart(Body::from(body)).await, None)
            .await
            .unwrap();
        assert!(batch.directory.path().is_dir());
        drop(batch);
        assert_no_uploads(&session);
    }

    #[tokio::test]
    async fn cancelling_a_batch_request_removes_all_staged_files() {
        let session = TempStorage::new().unwrap();
        let reading = std::sync::Arc::new(tokio::sync::Notify::new());
        let signal = reading.clone();
        let mut prefix = Some(format!(
            "{}{}",
            file("complete.mp4", "video"),
            file("partial.mp4", "partial")
        ));
        let body = Body::from_stream(futures::stream::poll_fn(move |_| {
            if let Some(prefix) = prefix.take() {
                std::task::Poll::Ready(Some(Ok::<_, std::io::Error>(prefix)))
            } else {
                signal.notify_one();
                std::task::Poll::Pending
            }
        }));
        let request = multipart(body).await;
        let lease = session.clone();
        let task =
            tokio::spawn(async move { receive_batch_upload(&lease, request, Some("files")).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), reading.notified())
            .await
            .unwrap();
        task.abort();
        assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        assert_no_uploads(&session);
    }

    #[test]
    fn file_creation_finishes_before_cancellation_can_run() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            for file_field in [None, Some("files")] {
                let session = TempStorage::new().unwrap();
                let (release, wait) = tokio::sync::oneshot::channel::<()>();
                let mut wait = Some(wait);
                let reading = std::sync::Arc::new(tokio::sync::Notify::new());
                let signal = reading.clone();
                let body = Body::from_stream(futures::stream::poll_fn(move |_| {
                    if let Some(wait) = wait.take() {
                        // Occupy the only blocking worker after upload-directory
                        // setup but before the first file can be created.
                        tokio::task::spawn_blocking(move || {
                            let _ = wait.blocking_recv();
                        });
                        std::task::Poll::Ready(Some(Ok::<_, std::io::Error>(format!(
                            "{}--batch--\r\n",
                            file("video.mp4", "video")
                        ))))
                    } else {
                        signal.notify_one();
                        std::task::Poll::Pending
                    }
                }));
                let request = multipart(body).await;
                let lease = session.clone();
                let task =
                    tokio::spawn(
                        async move { receive_batch_upload(&lease, request, file_field).await },
                    );
                tokio::time::timeout(std::time::Duration::from_secs(5), reading.notified())
                    .await
                    .unwrap();
                let directory = std::fs::read_dir(session.root().join("uploads"))
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                let staged_files = std::fs::read_dir(directory).unwrap().count();
                task.abort();
                assert!(matches!(task.await, Err(error) if error.is_cancelled()));
                drop(release);
                // Drain queued filesystem work before checking for late files.
                tokio::task::spawn_blocking(|| {}).await.unwrap();
                assert_eq!(staged_files, 1, "file creation must not be detached");
                assert_no_uploads(&session);
            }
        });
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsoleLogRequest {
    level: String,
    message: String,
}

async fn handler_get_disk_info() -> Result<Json<ApiResponse<Vec<StoragePoolInfo>>>, ApiError> {
    let disk_info = get_disk_info()
        .await
        .map_err(|_| "Failed to get disk info")?;
    Ok(Json(ApiResponse::success(disk_info)))
}

async fn handler_console_log(
    state: axum::extract::State<State>,
    Json(param): Json<ConsoleLogRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    let _ = console_log(state.0, &param.level, &param.message).await;
    Ok(Json(ApiResponse::success(())))
}

#[derive(Debug, Deserialize)]
struct SubmitFeedbackRequest {
    message: String,
    email: Option<String>,
    screenshot: Option<String>,
}

async fn handler_submit_feedback(
    state: axum::extract::State<State>,
    Json(param): Json<SubmitFeedbackRequest>,
) -> Result<Json<ApiResponse<FeedbackReceipt>>, ApiError> {
    let receipt = submit_feedback(state.0, param.message, param.email, param.screenshot).await?;
    Ok(Json(ApiResponse::success(receipt)))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportDanmuRequest {
    options: ExportDanmuOptions,
}

async fn handler_export_danmu(
    state: axum::extract::State<State>,
    Json(params): Json<ExportDanmuRequest>,
) -> Result<Json<ApiResponse<String>>, ApiError> {
    let result = export_danmu(state.0, params.options).await?;
    Ok(Json(ApiResponse::success(result)))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteTaskRequest {
    id: String,
}

async fn handler_delete_task(
    state: axum::extract::State<State>,
    Json(params): Json<DeleteTaskRequest>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    delete_task(state.0, &params.id).await?;
    Ok(Json(ApiResponse::success(())))
}

async fn handler_get_tasks(
    state: axum::extract::State<State>,
) -> Result<Json<ApiResponse<Vec<TaskRow>>>, ApiError> {
    let tasks = get_tasks(state.0).await?;
    Ok(Json(ApiResponse::success(tasks)))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListFolderRequest {
    path: String,
}

async fn handler_list_folder(
    state: axum::extract::State<State>,
    Json(params): Json<ListFolderRequest>,
) -> Result<Json<ApiResponse<Vec<String>>>, ApiError> {
    let result = list_folder(state.0, params.path).await?;
    Ok(Json(ApiResponse::success(result)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileUploadResponse {
    file_path: String,
    file_name: String,
    file_size: u64,
}

async fn handler_upload_file(
    state: axum::extract::State<State>,
    multipart: Multipart,
) -> Result<Json<ApiResponse<FileUploadResponse>>, ApiError> {
    if state.readonly {
        return Err(ApiError("Server is in readonly mode".to_string()));
    }

    receive_upload(&state.temp_storage, multipart)
        .await
        .map(|upload| Json(ApiResponse::success(upload)))
}

/// Keep the partial file guarded until the entire multipart request succeeds.
/// A completed file belongs to the session, not the request: imports and queued
/// submissions may use its absolute filePath much later.
async fn receive_upload(
    temp_storage: &crate::temp_storage::TempStorage,
    mut multipart: Multipart,
) -> Result<FileUploadResponse, ApiError> {
    let mut file_name = String::new();
    let mut staged_file: Option<tempfile::TempPath> = None;
    let mut file_size = 0u64;

    while let Some(mut field) = multipart.next_field().await? {
        let name = field.name().unwrap_or("").to_string();

        match name.as_str() {
            "file" => {
                if staged_file.is_some() {
                    return Err(ApiError("Only one file can be uploaded".to_string()));
                }
                let sanitized = sanitize_filename::sanitize_with_options(
                    field.file_name().unwrap_or("upload"),
                    sanitize_filename::Options {
                        truncate: false, // Budget the prefix and extension together below.
                        ..Default::default()
                    },
                );
                file_name = upload_filename(&sanitized);
                let upload_dir = temp_storage.root().join("uploads");
                tokio::fs::create_dir_all(&upload_dir)
                    .await
                    .map_err(|e| e.to_string())?;
                // Hidden partials cannot be fetched through /cache.
                let partial = tempfile::Builder::new()
                    .prefix(".upload-")
                    .tempfile_in(&upload_dir)
                    .map_err(|e| format!("创建文件失败: {}", e))?;
                let (file, guard) = partial.into_parts();
                staged_file = Some(guard);
                let mut file = tokio::fs::File::from_std(file);

                while let Some(chunk) = field.chunk().await? {
                    tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                        .await
                        .map_err(|e| format!("写入文件失败: {}", e))?;
                    file_size += chunk.len() as u64;
                }

                tokio::io::AsyncWriteExt::flush(&mut file)
                    .await
                    .map_err(|e| format!("刷新文件缓冲区失败: {}", e))?;
            }
            "roomId" => {
                // The room is selected at import time, not during staging.
                while field.chunk().await?.is_some() {}
            }
            _ => {}
        }
    }

    let Some(staged_file) = staged_file else {
        return Err(ApiError("No file uploaded".to_string()));
    };
    let file_path = temp_storage.root().join("uploads").join(&file_name);
    staged_file
        .persist_noclobber(&file_path)
        .map_err(|e| format!("保存上传文件失败: {e}"))?;
    let file_path_str = file_path.to_string_lossy().to_string();

    log::info!("File uploaded: {} ({} bytes)", file_path_str, file_size);

    Ok(FileUploadResponse {
        file_path: file_path_str,
        file_name,
        file_size,
    })
}

#[cfg(test)]
mod session_upload_tests {
    use super::*;
    use crate::temp_storage::TempStorage;
    use axum::{body::Body, extract::FromRequest, http::Request};

    async fn multipart(body: String) -> Multipart {
        Multipart::from_request(
            Request::builder()
                .header(
                    "content-type",
                    "multipart/form-data; boundary=test-boundary",
                )
                .body(Body::from(body))
                .unwrap(),
            &(),
        )
        .await
        .unwrap()
    }

    fn file_field(name: &str, content: &str) -> String {
        format!(
            "--test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n{content}\r\n"
        )
    }

    #[tokio::test]
    async fn completed_upload_survives_request_until_last_session_owner_drops() {
        let session = TempStorage::new().unwrap();
        let body = format!(
            "{}--test-boundary--\r\n",
            file_field("../video.mp4", "video")
        );
        let upload = receive_upload(&session, multipart(body.clone()).await)
            .await
            .unwrap();
        let other = receive_upload(&session, multipart(body).await)
            .await
            .unwrap();
        assert_ne!(upload.file_path, other.file_path);
        assert_eq!(upload.file_size, 5);
        assert_eq!(std::fs::read_to_string(&upload.file_path).unwrap(), "video");
        assert_eq!(
            std::path::Path::new(&upload.file_path).parent().unwrap(),
            session.root().join("uploads")
        );
        assert!(!upload.file_name.contains(['/', '\\']));
        let json = serde_json::to_value(&upload).unwrap();
        assert!(json.get("filePath").is_some());
        assert!(json.get("fileName").is_some());
        assert!(json.get("fileSize").is_some());
        let lease = session.clone();
        drop(session);
        assert!(std::path::Path::new(&upload.file_path).is_file());
        drop(lease);
        assert!(!std::path::Path::new(&upload.file_path).exists());
    }

    #[tokio::test]
    async fn single_upload_accounts_for_the_uuid_before_truncating_the_stem() {
        let session = TempStorage::new().unwrap();
        for original in [
            format!("{}.mp4", "a".repeat(214)),
            format!("{}.mp4", "a".repeat(215)),
            format!("{}.MP4", "录".repeat(100)),
        ] {
            let body = format!("{}--test-boundary--\r\n", file_field(&original, "video"));
            let upload = receive_upload(&session, multipart(body).await)
                .await
                .unwrap();
            assert!(upload.file_name.len() <= 255);
            let (id, stored) = upload.file_name.split_once('_').unwrap();
            assert!(uuid::Uuid::parse_str(id).is_ok());
            if original.ends_with(".MP4") {
                assert_eq!(stored, format!("{}.MP4", "录".repeat(71)));
            } else {
                assert_eq!(stored, format!("{}.mp4", "a".repeat(214)));
            }
            assert_eq!(std::fs::read(upload.file_path).unwrap(), b"video");
        }
    }

    #[tokio::test]
    async fn malformed_or_multiple_file_requests_remove_all_partial_artifacts() {
        for body in [
            file_field("partial.mp4", "truncated"),
            format!(
                "{}--test-boundary\r\nContent-Disposition: form-data; name=\"roomId\"\r\n\r\ntruncated",
                file_field("complete.mp4", "video")
            ),
            format!(
                "{}{}--test-boundary--\r\n",
                file_field("first.mp4", "video"),
                file_field("second.mp4", "other")
            ),
        ] {
            let session = TempStorage::new().unwrap();
            assert!(receive_upload(&session, multipart(body).await).await.is_err());
            let uploads = session.root().join("uploads");
            assert!(!uploads.exists() || std::fs::read_dir(uploads).unwrap().count() == 0);
        }
    }
}

async fn handler_hls(
    state: axum::extract::State<State>,
    Path(uri): Path<String>,
    query: Option<Query<std::collections::HashMap<String, String>>>,
) -> Result<impl IntoResponse, StatusCode> {
    let path_segs: Vec<&str> = uri.split('/').collect();

    if path_segs.len() < 4 {
        return Err(StatusCode::NOT_FOUND);
    }

    let filename = path_segs[3];

    let query_str = query
        .map(|q| {
            q.0.iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect::<Vec<String>>()
                .join("&")
        })
        .unwrap_or_default();
    let uri_with_query = format!("{}?{}", uri, query_str);

    let hls = fetch_hls(state.0, uri_with_query)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    // Set appropriate content type based on file extension
    let content_type = match filename.split('.').next_back() {
        Some("m3u8") => "application/vnd.apple.mpegurl",
        Some("ts") => "video/mp2t",
        Some("aac") => "audio/aac",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("m4s") => "video/iso.segment",
        _ => "application/octet-stream",
    };

    // Create response with necessary headers
    let mut response =
        axum::response::Response::<axum::body::Body>::new(axum::body::Body::from(hls));
    let headers = response.headers_mut();

    // Set content type
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(content_type),
    );

    // Only set cache control for m3u8 files
    if filename.ends_with(".m3u8") {
        headers.insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        );
        headers.insert(
            axum::http::header::PRAGMA,
            axum::http::HeaderValue::from_static("no-cache"),
        );
        headers.insert(
            axum::http::header::EXPIRES,
            axum::http::HeaderValue::from_static("0"),
        );
    }

    Ok(response)
}

const MAX_BODY_SIZE: usize = 10 * 1024 * 1024 * 1024;
const MAX_UPLOAD_GIB: usize = 100;
const MAX_UPLOAD_BODY_SIZE: usize = MAX_UPLOAD_GIB * 1024 * 1024 * 1024;

fn upload_routes(readonly: bool) -> Router<State> {
    let mut routes = Router::new().route("/api/upload_file", post(handler_upload_file));
    if !readonly {
        routes = routes
            .route("/api/upload_files", post(handler_upload_files))
            .route(
                "/api/upload_and_import_files",
                post(handler_upload_and_import_files),
            );
    }
    // These handlers stream files to disk. Replace the general extractor limit
    // only here, rejecting oversized Content-Length before staging any bytes
    // and still enforcing the total request limit on chunked uploads.
    routes
        .layer(DefaultBodyLimit::disable())
        .layer(RequestBodyLimitLayer::new(MAX_UPLOAD_BODY_SIZE))
}

async fn api_router(state: State, access: ApiAccess) -> Router {
    // In headless/Docker mode, serve cache and output from the same port (3000) so they are
    // reachable when only one port is exposed. These routes must be registered before "/".
    //
    let mut app = crate::material_assets::router(state.config.clone(), state.temp_storage.clone())
        .nest_service(
            "/cache",
            crate::recording_assets::cache_router(
                state.recorder_manager.clone(),
                state.temp_storage.clone(),
            ),
        )
        // Serve static files from dist directory
        .nest_service("/", ServeDir::new("./dist"))
        // Account commands
        .route(
            "/api/preview_storage_transfer",
            post(handler_preview_storage_transfer),
        )
        .route("/api/get_accounts", post(handler_get_accounts))
        .route("/api/get_account_count", post(handler_get_account_count));

    // Only add add/remove routes if not in readonly mode
    if !state.readonly {
        app = app
            .route("/api/update_mcp_server", post(handler_update_mcp_server))
            .route("/api/set_storage_config", post(handler_set_storage_config))
            .route(
                "/api/start_storage_transfer",
                post(handler_start_storage_transfer),
            )
            .route(
                "/api/set_recorder_storage",
                post(handler_set_recorder_storage),
            )
            .route(
                "/api/set_recorder_audio_only",
                post(handler_set_recorder_audio_only),
            )
            // Sends the operator's logs, so viewers of a readonly server cannot.
            .route("/api/submit_feedback", post(handler_submit_feedback))
            .route("/api/get_qr", post(handler_get_qr))
            .route("/api/get_qr_status", post(handler_get_qr_status))
            .route("/api/add_account", post(handler_add_account))
            .route("/api/remove_account", post(handler_remove_account))
            .route(
                "/api/update_whisper_model",
                post(handler_update_whisper_model),
            )
            .route(
                "/api/update_subtitle_setting",
                post(handler_update_subtitle_setting),
            )
            .route(
                "/api/update_clip_name_format",
                post(handler_update_clip_name_format),
            )
            .route("/api/add_recorder", post(handler_add_recorder))
            .route("/api/get_rtmp_ingest", post(handler_get_rtmp_ingest))
            .route("/api/remove_recorder", post(handler_remove_recorder))
            .route("/api/delete_archive", post(handler_delete_archive))
            .route("/api/delete_archives", post(handler_delete_archives))
            .route("/api/send_danmaku", post(handler_send_danmaku))
            .route("/api/set_enable", post(handler_set_enable))
            .route("/api/upload_procedure", post(handler_upload_procedure))
            .route("/api/cancel", post(handler_cancel))
            .route("/api/delete_video", post(handler_delete_video))
            .route(
                "/api/generate_video_subtitle",
                post(handler_generate_video_subtitle),
            )
            .route(
                "/api/generate_archive_subtitle",
                post(handler_generate_archive_subtitle),
            )
            .route("/api/update_video_cover", post(handler_update_video_cover))
            .route("/api/update_video_note", post(handler_update_video_note))
            .route(
                "/api/encode_video_subtitle",
                post(handler_encode_video_subtitle),
            )
            .route(
                "/api/import_external_video",
                post(handler_import_external_video),
            )
            .route(
                "/api/generate_whole_clip",
                post(handler_generate_whole_clip),
            )
            .route("/api/update_notify", post(handler_update_notify))
            .route(
                "/api/update_status_check_interval",
                post(handler_update_status_check_interval),
            )
            .route(
                "/api/update_stream_ipv4_only",
                post(handler_update_stream_ipv4_only),
            )
            .route(
                "/api/update_whisper_prompt",
                post(handler_update_whisper_prompt),
            )
            .route(
                "/api/update_subtitle_generator_type",
                post(handler_update_subtitle_generator_type),
            )
            .route(
                "/api/update_transcribe_credentials",
                post(handler_update_transcribe_credentials),
            )
            .route(
                "/api/update_powerlive_hotwords",
                post(handler_update_powerlive_hotwords),
            )
            .route(
                "/api/update_powerlive_sentence_max_length",
                post(handler_update_powerlive_sentence_max_length),
            )
            .route(
                "/api/update_openai_api_endpoint",
                post(handler_update_openai_api_endpoint),
            )
            .route(
                "/api/update_openai_api_key",
                post(handler_update_openai_api_key),
            )
            .route(
                "/api/update_auto_generate",
                post(handler_update_auto_generate),
            )
            .route(
                "/api/update_whisper_language",
                post(handler_update_whisper_language),
            )
            .route("/api/update_webhook_url", post(handler_update_webhook_url))
            .route(
                "/api/update_danmu_ass_options",
                post(handler_update_danmu_ass_options),
            )
            .route("/api/update_llm_config", post(handler_update_llm_config))
            .route(
                "/api/generate_archive_summary",
                post(handler_generate_archive_summary),
            )
            .route(
                "/api/delete_archive_summary",
                post(handler_delete_archive_summary),
            )
            .route(
                "/api/batch_import_external_videos",
                post(handler_batch_import_external_videos),
            )
            .route(
                "/api/get_import_progress",
                post(handler_get_import_progress),
            )
            .route("/api/create_project", post(handler_create_project))
            .route(
                "/api/update_project_info",
                post(handler_update_project_info),
            )
            .route(
                "/api/update_project_timeline",
                post(handler_update_project_timeline),
            )
            .route(
                "/api/update_project_output_settings",
                post(handler_update_project_output_settings),
            )
            .route(
                "/api/update_upload_render_settings",
                post(handler_update_upload_render_settings),
            )
            .route("/api/delete_project", post(handler_delete_project))
            .route("/api/export_project", post(handler_export_project))
            .route("/api/create_upload", post(handler_create_upload))
            .route("/api/preview_upload", post(handler_preview_upload))
            .route(
                "/api/get_upload_archives",
                post(handler_get_upload_archives),
            )
            .route("/api/get_upload_seasons", post(handler_get_upload_seasons))
            .route("/api/save_upload_draft", post(handler_save_upload_draft))
            .route(
                "/api/design_upload_cover",
                post(handler_design_upload_cover),
            )
            .route("/api/update_upload", post(handler_update_upload))
            .route(
                "/api/update_upload_cover",
                post(handler_update_upload_cover),
            )
            // Same route the web invoker derives for the cover suggestion.
            .route(
                "/api/suggest_upload_cover",
                post(handler_suggest_upload_cover),
            )
            .route(
                "/api/update_upload_danmu",
                post(handler_update_upload_danmu),
            )
            .route("/api/delete_upload", post(handler_delete_upload))
            .route(
                "/api/delete_recording_screenshot",
                post(handler_delete_recording_screenshot),
            )
            .route(
                "/api/save_recording_screenshot",
                post(handler_save_recording_screenshot)
                    .layer(DefaultBodyLimit::max(97 * 1024 * 1024)),
            )
            .route("/api/add_cover_sticker", post(handler_add_cover_sticker))
            .route("/api/import_audio_file", post(handler_import_audio_file))
            .route("/api/rename_audio_file", post(handler_rename_audio_file))
            .route("/api/delete_audio_file", post(handler_delete_audio_file))
            .route(
                "/api/delete_cover_sticker",
                post(handler_delete_cover_sticker),
            )
            .route("/api/post_upload", post(handler_post_upload))
            // Brings the operator's window to the settings, so viewers cannot.
            .route("/api/request_settings", post(handler_request_settings))
            .route("/api/generate_materials", post(handler_generate_materials));
    } else {
        log::info!("Running in readonly mode, some api routes are disabled");
    }

    app = app
        // Config commands
        .route("/api/get_config", post(handler_get_config))
        .route(
            "/api/get_powerlive_status",
            post(handler_get_powerlive_status),
        )
        .route(
            "/api/get_storage_initialization_status",
            post(handler_get_storage_initialization_status),
        )
        .route(
            "/api/get_storage_catalog_status",
            post(handler_get_storage_catalog_status),
        )
        // A readonly server opens a catalog reader; sync refreshes only its
        // local index, never imports metadata or cleans up storage objects.
        .route(
            "/api/sync_storage_catalog",
            post(handler_sync_storage_catalog),
        )
        .route(
            "/api/get_mcp_server_status",
            post(handler_get_mcp_server_status),
        )
        .route("/api/get_llm_config", post(handler_get_llm_config))
        .route("/api/get_static_port", post(handler_get_static_port))
        // Message commands
        .route("/api/get_messages", post(handler_get_messages))
        .route("/api/read_message", post(handler_read_message))
        .route("/api/delete_message", post(handler_delete_message))
        // Recorder commands
        .route("/api/get_recorder_list", post(handler_get_recorder_list))
        .route("/api/get_room_info", post(handler_get_room_info))
        .route(
            "/api/get_recorder_status",
            post(handler_get_recorder_status),
        )
        .route("/api/get_archives", post(handler_get_archives))
        .route("/api/get_archive", post(handler_get_archive))
        .route(
            "/api/get_archives_by_parent_id",
            post(handler_get_archives_by_parent_id),
        )
        .route(
            "/api/get_archive_disk_usage",
            post(handler_get_archive_disk_usage),
        )
        .route(
            "/api/get_archive_subtitle",
            post(handler_get_archive_subtitle),
        )
        .route(
            "/api/get_archive_summary",
            post(handler_get_archive_summary),
        )
        .route(
            "/api/get_archive_summary_statuses",
            post(handler_get_archive_summary_statuses),
        )
        .route("/api/get_danmu_record", post(handler_get_danmu_record))
        .route("/api/get_total_length", post(handler_get_total_length))
        .route(
            "/api/get_today_record_count",
            post(handler_get_today_record_count),
        )
        .route("/api/get_recent_record", post(handler_get_recent_record))
        // Video commands
        .route("/api/clip_range", post(handler_clip_range))
        .route("/api/get_video", post(handler_get_video))
        .route("/api/get_videos", post(handler_get_videos))
        .route("/api/get_video_cover", post(handler_get_video_cover))
        .route("/api/get_all_videos", post(handler_get_all_videos))
        .route("/api/get_projects", post(handler_get_projects))
        .route("/api/get_media_list_item", post(handler_media_list_item))
        .route("/api/get_project", post(handler_get_project))
        .route("/api/get_uploads", post(handler_get_uploads))
        .route("/api/get_upload", post(handler_get_upload))
        .route("/api/get_cover_stickers", post(handler_get_cover_stickers))
        .route(
            "/api/list_recording_screenshots",
            post(handler_list_recording_screenshots),
        )
        .route("/api/get_material_usage", post(handler_get_material_usage))
        .route("/api/get_material_peaks", post(handler_get_material_peaks))
        .route("/api/get_audio_files", post(handler_get_audio_files))
        .route("/api/get_audio_usage", post(handler_get_audio_usage))
        .route("/api/get_audio_peaks", post(handler_get_audio_peaks))
        .route(
            "/api/get_project_frame_rate",
            post(handler_get_project_frame_rate),
        )
        .route("/api/get_material_danmu", post(handler_get_material_danmu))
        .route("/api/get_video_typelist", post(handler_get_video_typelist))
        .route("/api/get_video_subtitle", post(handler_get_video_subtitle))
        .route(
            "/api/render_generated_subtitle_preview",
            post(handler_render_generated_subtitle_preview),
        )
        .route(
            "/api/get_subtitle_font_families",
            post(handler_get_subtitle_font_families),
        )
        .route("/api/get_file_size", post(handler_get_file_size))
        .route("/api/delete_task", post(handler_delete_task))
        .route("/api/get_tasks", post(handler_get_tasks))
        .route("/api/export_danmu", post(handler_export_danmu))
        // Utils commands
        .route("/api/get_disk_info", post(handler_get_disk_info))
        .route("/api/console_log", post(handler_console_log))
        .route("/api/list_folder", post(handler_list_folder))
        .merge(upload_routes(state.readonly))
        .route("/api/agent_chat", post(handler_agent_chat))
        .route("/api/agent_chat_stream", post(handler_agent_chat_stream))
        .route("/api/interrupt_agent", post(handler_interrupt_agent))
        // Compatibility for unresolved cards in saved conversations.
        .route("/api/confirm_agent_tool", post(handler_confirm_agent_tool))
        .route("/api/get_agent_archive", post(handler_agent_archive))
        .route("/api/image/:video_id", get(handler_image_base64))
        .route("/hls/*uri", get(handler_hls));

    let websocket_layer = websocket::create_websocket_server(state.clone()).await;

    let router = app
        .layer(websocket_layer)
        .layer(DefaultBodyLimit::max(MAX_BODY_SIZE))
        .with_state(state);
    access.protect(router)
}

pub async fn start_api_server(state: State, access: ApiAccess) {
    let addr = access.address();
    let router = api_router(state, access).await;
    if !addr.ip().is_loopback() {
        log::warn!("Headless API has no built-in authentication; restrict access to this listener");
    }
    log::info!("Starting API server on http://{}", addr);

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            log::info!("API server listening on http://{}", addr);
            listener
        }
        Err(e) => {
            log::error!("Failed to bind to address {}: {}", addr, e);
            log::error!("Please check if the port is already in use or try a different port");
            return;
        }
    };

    if let Err(e) = axum::serve(listener, router).await {
        log::error!("Server error: {}", e);
    }
}

#[cfg(test)]
mod headless_http_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{header, Method, Request},
    };
    use tower::ServiceExt;

    fn request(method: Method, path: &str, host: &str, origin: Option<&str>) -> Request<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        request.body(Body::from("{}")).unwrap()
    }

    #[tokio::test]
    async fn streamed_uploads_replace_the_general_limit_and_reject_oversized_requests_early() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        // Scale down the outer limit so the actual body crosses it without
        // having to write a multi-GiB fixture in CI.
        let api = upload_routes(false)
            .layer(DefaultBodyLimit::max(1))
            .with_state(state.clone());
        for path in [
            "/api/upload_file",
            "/api/upload_files",
            "/api/upload_and_import_files",
        ] {
            let req = Request::post(path)
                .header(header::CONTENT_LENGTH, MAX_UPLOAD_BODY_SIZE + 1)
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        }
        assert!(!state.temp_storage.root().join("uploads").exists());

        let req = Request::post("/api/upload_file")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
            .header(header::CONTENT_LENGTH, 15_u64 * 1024 * 1024 * 1024)
            .body(Body::from(
                "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"video.mp4\"\r\n\r\nvideo\r\n--test--\r\n",
            ))
            .unwrap();
        let response = api.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let result: ApiResponse<FileUploadResponse> = serde_json::from_slice(&body).unwrap();
        assert_eq!(result.data.unwrap().file_size, 5);
    }

    #[tokio::test]
    async fn assistant_approvals_only_dispatch_current_confirmable_tools() {
        use serde_json::{json, Value};
        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(dir.path()).await;
        for readonly in [true, false] {
            state.readonly = readonly;
            let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
            for name in [
                "get_accounts",
                "list_folder",
                "generic_ffmpeg_command",
                "post_video_to_bilibili",
                "confirm_agent_tool",
                "create_project",
            ] {
                let mut req = request(
                    Method::POST,
                    "/api/confirm_agent_tool",
                    "localhost:3000",
                    None,
                );
                *req.body_mut() =
                    Body::from(json!({"name":name,"args":{"material_ids":[]}}).to_string());
                let response = api.clone().oneshot(req).await.unwrap();
                let body = axum::body::to_bytes(response.into_body(), 8192)
                    .await
                    .unwrap();
                let response: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(
                    response["code"] == 0,
                    name == "create_project" && !readonly,
                    "{name}: {response}"
                );
            }
            assert_eq!(
                state.db.get_projects().await.unwrap().len(),
                usize::from(!readonly)
            );
        }
    }

    #[tokio::test]
    async fn quick_save_writes_only_on_a_writable_server() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(dir.path()).await;
        let png = std::path::PathBuf::from(&state.config.read().await.output)
            .join("screenshots/录播截图_17_0-00.000.png");
        for readonly in [true, false] {
            state.readonly = readonly;
            let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
            let mut req = request(
                Method::POST,
                "/api/save_recording_screenshot",
                "localhost:3000",
                None,
            );
            *req.body_mut() = Body::from(
                r#"{"name":"录播截图_17_0-00.000.png","image":"data:image/png;base64,iVBORw0KGgo="}"#,
            );
            let response = api.oneshot(req).await.unwrap();
            if readonly {
                assert!(!response.status().is_success());
                assert!(!png.exists());
            } else {
                assert!(response.status().is_success());
                assert_eq!(std::fs::read(&png).unwrap(), b"\x89PNG\r\n\x1a\n");
            }
        }
    }

    #[tokio::test]
    async fn gallery_reads_follow_output_changes_on_the_running_server() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let old = std::path::PathBuf::from(&state.config.read().await.output);
        let new = root.path().join("second");
        for (dir, name, data) in [(&old, "old.png", "old"), (&new, "new.png", "new")] {
            std::fs::create_dir_all(dir.join("screenshots")).unwrap();
            for file in [name, "same.png"] {
                std::fs::write(dir.join("screenshots").join(file), data).unwrap();
            }
        }
        let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
        for (dir, name, data) in [(&old, "old.png", "old"), (&new, "new.png", "new")] {
            state.config.write().await.output = dir.to_string_lossy().into_owned();
            let req = request(
                Method::POST,
                "/api/list_recording_screenshots",
                "localhost:3000",
                None,
            );
            let response = api.clone().oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let names = list["data"].as_array().unwrap();
            assert_eq!(names.len(), 2);
            assert!(names.contains(&serde_json::json!(name)));
            for file in names {
                let path = format!("/output/screenshots/{}", file.as_str().unwrap());
                let response = api
                    .clone()
                    .oneshot(request(Method::GET, &path, "localhost:3000", None))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                assert_eq!(
                    axum::body::to_bytes(response.into_body(), 4096)
                        .await
                        .unwrap(),
                    data
                );
            }
        }
        let req = request(
            Method::GET,
            "/output/screenshots/old.png",
            "localhost:3000",
            None,
        );
        assert_eq!(
            api.oneshot(req).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn screenshot_gallery_is_readable_but_not_deletable_in_readonly_mode() {
        let root = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(root.path()).await;
        let dir = std::path::Path::new(&state.config.read().await.output).join("screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
        for readonly in [true, false] {
            state.readonly = readonly;
            let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
            let req = request(
                Method::POST,
                "/api/list_recording_screenshots",
                "localhost:3000",
                None,
            );
            let response = api.clone().oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(result["data"], serde_json::json!(["sample.png"]));

            let mut req = request(
                Method::POST,
                "/api/delete_recording_screenshot",
                "localhost:3000",
                None,
            );
            *req.body_mut() = Body::from(r#"{"name":"sample.png"}"#);
            let response = api.oneshot(req).await.unwrap();
            assert_eq!(response.status().is_success(), !readonly);
            assert_eq!(file.exists(), readonly);
        }
    }

    #[tokio::test]
    async fn powerlive_selection_requires_a_saved_login() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let original = state.config.read().await.subtitle_generator_type.clone();
        let path = dir.path().join("config.toml");
        let original_file = std::fs::read(&path).unwrap();
        let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
        let post = |path: &'static str, body: &'static str| {
            let api = api.clone();
            async move {
                let mut req = request(Method::POST, path, "localhost:3000", None);
                *req.body_mut() = Body::from(body);
                let response = api.oneshot(req).await.unwrap();
                let bytes = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let select = || {
            post(
                "/api/update_subtitle_generator_type",
                r#"{"subtitleGeneratorType":"powerlive"}"#,
            )
        };
        let status = || post("/api/get_powerlive_status", "{}");
        assert_eq!(
            status().await["data"],
            serde_json::json!({"logged_in":false})
        );
        assert!(select().await["message"]
            .as_str()
            .unwrap()
            .contains("登录 PowerLive"));
        assert_eq!(state.config.read().await.subtitle_generator_type, original);
        assert_eq!(std::fs::read(&path).unwrap(), original_file);
        state.db.save_powerlive_session(r#"{"access_token":"a","refresh_token":"r","expires_at":100,"name":"Alice","subject":"subject"}"#).await.unwrap();
        assert_eq!(
            status().await["data"],
            serde_json::json!({"logged_in":true})
        );
        assert_eq!(select().await["code"], 0);
        assert_eq!(
            state.config.read().await.subtitle_generator_type,
            "powerlive"
        );
        state
            .db
            .remove_account("powerlive", "session")
            .await
            .unwrap();
        assert_eq!(
            status().await["data"],
            serde_json::json!({"logged_in":false})
        );
        assert_ne!(select().await["code"], 0);
        assert_eq!(
            post(
                "/api/update_subtitle_generator_type",
                r#"{"subtitleGeneratorType":"whisper"}"#
            )
            .await["code"],
            0
        );
    }

    #[tokio::test]
    async fn llm_keys_are_write_only_and_survive_model_changes_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(dir.path()).await;
        let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
        for input in [
            r#"{"provider":"kimi","apiKey":" test-key ","model":"first"}"#,
            r#"{"provider":"kimi","model":" test-model "}"#,
        ] {
            let mut req = request(
                Method::POST,
                "/api/update_llm_config",
                "localhost:3000",
                None,
            );
            *req.body_mut() = Body::from(input);
            let response = api.clone().oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(decoded["code"], 0, "{decoded}");
        }

        for readonly in [false, true] {
            state.readonly = readonly;
            let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
            for path in ["/api/get_config", "/api/get_llm_config"] {
                let req = request(Method::POST, path, "localhost:3000", None);
                let response = api.clone().oneshot(req).await.unwrap();
                let body = axum::body::to_bytes(response.into_body(), 65536)
                    .await
                    .unwrap();
                assert!(!String::from_utf8_lossy(&body).contains("test-key"));
                let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let data = &decoded["data"];
                assert_eq!(
                    data.get("llm").unwrap_or(data),
                    &serde_json::json!({
                        "provider": "kimi", "endpoint": "", "model": "test-model",
                        "api_key_configured": true,
                    })
                );
            }
        }

        let config = Config::load(
            &dir.path().join("config.toml"),
            &dir.path().join("recordings"),
            &dir.path().join("output"),
        )
        .unwrap();
        assert_eq!(config.llm.provider, "kimi");
        assert!(config.llm.endpoint.is_empty());
        assert_eq!(config.llm.model, "test-model");
        let connection = config.llm.model_connection().unwrap();
        assert_eq!(connection.api_key, "test-key");
        assert_eq!(connection.endpoint, "https://api.moonshot.cn/v1");
    }

    #[tokio::test]
    async fn saved_agent_report_resolves_recording_without_guessing_platform() {
        use recorder::platforms::PlatformType;

        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(dir.path()).await;
        state.readonly = true;
        state
            .db
            .add_record(
                PlatformType::Douyin,
                "session",
                "live-123",
                "42",
                "Replay",
                None,
            )
            .await
            .unwrap();
        let api = api_router(state, ApiAccess::for_test(&[])).await;
        let request_for_room = |room| {
            let mut req = request(
                Method::POST,
                "/api/get_agent_archive",
                "localhost:3000",
                None,
            );
            *req.body_mut() =
                Body::from(serde_json::json!({"roomId":room,"liveId":"live-123"}).to_string());
            req
        };
        let response = api.clone().oneshot(request_for_room("42")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(decoded["data"]["platform"], "douyin");
        assert_eq!(decoded["data"]["title"], "Replay");
        let wrong_room = api.oneshot(request_for_room("other")).await.unwrap();
        let body = axum::body::to_bytes(wrong_room.into_body(), 4096)
            .await
            .unwrap();
        let decoded: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(decoded["code"], 1);
        assert!(decoded["data"].is_null());
    }

    #[tokio::test]
    async fn project_frame_rate_optionally_reports_file_relative_first_pictures() {
        use serde_json::{json, Value};

        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let output = std::path::PathBuf::from(&state.config.read().await.output);
        std::fs::create_dir_all(&output).unwrap();
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video");
        // The audio starts at 206.005 s and the video at 206.032 s.
        let mut bytes = std::fs::read(fixtures.join("init.m4s")).unwrap();
        bytes.extend(std::fs::read(fixtures.join("segment.m4s")).unwrap());
        std::fs::write(output.join("delayed.mp4"), bytes).unwrap();
        std::fs::copy(fixtures.join("test.mp4"), output.join("aligned.mp4")).unwrap();
        let mut ids = Vec::new();
        for file in ["delayed.mp4", "aligned.mp4"] {
            let video: VideoRow = serde_json::from_value(json!({
                "id":0, "file":file, "room_id":"42", "cover":"", "note":"",
                "length":1, "duration":1.0, "size":1024, "status":1, "bvid":"", "title":"clip",
                "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"bilibili"
            }))
            .unwrap();
            ids.push(state.db.add_video(&video).await.unwrap().id);
        }
        let api = api_router(state, ApiAccess::for_test(&[])).await;
        for preview in [false, true] {
            let mut req = request(
                Method::POST,
                "/api/get_project_frame_rate",
                "localhost:3000",
                None,
            );
            let mut args = json!({"materialIds":ids});
            if preview {
                args["includeVideoStarts"] = json!(true);
            }
            *req.body_mut() = Body::from(args.to_string());
            let resp = api.clone().oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
            let decoded: Value = serde_json::from_slice(&body).unwrap();
            let data = &decoded["data"];
            if preview {
                assert_eq!(data["frame_rate"], 60.0);
                let starts = data["video_starts"].as_object().unwrap();
                assert_eq!(starts.len(), 1);
                assert!((starts[&ids[0].to_string()].as_f64().unwrap() - 0.027).abs() < 1e-6);
            } else {
                assert_eq!(data, 60.0);
            }
        }
    }

    #[tokio::test]
    async fn media_list_cards_and_project_discovery_are_readonly_catalog_views() {
        use crate::database::project::ProjectRow;
        use serde_json::{json, Value};

        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(dir.path()).await;
        state.readonly = true;
        let video: VideoRow = serde_json::from_value(json!({
            "id": 0, "file": "absent.mp4", "room_id":"42", "cover":"first.jpg", "note":"",
            "length": 60, "duration":0, "size":1024, "status":0, "bvid":"", "title":"素材",
            "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"bilibili"
        }))
        .unwrap();
        let video = state.db.add_video(&video).await.unwrap();
        let project = state
            .db
            .add_project(&ProjectRow {
                id: 0,
                room_id: "42".into(),
                platform: "bilibili".into(),
                title: "切片".into(),
                note: "".into(),
                cover: "".into(),
                timeline: crate::project::Timeline::from_materials(&[(video.id, 30.0)]).to_json(),
                profile: "private upload data".into(),
                status: 0,
                bvid: "".into(),
                created_at: "2026-12-01".into(),
                updated_at: "2026-12-02".into(),
            })
            .await
            .unwrap();
        let other_platform = state
            .db
            .add_project(&ProjectRow {
                platform: "douyu".into(),
                title: "其他平台的同号直播间".into(),
                updated_at: "2026-12-03".into(),
                ..project.clone()
            })
            .await
            .unwrap();
        let filtered = crate::agent::execute_bsr_read_tool(
            &state,
            "get_projects",
            json!({"platform":"bilibili","room_id":"42","limit":1}),
        )
        .await
        .unwrap();
        assert_eq!(
            filtered["projects"],
            json!([{"id":project.id,"platform":"bilibili","room_id":"42","title":"切片","note":"","updated_at":"2026-12-02"}])
        );
        let all = crate::agent::execute_bsr_read_tool(&state, "get_projects", json!({}))
            .await
            .unwrap();
        assert_eq!(all["projects"][0]["id"], other_platform.id);
        assert_eq!(all["projects"][0]["platform"], "douyu");
        assert_eq!(all["projects"][1]["id"], project.id);
        let next = crate::agent::execute_bsr_read_tool(
            &state,
            "get_projects",
            json!({"platform":"bilibili","room_id":"42","offset":1}),
        )
        .await
        .unwrap();
        assert_eq!(next["projects"], json!([]));
        for args in [
            json!({"room_id":"42"}),
            json!({"platform":"bilibili"}),
            json!({"platform":"bilibili","room_id":""}),
        ] {
            let error = crate::agent::execute_bsr_read_tool(&state, "get_projects", args)
                .await
                .unwrap_err();
            assert!(error.contains("both platform and room_id"));
        }

        let api = api_router(state.clone(), ApiAccess::for_test(&[])).await;
        for (kind, id, duration) in [("material", video.id, 60.0), ("project", project.id, 30.0)] {
            let mut req = request(
                Method::POST,
                "/api/get_media_list_item",
                "localhost:3000",
                None,
            );
            *req.body_mut() = Body::from(json!({"kind":kind,"id":id}).to_string());
            let resp = api.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
            let decoded: Value = serde_json::from_slice(&body).unwrap();
            let card = &decoded["data"];
            assert_eq!(card["kind"], kind);
            assert_eq!(card["cover"], "first.jpg");
            assert_eq!(card["duration"], duration);
            assert!(
                card.get("timeline").is_none()
                    && card.get("profile").is_none()
                    && card.get("file").is_none()
            );
        }
        assert_eq!(state.db.get_video(video.id).await.unwrap().duration, 0.0);
    }

    #[tokio::test]
    async fn neither_server_mode_registers_outbound_proxy_commands() {
        let directory = tempfile::tempdir().unwrap();
        let mut state = crate::state::test_state(directory.path()).await;
        for readonly in [true, false] {
            state.readonly = readonly;
            let router = api_router(state.clone(), ApiAccess::for_test(&[])).await;
            let post = |path| {
                request(
                    Method::POST,
                    path,
                    "localhost:3000",
                    Some("http://localhost:3000"),
                )
            };
            assert_eq!(
                router
                    .clone()
                    .oneshot(post("/api/get_account_count"))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
            for path in ["/api/fetch", "/api/list_llm_models", "/mcp"] {
                // Only the static file fallback handles this path, not a JSON handler.
                assert_eq!(
                    router.clone().oneshot(post(path)).await.unwrap().status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "readonly={readonly}: {path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn browser_boundary_covers_api_preflight_and_event_transport() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(directory.path()).await;
        let access = ApiAccess::for_test(&["--allow-origin", "https://web.example"]);
        let router = api_router(state, access).await;
        let host = "127.0.0.1:8421"; // An externally remapped port.
        let api = "/api/get_account_count";
        for (method, path) in [
            (Method::POST, api),
            (Method::OPTIONS, api),
            (Method::GET, "/socket.io/?EIO=4&transport=polling"),
        ] {
            let response = router
                .clone()
                .oneshot(request(method, path, host, Some("https://other.example")))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert!(!response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
        for origin in [
            None,
            Some("http://127.0.0.1:8421"),
            Some("https://web.example"),
        ] {
            let response = router
                .clone()
                .oneshot(request(Method::POST, api, host, origin))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        let mut preflight = request(Method::OPTIONS, api, host, Some("https://web.example"));
        preflight.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            "POST".parse().unwrap(),
        );
        let response = router.oneshot(preflight).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://web.example"
        );
    }
}
