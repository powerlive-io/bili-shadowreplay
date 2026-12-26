//! Recorder and library operations shared by MCP and the assistant. Expose
//! identifiers and workflow preferences, not entire configuration or DB rows.

use std::{collections::HashSet, path::Path};

use base64::Engine;
use recorder::platforms::PlatformType;
use serde_json::{json, Value};

use super::{argument, optional, render_settings_schema, schema, text, upload_result};
use crate::{
    archive_storage::validate_component,
    database::record::RecordRow,
    handlers::{
        audio, config, migrate, project, recorder as rooms, screenshot, sticker, summary, upload,
        video,
    },
    image_signature::has_png_signature,
    project::RenderSettings,
    state::State,
    subtitle_generator::powerlive::{MAX_HOTWORDS, SENTENCE_MAX_LENGTH_RANGE},
};

const MAX_PARTS: usize = 100;
const MAX_PAGE: usize = 500;
const DEFAULT_PAGE: usize = 100;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_URL: usize = "data:image/png;base64,".len() + MAX_IMAGE_BYTES.div_ceil(3) * 4;

fn paged(mut properties: Value, required: &[&str]) -> Value {
    properties["offset"] = json!({ "type": "integer", "minimum": 0, "default": 0 });
    properties["limit"] =
        json!({ "type": "integer", "minimum": 1, "maximum": MAX_PAGE, "default": DEFAULT_PAGE });
    schema(properties, required)
}

