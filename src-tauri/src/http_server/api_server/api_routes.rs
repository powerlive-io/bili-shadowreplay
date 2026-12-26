//! Route tables grouped by business domain.
//!
//! `readonly_routes` contains every route available in both server modes;
//! `writable_routes` contains every route registered only when the server is
//! writable. `api_router` applies that single readonly boundary, so keeping the
//! two lists separate keeps the permission line visible at a glance.

use axum::{
    extract::DefaultBodyLimit,
    routing::{get, post},
    Router,
};
use tower_http::limit::RequestBodyLimitLayer;

use super::*;

pub(super) fn readonly_routes() -> Router<State> {
    Router::new()
        .merge(config_read_routes())
        .merge(account_routes())
        .merge(message_routes())
        .merge(recorder_read_routes())
        .merge(media_read_routes())
        .merge(workspace_read_routes())
        .merge(task_util_routes())
        .merge(agent_routes())
        .merge(readonly_multipart_routes())
}

pub(super) fn writable_routes() -> Router<State> {
    Router::new()
        .merge(config_write_routes())
        .merge(account_write_routes())
        .merge(recorder_write_routes())
        .merge(media_write_routes())
        .merge(workspace_write_routes())
        .merge(operator_write_routes())
        .merge(writable_multipart_routes())
}

fn config_read_routes() -> Router<State> {
    Router::new()
        .route(
            "/api/preview_storage_transfer",
            post(handler_preview_storage_transfer),
        )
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
}

fn account_routes() -> Router<State> {
    Router::new()
        .route("/api/get_accounts", post(handler_get_accounts))
        .route("/api/get_account_count", post(handler_get_account_count))
}

fn message_routes() -> Router<State> {
    Router::new()
        .route("/api/get_messages", post(handler_get_messages))
        .route("/api/read_message", post(handler_read_message))
        .route("/api/delete_message", post(handler_delete_message))
}

fn recorder_read_routes() -> Router<State> {
    Router::new()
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
}

fn media_read_routes() -> Router<State> {
    Router::new()
        .route("/api/clip_range", post(handler_clip_range))
        .route("/api/get_video", post(handler_get_video))
        .route("/api/get_videos", post(handler_get_videos))
        .route("/api/get_video_cover", post(handler_get_video_cover))
        .route("/api/get_all_videos", post(handler_get_all_videos))
        .route("/api/get_video_typelist", post(handler_get_video_typelist))
        .route("/api/get_file_size", post(handler_get_file_size))
        .route("/api/get_video_subtitle", post(handler_get_video_subtitle))
        .route(
            "/api/render_generated_subtitle_preview",
            post(handler_render_generated_subtitle_preview),
        )
        .route(
            "/api/get_subtitle_font_families",
            post(handler_get_subtitle_font_families),
        )
        .route("/api/get_material_usage", post(handler_get_material_usage))
        .route("/api/get_material_peaks", post(handler_get_material_peaks))
        .route("/api/get_material_danmu", post(handler_get_material_danmu))
        .route("/api/get_audio_files", post(handler_get_audio_files))
        .route("/api/get_audio_usage", post(handler_get_audio_usage))
        .route("/api/get_audio_peaks", post(handler_get_audio_peaks))
        .route("/api/image/:video_id", get(handler_image_base64))
        .route("/hls/*uri", get(handler_hls))
}

fn workspace_read_routes() -> Router<State> {
    Router::new()
        .route("/api/get_projects", post(handler_get_projects))
        .route("/api/get_media_list_item", post(handler_media_list_item))
        .route("/api/get_project", post(handler_get_project))
        .route(
            "/api/get_project_frame_rate",
            post(handler_get_project_frame_rate),
        )
        .route("/api/get_uploads", post(handler_get_uploads))
        .route("/api/get_upload", post(handler_get_upload))
        .route("/api/get_cover_stickers", post(handler_get_cover_stickers))
        .route(
            "/api/list_recording_screenshots",
            post(handler_list_recording_screenshots),
        )
}

fn task_util_routes() -> Router<State> {
    Router::new()
        .route("/api/delete_task", post(handler_delete_task))
        .route("/api/get_tasks", post(handler_get_tasks))
        .route("/api/export_danmu", post(handler_export_danmu))
        .route("/api/get_disk_info", post(handler_get_disk_info))
        .route("/api/console_log", post(handler_console_log))
        .route("/api/list_folder", post(handler_list_folder))
}

fn agent_routes() -> Router<State> {
    Router::new()
        .route("/api/agent_chat", post(handler_agent_chat))
        .route("/api/agent_chat_stream", post(handler_agent_chat_stream))
        .route("/api/interrupt_agent", post(handler_interrupt_agent))
        // Compatibility for unresolved cards in saved conversations.
        .route("/api/confirm_agent_tool", post(handler_confirm_agent_tool))
        .route("/api/get_agent_archive", post(handler_agent_archive))
}

fn config_write_routes() -> Router<State> {
    Router::new()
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
}

fn account_write_routes() -> Router<State> {
    Router::new()
        .route("/api/get_qr", post(handler_get_qr))
        .route("/api/get_qr_status", post(handler_get_qr_status))
        .route("/api/add_account", post(handler_add_account))
        .route("/api/remove_account", post(handler_remove_account))
}

fn recorder_write_routes() -> Router<State> {
    Router::new()
        .route("/api/add_recorder", post(handler_add_recorder))
        .route("/api/get_rtmp_ingest", post(handler_get_rtmp_ingest))
        .route("/api/remove_recorder", post(handler_remove_recorder))
        .route("/api/delete_archive", post(handler_delete_archive))
        .route("/api/delete_archives", post(handler_delete_archives))
        .route("/api/send_danmaku", post(handler_send_danmaku))
        .route("/api/set_enable", post(handler_set_enable))
        .route(
            "/api/generate_archive_subtitle",
            post(handler_generate_archive_subtitle),
        )
        .route(
            "/api/generate_whole_clip",
            post(handler_generate_whole_clip),
        )
        .route(
            "/api/generate_archive_summary",
            post(handler_generate_archive_summary),
        )
        .route(
            "/api/delete_archive_summary",
            post(handler_delete_archive_summary),
        )
}

fn media_write_routes() -> Router<State> {
    Router::new()
        .route("/api/upload_procedure", post(handler_upload_procedure))
        .route("/api/cancel", post(handler_cancel))
        .route("/api/delete_video", post(handler_delete_video))
        .route(
            "/api/generate_video_subtitle",
            post(handler_generate_video_subtitle),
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
            "/api/batch_import_external_videos",
            post(handler_batch_import_external_videos),
        )
        .route(
            "/api/get_import_progress",
            post(handler_get_import_progress),
        )
        .route("/api/import_audio_file", post(handler_import_audio_file))
        .route("/api/rename_audio_file", post(handler_rename_audio_file))
        .route("/api/delete_audio_file", post(handler_delete_audio_file))
        .route(
            "/api/delete_recording_screenshot",
            post(handler_delete_recording_screenshot),
        )
        .route(
            "/api/save_recording_screenshot",
            post(handler_save_recording_screenshot).layer(DefaultBodyLimit::max(97 * 1024 * 1024)),
        )
        .route("/api/add_cover_sticker", post(handler_add_cover_sticker))
        .route(
            "/api/delete_cover_sticker",
            post(handler_delete_cover_sticker),
        )
}

fn workspace_write_routes() -> Router<State> {
    Router::new()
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
        .route("/api/delete_project", post(handler_delete_project))
        .route("/api/export_project", post(handler_export_project))
        .route("/api/generate_materials", post(handler_generate_materials))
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
            "/api/update_upload_render_settings",
            post(handler_update_upload_render_settings),
        )
        .route("/api/post_upload", post(handler_post_upload))
}

fn operator_write_routes() -> Router<State> {
    Router::new()
        // Sends the operator's logs, so viewers of a readonly server cannot.
        .route("/api/submit_feedback", post(handler_submit_feedback))
        // Brings the operator's window to the settings, so viewers cannot.
        .route("/api/request_settings", post(handler_request_settings))
}

pub(super) fn readonly_multipart_routes() -> Router<State> {
    upload_limits(Router::new().route("/api/upload_file", post(handler_upload_file)))
}

pub(super) fn writable_multipart_routes() -> Router<State> {
    upload_limits(
        Router::new()
            .route("/api/upload_files", post(handler_upload_files))
            .route(
                "/api/upload_and_import_files",
                post(handler_upload_and_import_files),
            ),
    )
}

// These handlers stream files to disk. Replace the general extractor limit
// only here, rejecting oversized Content-Length before staging any bytes
// and still enforcing the total request limit on chunked uploads.
fn upload_limits(routes: Router<State>) -> Router<State> {
    routes
        .layer(DefaultBodyLimit::disable())
        .layer(RequestBodyLimitLayer::new(MAX_UPLOAD_BODY_SIZE))
}