pub(super) fn definitions() -> Vec<(&'static str, String, Value)> {
    let flag = || json!({ "type": "boolean" });
    let key = || json!({ "type": "string", "minLength": 1 });
    let id = || json!({ "type": "integer", "minimum": 1 });
    let by_id = || schema(json!({ "id": id() }), &["id"]);
    let by_name = || {
        schema(
            json!({ "name": text("Exact PNG filename from list_recording_screenshots.") }),
            &["name"],
        )
    };
    let room = json!({ "platform": key(), "room_id": key() });
    let mut toggle = room.clone();
    toggle["enabled"] = flag();
    let toggle = schema(toggle, &["platform", "room_id", "enabled"]);
    let mut storage = room.clone();
    storage["storage_backend_id"] = text("Backend ID from get_recording_storage_backends.");
    storage["use_default"] = json!({ "type": "boolean", "description": "Set true instead of storage_backend_id to follow the global default." });
    let mut group = room.clone();
    group["parent_id"] = text("Parent ID from get_archives.");
    let group_keys = &["platform", "room_id", "parent_id"];
    let mut whole = group.clone();
    whole["selected_live_ids"] = json!({
        "type": "array", "items": key(), "minItems": 1, "maxItems": MAX_PARTS, "uniqueItems": true,
        "description": "Parts of this parent in playback order. Omit to join all in chronological order."
    });
    whole["encode_danmu"] = json!({ "type": "boolean", "default": false, "description": "Burn danmaku instead of keeping it separate." });
    whole["output_name"] = json!({ "type": "string", "minLength": 1, "maxLength": 200, "description": "Optional plain filename (at most 200 UTF-8 bytes), never a path. .mp4 is appended if missing." });
    whole["render_settings"] = render_settings_schema();
    let mut archive = room.clone();
    archive["live_id"] = key();
    let archive_keys = &["platform", "room_id", "live_id"];
    let mut generate = archive.clone();
    generate["force"] = json!({ "type": "boolean", "default": false, "description": "Discard the saved summary and its transcript before regenerating." });
    let mut dictionary = room.clone();
    dictionary["hotwords"] = json!({
        "type": "array", "maxItems": MAX_HOTWORDS, "items": { "type": "string", "minLength": 1, "maxLength": 100 }
    });
    vec![
        (
            "get_recorder_status",
            "Get a monitored room's active/recording state, poll health, audio-only preference and current vs next storage IDs.".into(),
            schema(room.clone(), &["platform", "room_id"]),
        ),
        (
            "set_recorder_enabled",
            "Enable or disable monitoring and recording of one room. Disabling can interrupt a running recording; it does not delete archives.".into(),
            toggle.clone(),
        ),
        (
            "set_recorder_audio_only",
            "Change one room's audio-only preference. An active recording may split into a new part; saved archives are unchanged.".into(),
            toggle,
        ),
        (
            "get_recording_storage_backends",
            "List configured recording storage IDs, types and the default ID, without paths, endpoints or credentials.".into(),
            schema(json!({}), &[]),
        ),
        (
            "set_recorder_storage",
            "Choose storage for the next recording of one room. Supply either storage_backend_id or use_default=true. Does not move existing recordings.".into(),
            schema(storage, &["platform", "room_id"]),
        ),
        (
            "get_library_stats",
            "Get archive size in bytes, duration in seconds and today's recording count. Totals may be provisional during storage startup.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_archives_by_parent_id",
            "List a session's recording parts oldest first, with live IDs and storage availability for generate_whole_clip.".into(),
            schema(group, group_keys),
        ),
        (
            "generate_whole_clip",
            "Queue one material combining up to 100 full recording parts of one session. Poll get_task with task_id, then find the new material with get_videos. May use remote storage and automatic subtitles.".into(),
            schema(whole, group_keys),
        ),
        (
            "get_archive_summary_statuses",
            "List saved and in-progress archive summary statuses and stages, without transcripts.".into(),
            paged(json!({}), &[]),
        ),
        (
            "get_archive_summary",
            "Get the saved Markdown summary and highlights in archive seconds, or null when absent. Does not run a model.".into(),
            schema(archive.clone(), archive_keys),
        ),
        (
            "generate_archive_summary",
            "Queue a summary for a finished recording. Audio and transcripts may be sent to configured recognition and LLM services. Poll get_task with task_id, then use get_archive_summary.".into(),
            schema(generate, archive_keys),
        ),
        (
            "delete_archive_summary",
            "Delete one inactive summary and its cached transcript, not the recording.".into(),
            schema(archive, archive_keys),
        ),
        (
            "update_video_note",
            "Replace a material's note. An empty string clears it.".into(),
            schema(json!({ "id": id(), "note": { "type": "string", "maxLength": 4096 } }), &["id", "note"]),
        ),
        (
            "get_material_usage",
            "List projects using this material by ID and title. Check before deleting a video.".into(),
            by_id(),
        ),
        (
            "get_material_danmu",
            "Read a material's saved danmaku. ts, start (inclusive) and end (exclusive) are seconds from the material start, not the original archive. Burned-in danmaku may have no separate entries.".into(),
            paged(json!({
                "id": id(),
                "start": { "type": "number", "minimum": 0 },
                "end": { "type": "number", "exclusiveMinimum": 0 }
            }), &["id"]),
        ),
        (
            "get_audio_files",
            "List imported audio for project sound tracks, newest first, with IDs, names, duration in seconds and size in bytes.".into(),
            paged(json!({}), &[]),
        ),
        (
            "prepare_sound_effect",
            "Create or reuse an original local WAV. No project edit. Use returned audio_id and duration for an audio item. For short effects try 0.85s, volume 0.4 and a short fade out. For music try one passage, volume 0.25, duck_db 9, soft fades. Do not create assets for a read-only plan.".into(),
            schema(json!({"preset":{"type":"string","enum":["chime","slip","ping","landing","snowfall","pursuit"],
                "description":"1s: chime ascending, slip falling, ping confirmation, landing resolution. 24s instrumental beds: snowfall (sparse mallets, 80 BPM) or pursuit (syncopated pulse, 120 BPM)."}}), &["preset"]),
        ),
        (
            "rename_audio_file",
            "Rename the display name of one audio library entry without moving its file.".into(),
            schema(json!({ "id": id(), "name": { "type": "string", "minLength": 1, "maxLength": 200 } }), &["id", "name"]),
        ),
        (
            "get_audio_usage",
            "List projects using this audio library ID, by ID and title.".into(),
            by_id(),
        ),
        (
            "delete_audio_file",
            "Delete one unused audio library entry, its file and waveform. Check get_audio_usage first; files referenced by saved projects are refused.".into(),
            by_id(),
        ),
        (
            "get_cover_stickers",
            "List imported PNG cover stickers, oldest first, with IDs and relative asset names.".into(),
            paged(json!({}), &[]),
        ),
        (
            "list_recording_screenshots",
            "List PNG filenames in the recording screenshot gallery, newest first.".into(),
            paged(json!({}), &[]),
        ),
        (
            "get_recording_screenshot",
            "View one listed gallery screenshot as a PNG image (up to 8 MiB).".into(),
            by_name(),
        ),
        (
            "save_recording_screenshot",
            "Add a PNG to the recording gallery without overwriting. List the gallery afterwards to see the final name.".into(),
            schema(json!({
                "name": text("录播截图_ followed by letters, digits, dots, hyphens or underscores and .png (240 UTF-8 bytes max)."),
                "image": { "type": "string", "maxLength": MAX_IMAGE_URL, "description": "Base64 PNG data URL, up to 8 MiB decoded." }
            }), &["name", "image"]),
        ),
        (
            "delete_recording_screenshot",
            "Delete one PNG by filename from the recording screenshot gallery.".into(),
            by_name(),
        ),
        (
            "update_upload_render_settings",
            "Set render options on an editable material or project upload draft, without posting. A project shares these settings with its editor; material settings apply when burning danmaku.".into(),
            schema(json!({ "id": id(), "render_settings": render_settings_schema() }), &["id", "render_settings"]),
        ),
        (
            "get_workflow_settings",
            "Read non-secret polling, notification, automatic material, subtitle and danmaku settings.".into(),
            schema(json!({}), &[]),
        ),
        (
            "update_auto_generate",
            "Set whether BSR generates full materials automatically after streams end, globally. encode_danmu burns danmaku. Omit render_settings to keep current encoding.".into(),
            schema(json!({ "enabled": flag(), "encode_danmu": flag(), "render_settings": render_settings_schema() }), &["enabled", "encode_danmu"]),
        ),
        (
            "update_stream_ipv4_only",
            "Require IPv4 when downloading live streams. Does not change API access or stored recordings.".into(),
            schema(json!({ "enabled": flag() }), &["enabled"]),
        ),
        (
            "update_status_check_interval",
            "Set the global live-room polling interval in seconds.".into(),
            schema(json!({ "interval": { "type": "integer", "minimum": 10, "maximum": 3600 } }), &["interval"]),
        ),
        (
            "update_danmu_ass_options",
            "Set global danmaku font size, opacity and optional display area (percent from the top) for preview and rendering.".into(),
            schema(json!({
                "font_size": { "type": "number", "minimum": 12, "maximum": 72 },
                "opacity": { "type": "number", "minimum": 0, "maximum": 1 },
                "display_area": { "type": "integer", "enum": [10, 25, 50, 75, 100] }
            }), &["font_size", "opacity"]),
        ),
        (
            "update_subtitle_setting",
            "Turn automatic subtitles for new materials on or off globally. The configured provider may receive audio.".into(),
            schema(json!({ "auto_subtitle": flag() }), &["auto_subtitle"]),
        ),
        (
            "get_powerlive_hotwords",
            "Read the global PowerLive speech recognition dictionary, or one room's own words by supplying both platform and room_id.".into(),
            schema(room, &[]),
        ),
        (
            "update_powerlive_hotwords",
            "Replace one PowerLive recognition dictionary (empty array clears it). Supply both platform and room_id for a room, neither for global. Room words take priority.".into(),
            schema(dictionary, &["hotwords"]),
        ),
        (
            "update_powerlive_sentence_max_length",
            "Set the global PowerLive subtitle line length in characters.".into(),
            schema(json!({ "sentence_max_length": { "type": "integer", "minimum": SENTENCE_MAX_LENGTH_RANGE.start(), "maximum": SENTENCE_MAX_LENGTH_RANGE.end() } }), &["sentence_max_length"]),
        ),
        (
            "update_notify",
            "Set the four BSR notification preferences together. Read get_workflow_settings first to preserve other preferences.".into(),
            schema(json!({
                "live_start_notify": flag(), "live_end_notify": flag(), "clip_notify": flag(), "post_notify": flag()
            }), &["live_start_notify", "live_end_notify", "clip_notify", "post_notify"]),
        ),
    ]
}

struct Page {
    offset: usize,
    limit: usize,
}

impl Page {
    fn parse(args: &Value) -> Result<Self, String> {
        let offset = optional(args, "offset")?.unwrap_or(0);
        let limit = optional(args, "limit")?.unwrap_or(DEFAULT_PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(format!("limit must be between 1 and {MAX_PAGE}"));
        }
        Ok(Self { offset, limit })
    }

    fn result<T: serde::Serialize>(self, field: &str, rows: impl IntoIterator<Item = T>) -> Value {
        let mut rows = rows.into_iter().skip(self.offset);
        let page: Vec<_> = rows.by_ref().take(self.limit).collect();
        json!({ (field): page, "offset": self.offset, "has_more": rows.next().is_some() })
    }
}

fn id(args: &Value) -> Result<i64, String> {
    let id = argument(args, "id")?;
    if id <= 0 {
        return Err("id must be positive".into());
    }
    Ok(id)
}

fn component(args: &Value, field: &str) -> Result<String, String> {
    let value: String = argument(args, field)?;
    if value.trim().is_empty() {
        return Err(format!("{field} cannot be blank"));
    }
    validate_component(&value).map_err(|_| format!("Invalid {field}: expected a single name"))?;
    Ok(value)
}

fn room(args: &Value) -> Result<(String, String), String> {
    let platform: String = argument(args, "platform")?;
    platform.parse::<PlatformType>()?;
    Ok((platform, component(args, "room_id")?))
}

fn archive(args: &Value) -> Result<(String, String, String), String> {
    let (platform, room_id) = room(args)?;
    Ok((platform, room_id, component(args, "live_id")?))
}

// Stored settings support legacy defaults; tool inputs require the current
// fields so that a partial update cannot silently reset encoding preferences.
fn render_settings(args: &Value) -> Result<RenderSettings, String> {
    let settings = &args["render_settings"];
    let settings = RenderSettings {
        codec: argument(settings, "codec")?,
        priority: argument(settings, "priority")?,
        bitrate_kbps: argument(settings, "bitrate_kbps")?,
        resolution: optional(settings, "resolution")?.unwrap_or_default(),
    };
    settings.validate()?;
    Ok(settings)
}

fn optional_render_settings(args: &Value) -> Result<Option<RenderSettings>, String> {
    args.get("render_settings")
        .map(|_| render_settings(args))
        .transpose()
}

fn archive_info(record: &RecordRow) -> Value {
    json!({
        "live_id": record.live_id, "parent_id": record.parent_id, "title": record.title,
        "created_at": record.created_at, "length": record.length, "size": record.size,
        "storage_backend_id": record.storage_backend_id, "storage_available": record.storage_available
    })
}

async fn auto_start(state: &State, platform: &str, room_id: &str) -> Result<bool, String> {
    state
        .db
        .get_recorders()
        .await?
        .into_iter()
        .find(|row| row.platform == platform && row.room_id == room_id)
        .map(|row| row.auto_start)
        .ok_or_else(|| "Recorder not found".into())
}

pub(in crate::mcp) async fn get_recorder_status(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    // Inactive recorders report enabled=false regardless of the saved setting.
    let saved = auto_start(state, &platform, &room_id).await?;
    let status = rooms::get_recorder_status(command_state!(state), platform, room_id).await?;
    // Poll diagnostics can contain request URLs. Report health, not raw errors.
    Ok(json!({
        "active": status.active, "enabled": status.recorder.enabled, "auto_start": saved,
        "recording": status.recorder.recording, "audio_only": status.audio_only,
        "storage_backend_id": status.storage_backend_id,
        "current_record": status.current_record.as_ref().map(archive_info),
        "check_interval_secs": status.check_interval_secs,
        "check": {
            "checking": status.check.checking, "checked_at": status.check.checked_at,
            "last_success_at": status.check.last_success_at, "duration_ms": status.check.duration_ms,
            "failed": status.check.error.is_some()
        }
    }))
}

pub(in crate::mcp) async fn set_recorder_enabled(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    let enabled = argument(args, "enabled")?;
    if !state.db.has_recorder(&platform, &room_id).await? {
        return Err("Recorder not found".into());
    }
    rooms::set_enable(
        command_state!(state),
        platform.clone(),
        room_id.clone(),
        enabled,
    )
    .await?;
    // set_enable logs DB failures rather than returning them.
    if auto_start(state, &platform, &room_id).await? != enabled {
        return Err("Recorder preference was not saved".into());
    }
    Ok(json!({ "success": true, "auto_start": enabled }))
}

pub(in crate::mcp) async fn set_recorder_audio_only(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    let enabled = argument(args, "enabled")?;
    rooms::set_recorder_audio_only(command_state!(state), platform, room_id, enabled).await?;
    Ok(json!({ "success": true, "audio_only": enabled }))
}

pub(in crate::mcp) async fn get_recording_storage_backends(state: &State) -> Result<Value, String> {
    let storage = config::get_config(command_state!(state))
        .await
        .map_err(|_| "Cannot read recording storage configuration")?
        .storage;
    let backends: Vec<_> = storage
        .backends
        .iter()
        .map(|(id, backend)| json!({ "id": id, "type": backend.kind }))
        .collect();
    Ok(json!({ "default_backend": storage.default_backend, "backends": backends }))
}

fn storage_selection(args: &Value) -> Result<Option<String>, String> {
    match (
        args.get("storage_backend_id"),
        optional(args, "use_default")?.unwrap_or(false),
    ) {
        (Some(_), false) => component(args, "storage_backend_id").map(Some),
        (None, true) => Ok(None),
        _ => Err("Provide storage_backend_id or use_default=true, not both".into()),
    }
}

pub(in crate::mcp) async fn set_recorder_storage(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    let selection = storage_selection(args)?;
    let saved = rooms::set_recorder_storage(command_state!(state), platform, room_id, selection)
        .await
        .map_err(|_| "Check the room, storage backend ID and write access")?;
    // RecorderRow.extra can hold a stream key.
    Ok(json!({ "success": true, "storage_backend_id": saved.storage_backend_id }))
}

pub(in crate::mcp) async fn get_library_stats(state: &State) -> Result<Value, String> {
    let startup = config::get_storage_initialization_status(command_state!(state)).await?;
    let size = rooms::get_archive_disk_usage(command_state!(state)).await?;
    let length = rooms::get_total_length(command_state!(state)).await?;
    let today = rooms::get_today_record_count(command_state!(state)).await?;
    Ok(json!({
        "archive_bytes": size, "total_seconds": length, "today_record_count": today,
        "storage_initializing": startup.loading, "storage_error": startup.error.is_some()
    }))
}

async fn parts(
    state: &State,
    platform: &str,
    room_id: &str,
    parent_id: &str,
) -> Result<Vec<RecordRow>, String> {
    let mut archives = rooms::get_archives_by_parent_id(
        command_state!(state),
        platform.into(),
        room_id.into(),
        parent_id.into(),
    )
    .await?;
    archives.sort_by(|a, b| (&a.created_at, &a.live_id).cmp(&(&b.created_at, &b.live_id)));
    Ok(archives)
}

pub(in crate::mcp) async fn get_archives_by_parent_id(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    let parent_id = component(args, "parent_id")?;
    let archives = parts(state, &platform, &room_id, &parent_id).await?;
    Ok(json!({ "archives": archives.iter().map(archive_info).collect::<Vec<_>>() }))
}

fn selected_parts(
    archives: &[RecordRow],
    requested: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    // The worker silently skips missing IDs and can even succeed with no
    // playlists. Resolve a nonempty, ordered snapshot before queuing.
    let ids = requested.unwrap_or_else(|| archives.iter().map(|a| a.live_id.clone()).collect());
    if !(1..=MAX_PARTS).contains(&ids.len()) {
        return Err(format!("Select between 1 and {MAX_PARTS} recording parts"));
    }
    // Index the bounded request, not the potentially much larger archive group.
    let mut remaining: HashSet<_> = ids.iter().collect();
    let unique = remaining.len() == ids.len();
    for archive in archives.iter().filter(|a| a.storage_available) {
        remaining.remove(&archive.live_id);
        if remaining.is_empty() {
            break;
        }
    }
    if !unique || !remaining.is_empty() {
        return Err("Each live ID must be unique and available under this parent".into());
    }
    Ok(ids)
}

pub(in crate::mcp) async fn generate_whole_clip(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = room(args)?;
    let parent_id = component(args, "parent_id")?;
    let name = args
        .get("output_name")
        .map(|_| component(args, "output_name"))
        .transpose()?;
    if name
        .as_ref()
        .is_some_and(|n| n.len() > 200 || n.starts_with('.') || n.trim() != n)
    {
        return Err("output_name must be a plain filename of at most 200 UTF-8 bytes".into());
    }
    let render = optional_render_settings(args)?;
    let encode = optional(args, "encode_danmu")?.unwrap_or(false);
    let archives = parts(state, &platform, &room_id, &parent_id).await?;
    let ids = selected_parts(&archives, optional(args, "selected_live_ids")?)?;
    let task = rooms::generate_whole_clip(
        command_state!(state),
        encode,
        platform,
        room_id,
        parent_id,
        Some(ids),
        name,
        render,
    )
    .await?;
    Ok(json!({ "task_id": task.id, "status": task.status }))
}

pub(in crate::mcp) async fn get_archive_summary_statuses(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let page = Page::parse(args)?;
    let mut statuses = summary::get_archive_summary_statuses(command_state!(state)).await?;
    statuses.sort_by(|a, b| b.live_id.cmp(&a.live_id));
    Ok(page.result("statuses", statuses))
}

pub(in crate::mcp) async fn get_archive_summary(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id, live_id) = archive(args)?;
    let saved =
        summary::get_archive_summary(command_state!(state), platform, room_id, live_id).await?;
    let result = saved.map(|row| {
        let highlights = row
            .highlights_json
            .as_deref()
            .and_then(|text| serde_json::from_str::<Vec<summary::SummaryHighlight>>(text).ok())
            .unwrap_or_default();
        json!({
            "status": row.status, "stage": row.stage, "task_id": row.task_id,
            "summary_markdown": row.summary_markdown, "highlights": highlights,
            "source_duration": row.source_duration, "updated_at": row.updated_at
        })
    });
    Ok(json!({ "summary": result }))
}

pub(in crate::mcp) async fn generate_archive_summary(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id, live_id) = archive(args)?;
    let task = summary::generate_archive_summary(
        command_state!(state),
        platform,
        room_id,
        live_id,
        optional(args, "force")?.unwrap_or(false),
    )
    .await?;
    Ok(json!({ "task_id": task.id, "status": task.status }))
}

pub(in crate::mcp) async fn delete_archive_summary(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id, live_id) = archive(args)?;
    let saved = state
        .db
        .get_record_summary(&platform, &room_id, &live_id)
        .await?
        .ok_or("No saved summary for this archive")?;
    if saved.status == "processing" {
        return Err("Cannot delete a summary while it is being generated".into());
    }
    summary::delete_archive_summary(command_state!(state), platform, room_id, live_id).await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn update_video_note(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let note: String = argument(args, "note")?;
    if note.chars().count() > 4096 {
        return Err("note is limited to 4096 characters".into());
    }
    video::update_video_note(command_state!(state), id(args)?, note).await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn get_material_usage(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let id = id(args)?;
    state.db.get_video(id).await?;
    let projects = project::get_material_usage(command_state!(state), id).await?;
    Ok(json!({ "projects": projects }))
}

pub(in crate::mcp) async fn get_material_danmu(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let page = Page::parse(args)?;
    let start: f64 = optional(args, "start")?.unwrap_or_default();
    let end: Option<f64> = optional(args, "end")?;
    if start < 0.0 || end.is_some_and(|end| end <= start) {
        return Err("start must be non-negative and end must be after start".into());
    }
    let id = id(args)?;
    let _operation = crate::material::output_operation().await;
    let file = state.db.get_video(id).await?.file;
    recording_storage::validate_key(&file).map_err(|_| "Invalid material filename")?;
    let output = state.config.read().await.output.clone();
    let sidecar = crate::material::danmu_path(Path::new(&file));
    migrate::check_directory(
        Path::new(&output),
        sidecar.parent().ok_or("Invalid material filename")?,
    )
    .map_err(|_| "Invalid material directory")?;
    match tokio::fs::symlink_metadata(Path::new(&output).join(sidecar)).await {
        Ok(meta) if meta.is_file() => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err("Invalid material danmaku file".into()),
    }
    let rows = project::get_material_danmu(command_state!(state), id).await?;
    // As in get_danmu_record, expose seconds, not sidecar milliseconds.
    let records = rows
        .into_iter()
        .map(|row| (row.ts as f64 / 1000.0, row))
        .filter(|(ts, _)| *ts >= start && end.is_none_or(|end| *ts < end))
        .map(|(ts, row)| {
            json!({
                "ts": ts, "type": row.event_type, "content": row.content, "price": row.price
            })
        });
    Ok(page.result("danmu_record", records))
}

pub(in crate::mcp) async fn get_audio_files(state: &State, args: &Value) -> Result<Value, String> {
    let page = Page::parse(args)?;
    let files = audio::get_audio_files(command_state!(state)).await?;
    Ok(page.result("audio_files", files.into_iter().map(|a| json!({
        "id": a.id, "name": a.name, "duration": a.duration, "size": a.size, "created_at": a.created_at
    }))))
}

pub(in crate::mcp) async fn rename_audio_file(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let name: String = argument(args, "name")?;
    if name.trim().is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err("Provide a nonblank audio display name of at most 200 characters".into());
    }
    audio::rename_audio_file(command_state!(state), id(args)?, name).await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn get_audio_usage(state: &State, args: &Value) -> Result<Value, String> {
    let id = id(args)?;
    state.db.get_audio_file(id).await?;
    let projects = audio::get_audio_usage(command_state!(state), id).await?;
    Ok(json!({ "projects": projects }))
}

pub(in crate::mcp) async fn delete_audio_file(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let id = id(args)?;
    audio::delete_unused_audio_file(state, id).await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn get_cover_stickers(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let page = Page::parse(args)?;
    Ok(page.result(
        "stickers",
        sticker::get_cover_stickers(command_state!(state)).await?,
    ))
}

pub(in crate::mcp) async fn list_recording_screenshots(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let page = Page::parse(args)?;
    let names = screenshot::list_recording_screenshots(command_state!(state)).await?;
    Ok(page.result("screenshots", names))
}

pub(in crate::mcp) async fn get_recording_screenshot(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let name = component(args, "name")?;
    let _operation = crate::material::output_operation().await;
    if !screenshot::list_recording_screenshots(command_state!(state))
        .await?
        .contains(&name)
    {
        return Err("Screenshot not found in the gallery".into());
    }
    // The gallery lists regular files only. Recheck path components for
    // symlinks and bound the actual read, not just the reported file size.
    let gallery = Path::new(&state.config.read().await.output).join("screenshots");
    let bytes = recording_storage::RecordingStorage::local(gallery)
        .read_bounded(&name, MAX_IMAGE_BYTES)
        .await
        .map_err(|_| "Cannot read screenshot (8 MiB maximum)")?;
    if !has_png_signature(&bytes) {
        return Err("Screenshot is not a PNG".into());
    }
    Ok(json!({
        "response": { "name": name },
        "parts": [{ "type": "image", "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(bytes) }]
    }))
}

pub(in crate::mcp) async fn save_recording_screenshot(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let image: String = argument(args, "image")?;
    // The last Base64 quartet can represent one byte beyond the 8 MiB limit.
    if image.len() > MAX_IMAGE_URL || (image.len() == MAX_IMAGE_URL && !image.ends_with('=')) {
        return Err("Screenshot exceeds the PNG data URL size limit".into());
    }
    screenshot::save_recording_screenshot(command_state!(state), component(args, "name")?, image)
        .await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn delete_recording_screenshot(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    screenshot::delete_recording_screenshot(command_state!(state), component(args, "name")?)
        .await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn update_upload_render_settings(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let view = upload::update_upload_render_settings(
        command_state!(state),
        id(args)?,
        render_settings(args)?,
    )
    .await?;
    upload_result(view)
}

pub(in crate::mcp) async fn get_workflow_settings(state: &State) -> Result<Value, String> {
    let cfg = state.config.read().await;
    Ok(json!({
        "status_check_interval": cfg.status_check_interval,
        "stream_ipv4_only": cfg.stream_ipv4_only,
        "auto_generate": cfg.auto_generate, "auto_subtitle": cfg.auto_subtitle,
        "subtitle_generator_type": cfg.subtitle_generator_type,
        "danmu_ass_options": cfg.danmu_ass_options,
        "powerlive_sentence_max_length": cfg.powerlive_sentence_max_length,
        "live_start_notify": cfg.live_start_notify, "live_end_notify": cfg.live_end_notify,
        "clip_notify": cfg.clip_notify, "post_notify": cfg.post_notify
    }))
}

pub(in crate::mcp) async fn update_auto_generate(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    config::update_auto_generate(
        command_state!(state),
        argument(args, "enabled")?,
        argument(args, "encode_danmu")?,
        optional_render_settings(args)?,
    )
    .await
    .map_err(|_| "Could not save automatic material settings")?;
    get_workflow_settings(state).await
}

pub(in crate::mcp) async fn update_stream_ipv4_only(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    config::update_stream_ipv4_only(command_state!(state), argument(args, "enabled")?)
        .await
        .map_err(|_| "Could not save the IPv4 preference")?;
    get_workflow_settings(state).await
}

pub(in crate::mcp) async fn update_status_check_interval(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let interval = argument(args, "interval")?;
    if !(10..=3600).contains(&interval) {
        return Err("interval must be between 10 and 3600 seconds".into());
    }
    config::update_status_check_interval(command_state!(state), interval)
        .await
        .map_err(|_| "Could not save the live-room polling interval")?;
    get_workflow_settings(state).await
}

pub(in crate::mcp) async fn update_danmu_ass_options(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let size = argument(args, "font_size")?;
    let opacity = argument(args, "opacity")?;
    if !(12.0..=72.0).contains(&size) || !(0.0..=1.0).contains(&opacity) {
        return Err("font_size must be 12–72 and opacity must be 0–1".into());
    }
    config::update_danmu_ass_options(
        command_state!(state),
        size,
        opacity,
        optional(args, "display_area")?,
    )
    .await
    .map_err(|_| "Could not save danmaku settings")?;
    get_workflow_settings(state).await
}

pub(in crate::mcp) async fn update_subtitle_setting(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    config::update_subtitle_setting(command_state!(state), argument(args, "auto_subtitle")?)
        .await
        .map_err(|_| "Could not update automatic subtitles")?;
    get_workflow_settings(state).await
}

fn dictionary_scope(args: &Value) -> Result<Option<(String, String)>, String> {
    if args.get("platform").is_none() && args.get("room_id").is_none() {
        Ok(None)
    } else {
        room(args).map(Some)
    }
}

pub(in crate::mcp) async fn get_powerlive_hotwords(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let cfg = state.config.read().await;
    let words = match dictionary_scope(args)? {
        None => cfg.powerlive_hotwords.as_slice(),
        Some((platform, room_id)) => cfg
            .powerlive_room_hotwords
            .get(&platform)
            .and_then(|rooms| rooms.get(&room_id))
            .map(Vec::as_slice)
            .unwrap_or_default(),
    };
    Ok(json!({ "hotwords": words }))
}

pub(in crate::mcp) async fn update_powerlive_hotwords(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let (platform, room_id) = dictionary_scope(args)?.unzip();
    let words: Vec<String> = argument(args, "hotwords")?;
    if words.len() > MAX_HOTWORDS
        || words
            .iter()
            .any(|w| w.trim().is_empty() || w.chars().count() > 100)
    {
        return Err(format!(
            "Provide at most {MAX_HOTWORDS} nonblank hotwords of at most 100 characters each"
        ));
    }
    let saved = config::update_powerlive_hotwords(command_state!(state), words, platform, room_id)
        .await
        .map_err(|_| "Could not save PowerLive hotwords")?;
    Ok(json!({ "hotwords": saved }))
}

pub(in crate::mcp) async fn update_powerlive_sentence_max_length(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let length = argument(args, "sentence_max_length")?;
    if !SENTENCE_MAX_LENGTH_RANGE.contains(&length) {
        return Err(format!(
            "sentence_max_length must be in {SENTENCE_MAX_LENGTH_RANGE:?}"
        ));
    }
    config::update_powerlive_sentence_max_length(command_state!(state), length)
        .await
        .map_err(|_| "Could not save PowerLive subtitle length")?;
    get_workflow_settings(state).await
}

pub(in crate::mcp) async fn update_notify(state: &State, args: &Value) -> Result<Value, String> {
    config::update_notify(
        command_state!(state),
        argument(args, "live_start_notify")?,
        argument(args, "live_end_notify")?,
        argument(args, "clip_notify")?,
        argument(args, "post_notify")?,
    )
    .await
    .map_err(|_| "Could not update notifications")?;
    get_workflow_settings(state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools;

    #[test]
    fn shared_registry_exposes_only_library_queries_in_readonly_mode() {
        let all = tools::definitions(false);
        let readonly = tools::definitions(true);
        for (name, _, _) in definitions() {
            let tool = all
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("missing {name}"));
            let read = name.starts_with("get_") || name.starts_with("list_");
            assert_eq!(tool["annotations"]["readOnlyHint"], read, "{name}");
            assert_eq!(readonly.iter().any(|t| t["name"] == name), read, "{name}");
            if name.starts_with("delete_") || name == "generate_archive_summary" {
                assert_eq!(tool["annotations"]["destructiveHint"], true, "{name}");
            }
            if name == "generate_archive_summary" {
                assert_eq!(tool["annotations"]["openWorldHint"], true);
            }
            if let Some(render) = tool["inputSchema"]["properties"].get("render_settings") {
                assert_eq!(render, &render_settings_schema(), "{name}");
            }
        }
        for name in [
            "get_config",
            "get_rtmp_ingest",
            "post_upload",
            "import_audio_file",
            "set_output_path",
        ] {
            assert!(!all.iter().any(|t| t["name"] == name));
        }
    }

    #[test]
    fn invalid_choices_are_not_treated_as_defaults() {
        assert_eq!(
            storage_selection(&json!({"use_default":true})).unwrap(),
            None
        );
        for args in [
            json!({}),
            json!({"use_default":false}),
            json!({"storage_backend_id":"../local"}),
            json!({"use_default":true,"storage_backend_id":"local"}),
        ] {
            assert!(storage_selection(&args).is_err());
        }
        for name in ["", "../escape", "C:\\recordings", "NUL.mp4", "a/b"] {
            assert!(component(&json!({"output_name":name}), "output_name").is_err());
        }
        for args in [
            json!({"limit":0}),
            json!({"offset":-1}),
            json!({"limit":MAX_PAGE+1}),
        ] {
            assert!(Page::parse(&args).is_err());
        }
        for settings in [
            json!({}),
            json!({"codec":"h264","priority":"speed"}),
            json!({"codec":"hevc","priority":"speed","bitrate_kbps":499}),
        ] {
            assert!(render_settings(&json!({"render_settings":settings})).is_err());
        }
        assert!(dictionary_scope(&json!({"room_id":"123"})).is_err());
        assert!(dictionary_scope(&json!({"platform":"bilibili"})).is_err());
    }
}

#[cfg(all(test, feature = "headless"))]
mod headless_tests {
    use super::*;
    use crate::{
        database::{audio::AudioRow, project::ProjectRow, video::VideoRow},
        mcp::tools::call,
        state::test_state,
    };

    #[tokio::test]
    async fn readonly_rejects_every_write_even_when_called_directly() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state(dir.path()).await;
        state.readonly = true;
        for (name, _, _) in definitions() {
            if !name.starts_with("get_") && !name.starts_with("list_") {
                let error = call(&state, name, json!({})).await.unwrap_err();
                assert!(error.contains("read-only"), "{name}: {error}");
            }
        }
    }

    #[tokio::test]
    async fn rooms_and_settings_use_real_preferences_without_disclosing_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).await;
        let room = json!({"platform":"bilibili", "room_id":"123"});
        let disable = json!({"platform":"bilibili", "room_id":"123", "enabled":false});
        assert!(call(&state, "set_recorder_enabled", disable.clone())
            .await
            .is_err());
        state
            .db
            .add_recorder_with_storage(PlatformType::BiliBili, "123", "secret", None)
            .await
            .unwrap();
        state.config.write().await.openai_api_key = "secret".into();
        let storage = call(&state, "get_recording_storage_backends", json!({}))
            .await
            .unwrap();
        assert_eq!(
            storage["backends"],
            json!([{"id":"default","type":"local"}])
        );
        let mut select = room.clone();
        select["storage_backend_id"] = storage["default_backend"].clone();
        let saved = call(&state, "set_recorder_storage", select).await.unwrap();
        assert!(!saved.to_string().contains("secret"));
        call(&state, "set_recorder_enabled", disable).await.unwrap();
        let mut audio = room.clone();
        audio["enabled"] = json!(true);
        call(&state, "set_recorder_audio_only", audio)
            .await
            .unwrap();
        let status = call(&state, "get_recorder_status", room.clone())
            .await
            .unwrap();
        assert_eq!(status["audio_only"], true);
        assert_eq!(status["auto_start"], false);
        assert_eq!(status["storage_backend_id"], "default");
        assert!(!status.to_string().contains("secret"));
        let mut reset = room.clone();
        reset["use_default"] = json!(true);
        let saved = call(&state, "set_recorder_storage", reset).await.unwrap();
        assert!(saved["storage_backend_id"].is_null());
        let stats = call(&state, "get_library_stats", json!({})).await.unwrap();
        assert_eq!(stats["archive_bytes"], 0);
        assert_eq!(stats["today_record_count"], 0);
        let settings = call(
            &state,
            "update_status_check_interval",
            json!({"interval":45}),
        )
        .await
        .unwrap();
        assert_eq!(settings["status_check_interval"], 45);
        let settings = call(&state, "update_stream_ipv4_only", json!({"enabled":true}))
            .await
            .unwrap();
        assert_eq!(settings["stream_ipv4_only"], true);
        assert!(!settings.to_string().contains("secret"));
        assert!(settings.get("output").is_none());
        assert!(call(
            &state,
            "update_danmu_ass_options",
            json!({"font_size":36,"opacity":2})
        )
        .await
        .is_err());
        let mut words = room.clone();
        words["hotwords"] = json!([" 声音 ", "声音"]);
        call(&state, "update_powerlive_hotwords", words)
            .await
            .unwrap();
        assert_eq!(
            call(&state, "get_powerlive_hotwords", room).await.unwrap()["hotwords"],
            json!(["声音"])
        );
        assert_eq!(
            call(&state, "get_powerlive_hotwords", json!({}))
                .await
                .unwrap()["hotwords"],
            json!([])
        );
    }

    #[tokio::test]
    async fn whole_session_checks_membership_and_summaries_do_not_return_transcripts() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).await;
        for id in ["1", "2"] {
            state
                .db
                .add_record(PlatformType::BiliBili, "session", id, "123", "title", None)
                .await
                .unwrap();
        }
        let mut rows = parts(&state, "bilibili", "123", "session").await.unwrap();
        for row in &mut rows {
            row.storage_available = true;
        }
        assert_eq!(selected_parts(&rows, None).unwrap(), ["1", "2"]);
        assert_eq!(
            selected_parts(&rows, Some(vec!["2".into(), "1".into()])).unwrap(),
            ["2", "1"]
        );
        for ids in [vec![], vec!["3".into()], vec!["1".into(), "1".into()]] {
            assert!(selected_parts(&rows, Some(ids)).is_err());
        }
        rows[0].storage_available = false;
        assert!(selected_parts(&rows, None).is_err());
        assert!(selected_parts(&rows, Some(vec!["1".into()])).is_err());
        assert_eq!(
            selected_parts(&rows, Some(vec!["2".into()])).unwrap(),
            ["2"]
        );

        let args = json!({"platform":"bilibili","room_id":"123","live_id":"1"});
        state
            .db
            .start_record_summary("bilibili", "123", "1", "task", false)
            .await
            .unwrap();
        assert!(call(&state, "delete_archive_summary", args.clone())
            .await
            .is_err());
        state
            .db
            .save_record_summary_subtitle("bilibili", "123", "1", "srt", "transcript", 10.0)
            .await
            .unwrap();
        state
            .db
            .complete_record_summary(
                "bilibili",
                "123",
                "1",
                "overview",
                r#"[{"start_seconds":1,"end_seconds":2,"title":"topic","reason":"why"}]"#,
                "provider",
                "model",
            )
            .await
            .unwrap();
        let value = call(&state, "get_archive_summary", args.clone())
            .await
            .unwrap();
        assert_eq!(value["summary"]["highlights"][0]["title"], "topic");
        assert!(!value.to_string().contains("transcript"));
        call(&state, "delete_archive_summary", args.clone())
            .await
            .unwrap();
        assert!(call(&state, "get_archive_summary", args).await.unwrap()["summary"].is_null());
    }

    #[tokio::test]
    async fn material_danmu_uses_seconds_and_rendering_changes_only_the_draft() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).await;
        let video = state
            .db
            .add_video(&VideoRow {
                id: 0,
                room_id: "123".into(),
                platform: "bilibili".into(),
                file: "clip.mp4".into(),
                title: "clip".into(),
                size: 1,
                duration: 10.0,
                length: 10,
                status: 0,
                area: 0,
                cover: String::new(),
                note: String::new(),
                bvid: String::new(),
                desc: String::new(),
                tags: String::new(),
                created_at: String::new(),
                live_id: String::new(),
                source: String::new(),
                danmu_embedded: false,
            })
            .await
            .unwrap();
        let output = state.config.read().await.output.clone();
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(
            Path::new(&output).join("clip.danmu.json"),
            r#"[
            {"ts":100,"type":"danmu","content":"before"},
            {"ts":1500,"type":"danmu","content":"first"},
            {"ts":2000,"type":"danmu","content":"second"},
            {"ts":3000,"type":"danmu","content":"end"}]"#,
        )
        .unwrap();
        let mut args = json!({"id":video.id,"start":1.5,"end":3,"limit":1});
        let page = call(&state, "get_material_danmu", args.clone())
            .await
            .unwrap();
        assert_eq!(page["danmu_record"][0]["ts"], 1.5);
        assert_eq!(page["has_more"], true);
        args["offset"] = json!(1);
        assert_eq!(
            call(&state, "get_material_danmu", args).await.unwrap()["has_more"],
            false
        );
        call(
            &state,
            "update_video_note",
            json!({"id":video.id,"note":"记号"}),
        )
        .await
        .unwrap();
        assert_eq!(state.db.get_video(video.id).await.unwrap().note, "记号");
        let draft = call(
            &state,
            "create_upload_draft",
            json!({"source":"material","source_id":video.id,"title":"title"}),
        )
        .await
        .unwrap();
        let updated = call(&state, "update_upload_render_settings", json!({
            "id":draft["upload"]["id"], "render_settings":{"codec":"h264","priority":"quality","bitrate_kbps":5000,"resolution":"square"}
        })).await.unwrap();
        assert_eq!(updated["upload"]["status"], "draft");
        assert_eq!(updated["upload"]["render_settings"]["bitrate_kbps"], 5000);
        assert_eq!(updated["upload"]["render_settings"]["resolution"], "square");
    }

    #[tokio::test]
    async fn short_accents_are_reusable_library_audio_and_never_overwrite_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state(dir.path()).await;
        let name = "prepare_sound_effect";
        let args = json!({"preset":"ping"});
        state.readonly = true;
        assert!(call(&state, name, args.clone()).await.is_err());
        state.readonly = false;
        assert!(call(&state, name, json!({"preset":"../file"}))
            .await
            .is_err());
        assert!(state.db.get_audio_files().await.unwrap().is_empty());
        let (first, second) = tokio::join!(
            call(&state, name, args.clone()),
            call(&state, name, args.clone())
        );
        let first = first.unwrap();
        assert_eq!(first, second.unwrap());
        assert_eq!(first["duration"], 1.);
        assert!(first.get("file").is_none());
        let id = first["audio_id"].as_i64().unwrap();
        state.db.rename_audio_file(id, "custom").await.unwrap();
        assert_eq!(call(&state, name, args.clone()).await.unwrap(), first);
        for preset in ["chime", "slip", "landing"] {
            call(&state, name, json!({"preset":preset})).await.unwrap();
        }
        let files = state.db.get_audio_files().await.unwrap();
        assert_eq!(files.len(), 4);
        let output = std::path::PathBuf::from(&state.config.read().await.output);
        for file in &files {
            let mut wav = hound::WavReader::open(output.join(&file.file)).unwrap();
            assert_eq!(wav.duration(), wav.spec().sample_rate);
            let peak = wav
                .samples::<i16>()
                .map(|s| s.unwrap().unsigned_abs())
                .max()
                .unwrap();
            assert!((2000..15000).contains(&peak));
        }
        let file = output.join(state.db.get_audio_file(id).await.unwrap().file);
        std::fs::write(&file, b"edited").unwrap();
        assert!(call(&state, name, args).await.is_err());
        assert_eq!(std::fs::read(file).unwrap(), b"edited");
    }

    #[tokio::test]
    async fn audio_deletion_refuses_project_cascades_and_paths_outside_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).await;
        let audio = state
            .db
            .add_audio_file(&AudioRow {
                id: 0,
                name: "music".into(),
                file: "audio/music.wav".into(),
                duration: 4.0,
                size: 1,
                created_at: String::new(),
            })
            .await
            .unwrap();
        let args = json!({"id":audio.id});
        call(
            &state,
            "rename_audio_file",
            json!({"id":audio.id,"name":"new"}),
        )
        .await
        .unwrap();
        let list = call(&state, "get_audio_files", json!({})).await.unwrap();
        assert_eq!(list["audio_files"][0]["name"], "new");
        let timeline = json!({"audio_tracks":[{"id":"t","items":[
            {"id":"a","clip_id":"c","start":0,"duration":1,"kind":"file","audio_id":audio.id}
        ]}]})
        .to_string();
        let project = state
            .db
            .add_project(&ProjectRow {
                id: 0,
                room_id: "123".into(),
                platform: "bilibili".into(),
                title: "project".into(),
                timeline,
                note: String::new(),
                cover: String::new(),
                profile: String::new(),
                status: 0,
                bvid: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
            })
            .await
            .unwrap();
        let usage = call(&state, "get_audio_usage", args.clone()).await.unwrap();
        assert_eq!(usage["projects"][0]["id"], project.id);
        assert!(call(&state, "delete_audio_file", args.clone())
            .await
            .is_err());
        assert_eq!(
            state.db.get_project(project.id).await.unwrap().timeline,
            project.timeline
        );
        state.db.delete_project(project.id).await.unwrap();
        call(&state, "delete_audio_file", args).await.unwrap();
        assert!(state.db.get_audio_file(audio.id).await.is_err());
        let bad = state
            .db
            .add_audio_file(&AudioRow {
                file: "audio/../clip.mp4".into(),
                ..audio
            })
            .await
            .unwrap();
        assert!(call(&state, "delete_audio_file", json!({"id":bad.id}))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn gallery_round_trip_is_confined_to_listed_png_files() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).await;
        let name = "录播截图_123.png";
        call(
            &state,
            "save_recording_screenshot",
            json!({"name":name,"image":"data:image/png;base64,iVBORw0KGgo="}),
        )
        .await
        .unwrap();
        let list = call(&state, "list_recording_screenshots", json!({}))
            .await
            .unwrap();
        assert_eq!(list["screenshots"], json!([name]));
        let image = call(&state, "get_recording_screenshot", json!({"name":name}))
            .await
            .unwrap();
        assert_eq!(image["parts"][0]["mimeType"], "image/png");
        assert_eq!(image["parts"][0]["data"], "iVBORw0KGgo=");
        for tool in ["get_recording_screenshot", "delete_recording_screenshot"] {
            assert!(call(&state, tool, json!({"name":"../outside.png"}))
                .await
                .is_err());
        }
        call(&state, "delete_recording_screenshot", json!({"name":name}))
            .await
            .unwrap();
        assert!(
            call(&state, "get_recording_screenshot", json!({"name":name}))
                .await
                .is_err()
        );
    }
}
