//! The in-process BSR tool catalog and dispatcher. The optional HTTP listener
//! and Rig are clients of this module; neither needs the other to be running.

use base64::Engine;
use recorder::platforms::PlatformType;
use rig_core::completion::ToolDefinition;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Component, Path};

#[cfg(feature = "gui")]
use tauri::Manager;

use super::{jobs, workflow};
use crate::{agent, handlers, image_signature::ImageFormat, state::State};

mod preview;
pub(crate) use preview::PreviewSlot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read,
    RemoveAccount,
    AddRecorder,
    RemoveRecorder,
    GetRecorderStatus,
    SetRecorderEnabled,
    SetRecorderAudioOnly,
    GetRecordingStorageBackends,
    SetRecorderStorage,
    GetLibraryStats,
    GetArchivesByParentId,
    GenerateWholeClip,
    GetArchiveSummaryStatuses,
    GetArchiveSummary,
    GenerateArchiveSummary,
    DeleteArchiveSummary,
    UpdateVideoNote,
    GetMaterialUsage,
    GetMaterialDanmu,
    GetAudioFiles,
    PrepareSoundEffect,
    RenameAudioFile,
    GetAudioUsage,
    DeleteAudioFile,
    GetCoverStickers,
    ListRecordingScreenshots,
    GetRecordingScreenshot,
    SaveRecordingScreenshot,
    DeleteRecordingScreenshot,
    UpdateUploadRenderSettings,
    GetWorkflowSettings,
    UpdateAutoGenerate,
    UpdateStreamIpv4Only,
    UpdateStatusCheckInterval,
    UpdateDanmuAssOptions,
    UpdateSubtitleSetting,
    GetPowerliveHotwords,
    UpdatePowerliveHotwords,
    UpdatePowerliveSentenceMaxLength,
    UpdateNotify,
    DeleteArchive,
    DeleteArchives,
    DeleteBackgroundTask,
    GetVideoCover,
    GetVideoSubtitle,
    DeleteVideo,
    GenerateVideoSubtitle,
    EncodeVideoSubtitle,
    ClipRange,
    GenerateArchiveSubtitle,
    InspectMaterialStory,
    ReviewExportAudio,
    ExtractVideoFrames,
    #[cfg(feature = "gui")]
    GetVideoMetadata,
    #[cfg(feature = "gui")]
    GetArchiveMetadata,
    #[cfg(feature = "gui")]
    MergeVideos,
    #[cfg(feature = "gui")]
    ExtractVideoAudio,
    GetTask,
    CancelTask,
    GenerateMaterials,
    GetProject,
    PlanGraphicStory,
    CreateProject,
    SetProjectClips,
    ImportProjectSubtitles,
    PrepareRoughSubtitles,
    GetProjectComposition,
    EditProjectComposition,
    CutProjectRanges,
    AnalyzeMaterialRhythm,
    HighlightDanmu,
    PreviewProjectFrames,
    UpdateProjectInfo,
    UpdateProjectOutputSettings,
    DeleteProject,
    ExportProject,
    GetVideoTypelist,
    GetUploads,
    GetUpload,
    CreateUploadDraft,
    UpdateUploadDraft,
    DesignUploadCover,
    DesignUploadCoverAi,
    ApplyUploadCover,
    UpdateUploadDanmu,
    DeleteUpload,
}

struct ActionCapabilities {
    readonly: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
}

impl Action {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "get_accounts"
            | "get_recorder_list"
            | "get_recorder_info"
            | "get_archives"
            | "get_archive"
            | "get_recent_record"
            | "get_recent_record_all"
            | "get_videos"
            | "get_all_videos"
            | "get_video"
            | "get_projects"
            | "get_background_tasks"
            | "get_archive_subtitle"
            | "get_danmu_record"
            | "find_clip_candidates"
            | "inspect_archive_range"
            | "analyze_danmu_highlights"
            | "search_danmu_keywords" => Self::Read,
            "remove_account" => Self::RemoveAccount,
            "add_recorder" => Self::AddRecorder,
            "remove_recorder" => Self::RemoveRecorder,
            "get_recorder_status" => Self::GetRecorderStatus,
            "set_recorder_enabled" => Self::SetRecorderEnabled,
            "set_recorder_audio_only" => Self::SetRecorderAudioOnly,
            "get_recording_storage_backends" => Self::GetRecordingStorageBackends,
            "set_recorder_storage" => Self::SetRecorderStorage,
            "get_library_stats" => Self::GetLibraryStats,
            "get_archives_by_parent_id" => Self::GetArchivesByParentId,
            "generate_whole_clip" => Self::GenerateWholeClip,
            "get_archive_summary_statuses" => Self::GetArchiveSummaryStatuses,
            "get_archive_summary" => Self::GetArchiveSummary,
            "generate_archive_summary" => Self::GenerateArchiveSummary,
            "delete_archive_summary" => Self::DeleteArchiveSummary,
            "update_video_note" => Self::UpdateVideoNote,
            "get_material_usage" => Self::GetMaterialUsage,
            "get_material_danmu" => Self::GetMaterialDanmu,
            "get_audio_files" => Self::GetAudioFiles,
            "prepare_sound_effect" => Self::PrepareSoundEffect,
            "rename_audio_file" => Self::RenameAudioFile,
            "get_audio_usage" => Self::GetAudioUsage,
            "delete_audio_file" => Self::DeleteAudioFile,
            "get_cover_stickers" => Self::GetCoverStickers,
            "list_recording_screenshots" => Self::ListRecordingScreenshots,
            "get_recording_screenshot" => Self::GetRecordingScreenshot,
            "save_recording_screenshot" => Self::SaveRecordingScreenshot,
            "delete_recording_screenshot" => Self::DeleteRecordingScreenshot,
            "update_upload_render_settings" => Self::UpdateUploadRenderSettings,
            "get_workflow_settings" => Self::GetWorkflowSettings,
            "update_auto_generate" => Self::UpdateAutoGenerate,
            "update_stream_ipv4_only" => Self::UpdateStreamIpv4Only,
            "update_status_check_interval" => Self::UpdateStatusCheckInterval,
            "update_danmu_ass_options" => Self::UpdateDanmuAssOptions,
            "update_subtitle_setting" => Self::UpdateSubtitleSetting,
            "get_powerlive_hotwords" => Self::GetPowerliveHotwords,
            "update_powerlive_hotwords" => Self::UpdatePowerliveHotwords,
            "update_powerlive_sentence_max_length" => Self::UpdatePowerliveSentenceMaxLength,
            "update_notify" => Self::UpdateNotify,
            "delete_archive" => Self::DeleteArchive,
            "delete_archives" => Self::DeleteArchives,
            "delete_background_task" => Self::DeleteBackgroundTask,
            "get_video_cover" => Self::GetVideoCover,
            "get_video_subtitle" => Self::GetVideoSubtitle,
            "delete_video" => Self::DeleteVideo,
            "generate_video_subtitle" => Self::GenerateVideoSubtitle,
            "encode_video_subtitle" => Self::EncodeVideoSubtitle,
            "clip_range" => Self::ClipRange,
            "generate_archive_subtitle" => Self::GenerateArchiveSubtitle,
            "extract_video_frames" => Self::ExtractVideoFrames,
            "inspect_material_story" => Self::InspectMaterialStory,
            "review_export_audio" => Self::ReviewExportAudio,
            #[cfg(feature = "gui")]
            "get_video_metadata" => Self::GetVideoMetadata,
            #[cfg(feature = "gui")]
            "get_archive_metadata" => Self::GetArchiveMetadata,
            #[cfg(feature = "gui")]
            "merge_videos" => Self::MergeVideos,
            #[cfg(feature = "gui")]
            "extract_video_audio" => Self::ExtractVideoAudio,
            "get_task" => Self::GetTask,
            "cancel_task" => Self::CancelTask,
            "generate_materials" => Self::GenerateMaterials,
            "get_project" => Self::GetProject,
            "plan_graphic_story" => Self::PlanGraphicStory,
            "create_project" => Self::CreateProject,
            "set_project_clips" => Self::SetProjectClips,
            "import_project_subtitles" => Self::ImportProjectSubtitles,
            "prepare_rough_subtitles" => Self::PrepareRoughSubtitles,
            "get_project_composition" => Self::GetProjectComposition,
            "edit_project_composition" => Self::EditProjectComposition,
            "cut_project_ranges" => Self::CutProjectRanges,
            "analyze_material_rhythm" => Self::AnalyzeMaterialRhythm,
            "highlight_danmu" => Self::HighlightDanmu,
            "preview_project_frames" => Self::PreviewProjectFrames,
            "update_project_info" => Self::UpdateProjectInfo,
            "update_project_output_settings" => Self::UpdateProjectOutputSettings,
            "delete_project" => Self::DeleteProject,
            "export_project" => Self::ExportProject,
            "get_video_typelist" => Self::GetVideoTypelist,
            "get_uploads" => Self::GetUploads,
            "get_upload" => Self::GetUpload,
            "create_upload_draft" => Self::CreateUploadDraft,
            "update_upload_draft" => Self::UpdateUploadDraft,
            "design_upload_cover" => Self::DesignUploadCover,
            "design_upload_cover_ai" => Self::DesignUploadCoverAi,
            "apply_upload_cover" => Self::ApplyUploadCover,
            "update_upload_danmu" => Self::UpdateUploadDanmu,
            "delete_upload" => Self::DeleteUpload,
            _ => return None,
        })
    }

    fn capabilities(self) -> ActionCapabilities {
        const WRITE: ActionCapabilities = ActionCapabilities {
            readonly: false,
            destructive: false,
            idempotent: false,
            open_world: false,
        };
        const READ_ONLY: ActionCapabilities = ActionCapabilities {
            readonly: true,
            idempotent: true,
            ..WRITE
        };
        const DESTRUCTIVE: ActionCapabilities = ActionCapabilities {
            destructive: true,
            ..WRITE
        };

        match self {
            Self::Read
            | Self::GetRecorderStatus
            | Self::GetRecordingStorageBackends
            | Self::GetLibraryStats
            | Self::GetArchivesByParentId
            | Self::GetArchiveSummaryStatuses
            | Self::GetArchiveSummary
            | Self::GetMaterialUsage
            | Self::GetMaterialDanmu
            | Self::GetAudioFiles
            | Self::GetAudioUsage
            | Self::GetCoverStickers
            | Self::ListRecordingScreenshots
            | Self::GetRecordingScreenshot
            | Self::GetWorkflowSettings
            | Self::GetPowerliveHotwords
            | Self::GetVideoCover
            | Self::GetVideoSubtitle
            | Self::ExtractVideoFrames
            | Self::InspectMaterialStory
            | Self::ReviewExportAudio
            | Self::GetTask
            | Self::GetProject
            | Self::PlanGraphicStory
            | Self::GetProjectComposition
            | Self::AnalyzeMaterialRhythm
            | Self::PreviewProjectFrames
            | Self::GetUploads
            | Self::GetUpload
            | Self::DesignUploadCover => READ_ONLY,
            #[cfg(feature = "gui")]
            Self::GetVideoMetadata | Self::GetArchiveMetadata => READ_ONLY,
            Self::GetVideoTypelist => ActionCapabilities {
                open_world: true,
                ..READ_ONLY
            },

            Self::PrepareSoundEffect | Self::ImportProjectSubtitles => ActionCapabilities {
                idempotent: true,
                ..WRITE
            },
            Self::AddRecorder
            | Self::SetRecorderAudioOnly
            | Self::SetRecorderStorage
            | Self::GenerateWholeClip
            | Self::UpdateAutoGenerate
            | Self::UpdateSubtitleSetting => ActionCapabilities {
                open_world: true,
                ..WRITE
            },
            Self::UpdateVideoNote
            | Self::RenameAudioFile
            | Self::SaveRecordingScreenshot
            | Self::UpdateUploadRenderSettings
            | Self::UpdateStreamIpv4Only
            | Self::UpdateStatusCheckInterval
            | Self::UpdateDanmuAssOptions
            | Self::UpdatePowerliveSentenceMaxLength
            | Self::UpdateNotify
            | Self::EncodeVideoSubtitle
            | Self::ClipRange
            | Self::CancelTask
            | Self::GenerateMaterials
            | Self::CreateProject
            | Self::PrepareRoughSubtitles
            | Self::HighlightDanmu
            | Self::UpdateProjectInfo
            | Self::UpdateProjectOutputSettings
            | Self::ExportProject
            | Self::CreateUploadDraft
            | Self::UpdateUploadDraft
            | Self::DesignUploadCoverAi
            | Self::UpdateUploadDanmu => WRITE,
            #[cfg(feature = "gui")]
            Self::MergeVideos | Self::ExtractVideoAudio => WRITE,

            Self::RemoveAccount
            | Self::SetRecorderEnabled
            | Self::GenerateArchiveSummary
            | Self::DeleteArchiveSummary
            | Self::GenerateVideoSubtitle
            | Self::GenerateArchiveSubtitle => ActionCapabilities {
                open_world: true,
                ..DESTRUCTIVE
            },
            Self::RemoveRecorder
            | Self::DeleteAudioFile
            | Self::DeleteRecordingScreenshot
            | Self::UpdatePowerliveHotwords
            | Self::DeleteArchive
            | Self::DeleteArchives
            | Self::DeleteBackgroundTask
            | Self::DeleteVideo
            | Self::SetProjectClips
            | Self::EditProjectComposition
            | Self::CutProjectRanges
            | Self::DeleteProject
            | Self::ApplyUploadCover
            | Self::DeleteUpload => DESTRUCTIVE,
        }
    }
}

pub(crate) fn readonly(_state: &State) -> bool {
    #[cfg(feature = "headless")]
    {
        _state.readonly
    }
    #[cfg(not(feature = "headless"))]
    {
        false
    }
}

fn resolve_action(name: &str, readonly: bool) -> Result<Action, String> {
    let action = Action::from_name(name).ok_or_else(|| format!("Unknown BSR tool: {name}"))?;
    if readonly && !action.capabilities().readonly {
        return Err("BSR is running in read-only mode; this tool is disabled".into());
    }
    Ok(action)
}

pub(crate) fn mutates(name: &str) -> bool {
    Action::from_name(name).is_some_and(|action| !action.capabilities().readonly)
}

/// Rig bypasses the RPC boundary. Check the same schema it advertised before
/// dispatch; `call` independently enforces the current build and read-only mode.
pub(crate) fn validate_agent_args(tool: &ToolDefinition, args: &Value) -> Result<(), String> {
    super::protocol::validate_arguments(&tool.parameters, args, "arguments")
}

/// Keep enough information to resume an interrupted turn without replaying a
/// mutation. Never copy whole tool inputs or outputs (images, profiles, etc.).
pub(crate) fn write_receipt(name: &str, args: &Value, output: &Value) -> Option<Value> {
    if !mutates(name) || output["dry_run"] == true {
        return None;
    }
    let mut receipt = json!({});
    let target = args.get("clip_range_params").unwrap_or(args);
    for key in [
        "id",
        "platform",
        "room_id",
        "live_id",
        "live_ids",
        "video_id",
        "clip_id",
        "source_id",
        "parent_id",
    ] {
        if let Some(value) = target.get(key) {
            receipt[key] = value.clone();
        }
    }
    // Fast jobs return their products under `result`; slower jobs only give
    // us the task ID. The next turn can query that ID for the latest status.
    for key in [
        "task_id",
        "status",
        "audio_id",
        "video_id",
        "material_ids",
        "project_id",
        "edited_ids",
        "imported_clips",
        "imported_cues",
        "replaced_local_cues",
        "visible_cues",
        "missing_material_ids",
        "local_cues",
        "skipped_existing",
        "skipped_no_cues",
    ] {
        if let Some(value) = output.get(key).or_else(|| output["result"].get(key)) {
            receipt[key] = value.clone();
        }
    }
    for (key, pointer) in [
        ("project_id", "/project/id"),
        ("upload_id", "/upload/id"),
        ("design_id", "/response/design_id"),
        ("status", "/task/status"),
    ] {
        if let Some(value) = output.pointer(pointer) {
            receipt[key] = value.clone();
        }
    }
    Some(receipt)
}

/// Revalidate user-approved transcription and pending legacy actions against
/// the current mode and schema. Never expose confirmation as a model tool.
pub(crate) async fn confirm_call(state: &State, name: &str, args: Value) -> Result<Value, String> {
    let readonly = readonly(state);
    // A server-derived approval, not an action in the model or MCP catalog.
    if name == handlers::project::TRANSCRIBE_BATCH {
        if readonly {
            return Err("Read-only mode cannot transcribe project materials".into());
        }
        let batch = handlers::project::approved_batch(state, args).await?;
        let record = jobs::TaskRecord {
            task_type: handlers::project::TRANSCRIBE_BATCH,
            metadata: batch.metadata(),
        };
        let background = state.clone();
        let task = jobs::new_task_id();
        let id = task.clone();
        return jobs::start(state, task, record.task_type, Some(record), async move {
            batch.run(&background, &id).await
        })
        .await;
    }
    if matches!(
        resolve_action(name, readonly)?,
        Action::Read | Action::GetTask | Action::GetProject
    ) {
        return Err(format!("Not a confirmable BSR tool: {name}"));
    }
    let definition = agent_definitions(readonly)
        .find(|tool| tool.name == name)
        .ok_or_else(|| format!("Unknown BSR tool: {name}"))?;
    validate_agent_args(&definition, &args)?;
    call(state, name, args).await
}

fn catalog(readonly: bool) -> impl Iterator<Item = (Action, ToolDefinition)> {
    let base = agent::base_tool_definitions();
    let clip_range_params = base
        .iter()
        .find(|tool| tool.name == "clip_range")
        .map(|tool| tool.parameters["properties"]["clip_range_params"].clone())
        .expect("clip_range provides the generate_materials schema");
    let workflow = workflow::definitions(clip_range_params).into_iter().map(
        |(name, description, mut parameters)| {
            include_supported_platforms(&mut parameters);
            ToolDefinition {
                name: name.into(),
                description,
                parameters,
            }
        },
    );
    base.into_iter()
        .chain(workflow)
        .filter_map(move |mut tool| {
            let action = resolve_action(&tool.name, readonly).ok()?;
            constrain_schema(&tool.name, &mut tool.parameters);
            Some((action, tool))
        })
}

pub(crate) fn agent_definitions(readonly: bool) -> impl Iterator<Item = ToolDefinition> {
    catalog(readonly).map(move |(action, mut tool)| {
        if !readonly && action == Action::PreviewProjectFrames {
            tool.parameters = workflow::preview_project_frames_schema(true);
        }
        tool
    })
}

pub(super) fn definitions(readonly: bool) -> Vec<Value> {
    catalog(readonly)
        .map(|(action, tool)| {
            let capabilities = action.capabilities();
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.parameters,
                "annotations": {
                    "readOnlyHint": capabilities.readonly,
                    "destructiveHint": capabilities.destructive,
                    "idempotentHint": capabilities.idempotent,
                    "openWorldHint": capabilities.open_world
                }
            })
        })
        .collect()
}

/// Shared by the material tools and the project/upload workflow.
pub(crate) fn render_resolution_schema() -> Value {
    use crate::project::RenderResolution;
    json!({
        "type": "string",
        "enum": [
            RenderResolution::Original, RenderResolution::Uhd4k, RenderResolution::Qhd2k,
            RenderResolution::FullHd1080p, RenderResolution::Portrait, RenderResolution::Square
        ],
        "default": RenderResolution::default(),
        "description": "Original keeps source dimensions. Fixed canvases: 4k 3840×2160, 2k 2560×1440, 1080p 1920×1080, portrait 1080×1920, square 1080×1080. Fit without cropping; black bars may appear."
    })
}

fn include_supported_platforms(schema: &mut Value) {
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for (name, property) in properties {
            if name == "platform" {
                property["enum"] = json!(PlatformType::ALL.map(|platform| platform.as_str()));
            }
            include_supported_platforms(property);
        }
    }
    if let Some(items) = schema.get_mut("items") {
        include_supported_platforms(items);
    }
}

fn constrain_schema(name: &str, schema: &mut Value) {
    let properties = &mut schema["properties"];
    match name {
        "get_archives" | "get_recent_record" | "get_recent_record_all" => {
            properties["offset"]["minimum"] = json!(0);
            properties["limit"]["minimum"] = json!(1);
            properties["limit"]["maximum"] = json!(1000);
        }
        "analyze_danmu_highlights" => {
            properties["time_window"]["minimum"] = json!(1);
            properties["min_density"]["minimum"] = json!(1);
        }
        "search_danmu_keywords" => {
            properties["context_seconds"]["minimum"] = json!(0);
            properties["keywords"]["minItems"] = json!(1);
            properties["keywords"]["maxItems"] = json!(100);
            properties["keywords"]["items"]["minLength"] = json!(1);
        }
        "delete_archives" => {
            properties["live_ids"]["minItems"] = json!(1);
        }
        "encode_video_subtitle" => {
            properties["srt_style"]["description"] = json!("Comma-separated ASS overrides using FontName, FontSize, PrimaryColour, OutlineColour, Outline, Alignment, MarginV, MarginL, MarginR. Font names may contain letters, digits, spaces, hyphens, underscores, periods or parentheses. Colors use &H followed by 6 or 8 hex digits. Use an empty string for default styling; filter expressions, paths and URLs are not accepted.");
            properties["srt_style"]["maxLength"] = json!(2048);
        }
        "clip_range" => {
            constrain_clip_range_params(&mut properties["clip_range_params"]);
        }
        "generate_materials" => {
            constrain_clip_range_params(&mut properties["clip_range_params"]);
            // Each range is its own material unless they are merged.
            properties["clip_range_params"]["properties"]["transition"]["description"] =
                json!("Transition between ranges joined with merge.");
        }
        "get_danmu_record" | "get_archive_subtitle" => {
            properties["start"]["minimum"] = json!(0);
            properties["end"]["exclusiveMinimum"] = json!(0);
        }
        "extract_video_frames" => {
            properties["max_frames"]["minimum"] = json!(1);
            properties["max_frames"]["maximum"] = json!(10);
            properties["max_frames"]["default"] = json!(5);
            properties["timestamps"]["maxItems"] = json!(10);
            properties["timestamps"]["items"]["minimum"] = json!(0);
        }
        "merge_videos" => {
            properties["video_ids"]["minItems"] = json!(1);
        }
        _ => {}
    }
}

/// Fields of `clip_range_params` clients may leave out.
const CLIP_RANGE_DEFAULTS: [&str; 5] = ["note", "cover", "danmu", "local_offset", "fix_encoding"];

/// The value of a field of `clip_range_params` left out.
fn clip_range_default(field: &str) -> Value {
    match field {
        "danmu" | "fix_encoding" => json!(false),
        "local_offset" => json!(0),
        _ => json!(""),
    }
}

/// Describe the clip parameters for clients, which may omit the fields with
/// defaults.
fn constrain_clip_range_params(params: &mut Value) {
    let clip = &mut params["properties"];
    // The backend stores this offset as an i64, although the older
    // assistant schema allowed arbitrary JSON numbers.
    clip["local_offset"]["type"] = json!("integer");
    clip["local_offset"]["description"] = json!("Seconds the danmaku were realigned by in the player; 0 unless the user adjusted it. Default 0.");
    clip["ranges"]["minItems"] = json!(1);
    clip["ranges"]["description"] = json!("Seconds from the start of the recording, the time base of get_danmu_record, analyze_danmu_highlights and search_danmu_keywords.");
    clip["ranges"]["items"]["properties"]["start"]["minimum"] = json!(0);
    clip["ranges"]["items"]["properties"]["end"]["exclusiveMinimum"] = json!(0);
    clip["danmu"]["description"] = json!("Burn the danmaku into the material. By default they are kept beside it, for projects and uploads to burn later.");
    clip["cover"]["description"] =
        json!("Cover as a base64 image data URL; empty to capture a frame. Default empty.");
    clip["fix_encoding"]["description"] =
        json!("Re-encode the material to repair broken timestamps; slower. Default false.");
    clip["transition"]["description"] = json!("Transition between joined ranges.");
    if let Some(required) = params["required"].as_array_mut() {
        required.retain(|name| !CLIP_RANGE_DEFAULTS.iter().any(|field| name == *field));
    }
}

/// The clip parameters in `args`, with defaults for the fields left out.
fn clip_range_params(args: &Value) -> Result<crate::recorder_manager::ClipRangeParams, String> {
    let mut params = args
        .get("clip_range_params")
        .cloned()
        .ok_or_else(|| "Missing argument: clip_range_params".to_string())?;
    if let Some(fields) = params.as_object_mut() {
        for field in CLIP_RANGE_DEFAULTS {
            fields
                .entry(field)
                .or_insert_with(|| clip_range_default(field));
        }
    }
    serde_json::from_value(params)
        .map_err(|error| format!("Invalid argument clip_range_params: {error}"))
}

pub(super) fn argument<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args
        .get(name)
        .ok_or_else(|| format!("Missing argument: {name}"))?;
    serde_json::from_value(value.clone())
        .map_err(|error| format!("Invalid argument {name}: {error}"))
}

/// The backend interpolates force_style inside a quoted FFmpeg filter. Accept
/// only the override fields produced by SubtitleStyleEditor, with value
/// grammars that cannot close the quote or introduce another filter/option.
fn validate_subtitle_style(style: &str) -> Result<(), String> {
    if style.len() > 2048 || style.chars().any(char::is_control) {
        return Err(
            "srt_style must be at most 2048 bytes and contain no control characters".into(),
        );
    }
    if style.trim().is_empty() {
        return Ok(());
    }

    let mut fields = HashSet::new();
    for override_value in style.split(',') {
        let (field, value) = override_value.split_once('=').ok_or_else(|| {
            "srt_style must contain comma-separated Key=Value overrides".to_string()
        })?;
        let field = field.trim();
        let value = value.trim();
        if !fields.insert(field) {
            return Err(format!("Duplicate subtitle style field: {field}"));
        }
        let valid = match field {
            "FontName" => {
                !value.is_empty()
                    && value.chars().all(|character| {
                        character.is_alphanumeric()
                            || matches!(character, ' ' | '-' | '_' | '.' | '(' | ')')
                    })
            }
            "PrimaryColour" | "OutlineColour" => {
                let color = value
                    .strip_prefix("&H")
                    .or_else(|| value.strip_prefix("&h"))
                    .unwrap_or_default();
                let color = color.strip_suffix('&').unwrap_or(color);
                matches!(color.len(), 6 | 8)
                    && color.bytes().all(|character| character.is_ascii_hexdigit())
            }
            "FontSize" | "Outline" => {
                value
                    .bytes()
                    .all(|character| character.is_ascii_digit() || character == b'.')
                    && value.parse::<f64>().is_ok_and(|number| {
                        number.is_finite()
                            && if field == "FontSize" {
                                number > 0.0
                            } else {
                                (0.0..=4.0).contains(&number)
                            }
                    })
            }
            "Alignment" => {
                value.bytes().all(|character| character.is_ascii_digit())
                    && value
                        .parse::<u8>()
                        .is_ok_and(|number| (1..=11).contains(&number))
            }
            "MarginV" | "MarginL" | "MarginR" => {
                value.bytes().all(|character| character.is_ascii_digit())
                    && value.parse::<i32>().is_ok_and(|number| number >= 0)
            }
            _ => return Err(format!("Unsupported subtitle style field: {field}")),
        };
        if !valid {
            return Err(format!("Invalid subtitle style value for {field}"));
        }
    }
    Ok(())
}

/// Validate semantic constraints at the execution boundary as well as in the
/// advertised schema, so direct calls cannot bypass read-only and range limits.
fn validate_arguments(name: &str, args: &Value) -> Result<(), String> {
    if !args.is_object() {
        return Err("Tool arguments must be an object".into());
    }
    match name {
        "get_archives" | "get_recent_record" | "get_recent_record_all" => {
            let offset: i64 = argument(args, "offset")?;
            let limit: i64 = argument(args, "limit")?;
            if offset < 0 || !(1..=1000).contains(&limit) {
                return Err(
                    "offset must be non-negative and limit must be between 1 and 1000".into(),
                );
            }
        }
        "analyze_danmu_highlights" => {
            let window: f64 = argument(args, "time_window")?;
            let density: i64 = argument(args, "min_density")?;
            if !window.is_finite() || window < 1.0 || density < 1 {
                return Err(
                    "time_window must be at least 1 second and min_density must be positive".into(),
                );
            }
        }
        "search_danmu_keywords" => {
            let context: f64 = argument(args, "context_seconds")?;
            let keywords: Vec<String> = argument(args, "keywords")?;
            if !context.is_finite() || context < 0.0 {
                return Err("context_seconds must be non-negative".into());
            }
            if keywords.is_empty() || keywords.len() > 100 || keywords.iter().any(String::is_empty)
            {
                return Err("keywords must contain between 1 and 100 non-empty strings".into());
            }
        }
        "delete_archives" => {
            let ids: Vec<String> = argument(args, "live_ids")?;
            if ids.is_empty() {
                return Err("live_ids must not be empty".into());
            }
        }
        "encode_video_subtitle" => {
            let style: String = argument(args, "srt_style")?;
            validate_subtitle_style(&style)?;
            if let Some(settings) = args.get("render_settings") {
                serde_json::from_value::<crate::project::RenderSettings>(settings.clone())
                    .map_err(|e| e.to_string())?
                    .validate()?;
            }
        }
        "get_danmu_record" | "get_archive_subtitle" => {
            let start: Option<f64> = args
                .get("start")
                .map(|_| argument(args, "start"))
                .transpose()?;
            let end: Option<f64> = args.get("end").map(|_| argument(args, "end")).transpose()?;
            if start.is_some_and(|start| !start.is_finite() || start < 0.0)
                || end.is_some_and(|end| !end.is_finite() || end <= start.unwrap_or(0.0))
            {
                return Err("start must be non-negative and end must be after start".into());
            }
        }
        "import_project_subtitles" => {
            // A misspelled clip selector must never broaden the write to every clip.
            super::protocol::validate_arguments(
                &workflow::import_project_subtitles_schema(),
                args,
                "arguments",
            )?;
        }
        "set_project_clips" => {
            let clips: Vec<crate::handlers::project::ClipRequest> = argument(args, "clips")?;
            if clips.is_empty()
                || clips.iter().any(|clip| {
                    !clip.start.is_finite()
                        || clip.start < 0.0
                        || clip
                            .end
                            .is_some_and(|end| !end.is_finite() || end <= clip.start)
                })
            {
                return Err(
                    "Each clip must have 0 <= start < end; provide at least one clip".into(),
                );
            }
        }
        "clip_range" | "generate_materials" => {
            let params = clip_range_params(args)?;
            if params.ranges.is_empty()
                || params.ranges.iter().any(|range| {
                    !range.start.is_finite()
                        || !range.end.is_finite()
                        || range.start < 0.0
                        || range.end <= range.start
                })
            {
                return Err(
                    "Each clip range must have 0 <= start < end; provide at least one range".into(),
                );
            }
        }
        "preview_project_frames" => {
            super::protocol::validate_arguments(
                &workflow::preview_project_frames_schema(true),
                args,
                "arguments",
            )?;
        }
        "extract_video_frames" => {
            let max_frames: usize = args
                .get("max_frames")
                .map(|_| argument(args, "max_frames"))
                .transpose()?
                .unwrap_or(5);
            let timestamps: Vec<f64> = args
                .get("timestamps")
                .map(|_| argument(args, "timestamps"))
                .transpose()?
                .unwrap_or_default();
            if !(1..=10).contains(&max_frames)
                || timestamps.len() > 10
                || timestamps
                    .iter()
                    .any(|time| !time.is_finite() || *time < 0.0)
            {
                return Err("max_frames must be between 1 and 10; timestamps must contain at most 10 non-negative values".into());
            }
        }
        "merge_videos" => {
            let ids: Vec<i64> = argument(args, "video_ids")?;
            if ids.is_empty() {
                return Err("video_ids must not be empty".into());
            }
        }
        _ => {}
    }
    Ok(())
}

/// `extra` may include a generated RTMP stream key. Only share the visible
/// recording preferences, never the raw database row, with either client.
fn recorder_result(recorder: &crate::database::recorder::RecorderRow) -> Value {
    json!({ "recorder": {
        "platform": recorder.platform,
        "room_id": recorder.room_id,
        "created_at": recorder.created_at,
        "auto_start": recorder.auto_start,
        "audio_only": recorder.audio_only,
        "storage_backend_id": recorder.storage_backend_id,
    } })
}

/// Read current file-backed covers and legacy inline covers without duplicating
/// the image bytes in the text/structured metadata.
async fn video_cover_result(output_dir: &Path, id: i64, cover: &str) -> Result<Value, String> {
    if cover.is_empty() {
        return Err(format!("Video {id} has no cover"));
    }
    let inline = cover.starts_with("data:");
    let bytes = if inline {
        let (_, data) = cover
            .split_once(',')
            .filter(|(header, _)| header.starts_with("data:image/") && header.ends_with(";base64"))
            .ok_or_else(|| format!("Video {id} cover must be a Base64 image data URL"))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| format!("Failed to decode video {id} cover: {error}"))?
    } else {
        if !Path::new(cover)
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        {
            return Err(format!(
                "Video {id} cover must be a relative path inside the output directory"
            ));
        }
        let cover_path = output_dir.join(cover);
        tokio::fs::read(&cover_path).await.map_err(|error| {
            format!(
                "Failed to read video cover {}: {error}",
                cover_path.display()
            )
        })?
    };
    if bytes.is_empty() {
        return Err(format!("Video cover is empty for video {id}"));
    }
    // Cover updates write to a .jpg filename even when the supplied data URL
    // contains another image format. Determine the MIME type from the bytes.
    let mime_type = match ImageFormat::detect(&bytes) {
        Some(ImageFormat::Jpeg) => "image/jpeg",
        Some(ImageFormat::Png) => "image/png",
        Some(ImageFormat::Gif) => "image/gif",
        Some(ImageFormat::WebP) => "image/webp",
        None => {
            return Err(format!(
                "Unsupported video cover image format for video {id}"
            ))
        }
    };
    Ok(json!({
        "response": { "id": id, "cover": if inline { None } else { Some(cover) } },
        "parts": [{
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            "mimeType": mime_type
        }]
    }))
}

pub(crate) async fn call(state: &State, name: &str, args: Value) -> Result<Value, String> {
    call_with_preview(state, name, args, Caller::External)
        .await
        .map(|(output, _)| output)
}

/// A dry run has no saved revision the editor could fetch. Keep its timeline
/// separate from the tool output sent to the model and to MCP clients.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPreview {
    pub timeline: String,
    pub edited_ids: Vec<String>,
}

/// Only the in-process assistant has request-local caches and defers automatic
/// material transcription when creating a project. Not selectable in tool JSON.
pub(crate) enum Caller<'a> {
    External,
    Assistant(&'a agent::DanmuCache, &'a PreviewSlot),
}

impl Caller<'_> {
    fn danmu_cache(&self) -> Option<agent::DanmuCache> {
        match self {
            Self::Assistant(cache, _) => Some((*cache).clone()),
            Self::External => None,
        }
    }
}

pub(crate) fn creates_rough_cut(name: &str, args: &Value) -> bool {
    name == "generate_materials" && args["create_project"] == true
}

pub(crate) async fn call_with_preview(
    state: &State,
    name: &str,
    args: Value,
    caller: Caller<'_>,
) -> Result<(Value, Option<ProjectPreview>), String> {
    let action = resolve_action(name, readonly(state))?;
    validate_arguments(name, &args)?;
    if action == Action::Read {
        let output = match caller {
            Caller::Assistant(cache, _) => {
                agent::execute_cached_read(state, name, args, cache).await?
            }
            Caller::External => agent::execute_bsr_read_tool(state, name, args).await?,
        };
        return Ok((output, None));
    }

    #[cfg(feature = "gui")]
    let command_state = state.app_handle.state::<State>();
    #[cfg(feature = "headless")]
    let command_state = state.clone();

    let guard_dialogue = matches!(caller, Caller::Assistant(..));
    let output = match action {
        Action::Read => unreachable!("read operations return before handler dispatch"),
        Action::RemoveAccount => {
            handlers::account::remove_account(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "uid")?,
            )
            .await?;
            Ok(json!({ "success": true }))
        }
        Action::AddRecorder => {
            let recorder = handlers::recorder::add_recorder(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "room_id")?,
                argument(&args, "extra")?,
                None,
            )
            .await?;
            Ok(recorder_result(&recorder))
        }
        Action::RemoveRecorder => {
            handlers::recorder::remove_recorder(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "room_id")?,
            )
            .await?;
            Ok(json!({ "success": true }))
        }
        Action::GetRecorderStatus => workflow::library::get_recorder_status(state, &args).await,
        Action::SetRecorderEnabled => workflow::library::set_recorder_enabled(state, &args).await,
        Action::SetRecorderAudioOnly => {
            workflow::library::set_recorder_audio_only(state, &args).await
        }
        Action::GetRecordingStorageBackends => {
            workflow::library::get_recording_storage_backends(state).await
        }
        Action::SetRecorderStorage => workflow::library::set_recorder_storage(state, &args).await,
        Action::GetLibraryStats => workflow::library::get_library_stats(state).await,
        Action::GetArchivesByParentId => {
            workflow::library::get_archives_by_parent_id(state, &args).await
        }
        Action::GenerateWholeClip => workflow::library::generate_whole_clip(state, &args).await,
        Action::GetArchiveSummaryStatuses => {
            workflow::library::get_archive_summary_statuses(state, &args).await
        }
        Action::GetArchiveSummary => workflow::library::get_archive_summary(state, &args).await,
        Action::GenerateArchiveSummary => {
            workflow::library::generate_archive_summary(state, &args).await
        }
        Action::DeleteArchiveSummary => {
            workflow::library::delete_archive_summary(state, &args).await
        }
        Action::UpdateVideoNote => workflow::library::update_video_note(state, &args).await,
        Action::GetMaterialUsage => workflow::library::get_material_usage(state, &args).await,
        Action::GetMaterialDanmu => workflow::library::get_material_danmu(state, &args).await,
        Action::GetAudioFiles => workflow::library::get_audio_files(state, &args).await,
        Action::PrepareSoundEffect => {
            let effect =
                handlers::audio::accent::prepare(state, argument(&args, "preset")?).await?;
            Ok(json!({"audio_id":effect.id,"duration":effect.duration,"preset":args["preset"]}))
        }
        Action::RenameAudioFile => workflow::library::rename_audio_file(state, &args).await,
        Action::GetAudioUsage => workflow::library::get_audio_usage(state, &args).await,
        Action::DeleteAudioFile => workflow::library::delete_audio_file(state, &args).await,
        Action::GetCoverStickers => workflow::library::get_cover_stickers(state, &args).await,
        Action::ListRecordingScreenshots => {
            workflow::library::list_recording_screenshots(state, &args).await
        }
        Action::GetRecordingScreenshot => {
            workflow::library::get_recording_screenshot(state, &args).await
        }
        Action::SaveRecordingScreenshot => {
            workflow::library::save_recording_screenshot(state, &args).await
        }
        Action::DeleteRecordingScreenshot => {
            workflow::library::delete_recording_screenshot(state, &args).await
        }
        Action::UpdateUploadRenderSettings => {
            workflow::library::update_upload_render_settings(state, &args).await
        }
        Action::GetWorkflowSettings => workflow::library::get_workflow_settings(state).await,
        Action::UpdateAutoGenerate => workflow::library::update_auto_generate(state, &args).await,
        Action::UpdateStreamIpv4Only => {
            workflow::library::update_stream_ipv4_only(state, &args).await
        }
        Action::UpdateStatusCheckInterval => {
            workflow::library::update_status_check_interval(state, &args).await
        }
        Action::UpdateDanmuAssOptions => {
            workflow::library::update_danmu_ass_options(state, &args).await
        }
        Action::UpdateSubtitleSetting => {
            workflow::library::update_subtitle_setting(state, &args).await
        }
        Action::GetPowerliveHotwords => {
            workflow::library::get_powerlive_hotwords(state, &args).await
        }
        Action::UpdatePowerliveHotwords => {
            workflow::library::update_powerlive_hotwords(state, &args).await
        }
        Action::UpdatePowerliveSentenceMaxLength => {
            workflow::library::update_powerlive_sentence_max_length(state, &args).await
        }
        Action::UpdateNotify => workflow::library::update_notify(state, &args).await,
        Action::DeleteArchive => {
            handlers::recorder::delete_archive(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "room_id")?,
                argument(&args, "live_id")?,
            )
            .await?;
            Ok(json!({ "success": true }))
        }
        Action::DeleteArchives => {
            handlers::recorder::delete_archives(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "room_id")?,
                argument(&args, "live_ids")?,
            )
            .await?;
            Ok(json!({ "success": true }))
        }
        Action::DeleteBackgroundTask => {
            let id: String = argument(&args, "id")?;
            handlers::task::delete_task(command_state, &id).await?;
            Ok(json!({ "success": true }))
        }
        Action::GetVideoCover => {
            let id = argument(&args, "id")?;
            let cover = state
                .db
                .get_video_cover(id)
                .await
                .map_err(|error| error.to_string())?;
            let output_dir = state.config.read().await.output.clone();
            video_cover_result(Path::new(&output_dir), id, &cover).await
        }
        Action::GetVideoSubtitle => {
            let id = argument(&args, "id")?;
            if args.get("ranges").is_some() {
                handlers::project::material_dialogue(state, id, argument(&args, "ranges")?).await
            } else {
                let subtitle = handlers::video::get_video_subtitle(command_state, id).await?;
                Ok(json!({ "subtitle": subtitle }))
            }
        }
        Action::DeleteVideo => {
            handlers::video::delete_video(command_state, argument(&args, "id")?).await?;
            Ok(json!({ "success": true }))
        }
        Action::GenerateVideoSubtitle => {
            let id: i64 = argument(&args, "id")?;
            let task_id = jobs::new_task_id();
            let background = state.clone();
            let event_id = task_id.clone();
            jobs::start(
                state,
                task_id,
                "generate_video_subtitle",
                None,
                async move {
                    handlers::video::generate_video_subtitle(
                        command_state!(background),
                        event_id,
                        id,
                        None,
                    )
                    .await?;
                    Ok(json!({ "video_id": id }))
                },
            )
            .await
        }
        Action::EncodeVideoSubtitle => {
            let event_id = jobs::new_task_id();
            let task = handlers::video::encode_video_subtitle(
                command_state,
                event_id.clone(),
                argument(&args, "id")?,
                argument(&args, "srt_style")?,
                args.get("render_settings")
                    .map(|_| argument(&args, "render_settings"))
                    .transpose()?,
            )
            .await?;
            Ok(json!({ "task": task, "task_id": event_id, "event_id": event_id }))
        }
        Action::ClipRange => {
            let params = clip_range_params(&args)?;
            let danmu_cache = caller.danmu_cache();
            let task_id = jobs::new_task_id();
            let background = state.clone();
            let event_id = task_id.clone();
            jobs::start(state, task_id, "clip_range", None, async move {
                let video = handlers::video::clip_range_with_cache(
                    &background,
                    event_id,
                    params,
                    danmu_cache,
                )
                .await?;
                Ok(json!({ "video_id": video.id }))
            })
            .await
        }
        Action::GenerateMaterials => {
            let params = clip_range_params(&args)?;
            let options = handlers::project::MaterialOptions {
                merge: args["merge"].as_bool().unwrap_or(false),
                create_project: args["create_project"].as_bool().unwrap_or(false),
                align_project: args["align_project"].as_bool().unwrap_or(false),
                defer_subtitles: matches!(caller, Caller::Assistant(..))
                    && creates_rough_cut(name, &args),
                danmu_cache: caller.danmu_cache(),
            };
            let task_id = jobs::new_task_id();
            let background = state.clone();
            let event_id = task_id.clone();
            jobs::start(state, task_id, "generate_materials", None, async move {
                let generated = handlers::project::generate_materials_with_options(
                    &background,
                    event_id,
                    params,
                    options,
                )
                .await?;
                Ok(json!({
                    "material_ids": generated.materials.iter().map(|material| material.id).collect::<Vec<_>>(),
                    "project_id": generated.project.map(|project| project.project.id),
                }))
            })
            .await
        }
        Action::GenerateArchiveSubtitle => {
            let platform: String = argument(&args, "platform")?;
            let room_id: String = argument(&args, "room_id")?;
            let live_id: String = argument(&args, "live_id")?;
            let record = jobs::TaskRecord {
                task_type: "generate_archive_subtitle",
                metadata: json!({ "platform": platform, "room_id": room_id, "live_id": live_id }),
            };
            let background = state.clone();
            let id = jobs::new_task_id();
            let reporter = crate::progress::progress_reporter::ProgressReporter::new(
                state.db.clone(),
                &state.events,
                &id,
            )
            .await?;
            jobs::start(
                state,
                id,
                "generate_archive_subtitle",
                Some(record),
                async move {
                    background
                        .recorder_manager
                        .generate_archive_subtitle_with_progress(
                            platform.parse()?,
                            &room_id,
                            &live_id,
                            Some(reporter),
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok(json!({ "platform": platform, "room_id": room_id, "live_id": live_id }))
                },
            )
            .await
        }
        Action::GetTask => {
            let wait = args["wait_seconds"].as_u64().unwrap_or(0);
            jobs::wait_for_task(state, &argument::<String>(&args, "id")?, wait).await
        }
        Action::CancelTask => {
            let id: String = argument(&args, "id")?;
            jobs::task(state, &id).await?;
            handlers::video::cancel(command_state, id.clone()).await?;
            jobs::task(state, &id).await
        }
        Action::GetProject => workflow::get_project(state, &args).await,
        Action::PlanGraphicStory => {
            handlers::project::graphic_story::plan(
                argument(&args, "story")?,
                args.get("target_seconds")
                    .map(|_| argument(&args, "target_seconds"))
                    .transpose()?,
            )
            .await
        }
        Action::CreateProject => workflow::create_project(state, &args).await,
        Action::SetProjectClips => workflow::set_project_clips(state, &args, guard_dialogue).await,
        Action::ImportProjectSubtitles => workflow::import_project_subtitles(state, &args).await,
        Action::PrepareRoughSubtitles => {
            let id = argument(&args, "id")?;
            if matches!(caller, Caller::Assistant(..)) && args["offline_only"] != true {
                handlers::project::prepare_agent_subtitles(state, id).await
            } else {
                handlers::project::prepare_rough_subtitles(state, id).await
            }
        }
        Action::GetProjectComposition => workflow::composition::get(state, &args).await,
        Action::EditProjectComposition => {
            return workflow::composition::edit(state, &args, guard_dialogue).await
        }
        Action::CutProjectRanges => {
            return workflow::composition::cut(state, &args, guard_dialogue).await
        }
        Action::AnalyzeMaterialRhythm => workflow::composition::rhythm::analyze(state, &args).await,
        Action::HighlightDanmu => {
            return workflow::composition::rhythm::highlight(state, &args).await
        }
        Action::PreviewProjectFrames => preview::review(state, &args, caller).await,
        Action::UpdateProjectInfo => workflow::update_project_info(state, &args).await,
        Action::UpdateProjectOutputSettings => {
            workflow::update_project_output_settings(state, &args).await
        }
        Action::DeleteProject => {
            let id = argument(&args, "id")?;
            state
                .db
                .get_project(id)
                .await
                .map_err(|_| format!("Project {id} not found"))?;
            handlers::project::delete_project(command_state, id).await?;
            Ok(json!({ "success": true }))
        }
        Action::ExportProject => {
            let id: i64 = argument(&args, "id")?;
            if args.as_object().is_none_or(|fields| fields.len() != 1) {
                return Err("export_project accepts only the saved project id".into());
            }
            let started = handlers::project::export_saved_project(state, id).await?;
            Ok(json!({
                "task_id": started.task.id,
                "status": started.task.status,
                "path": started.path,
                "download": started.download
            }))
        }
        Action::GetVideoTypelist => {
            let typelist = handlers::video::get_video_typelist(command_state).await?;
            Ok(json!({ "typelist": typelist }))
        }
        Action::GetUploads => workflow::get_uploads(state).await,
        Action::GetUpload => workflow::get_upload(state, &args).await,
        Action::CreateUploadDraft => workflow::create_upload_draft(state, &args).await,
        Action::UpdateUploadDraft => workflow::update_upload_draft(state, &args).await,
        Action::DesignUploadCover => workflow::covers::design(state, &args).await,
        Action::DesignUploadCoverAi => workflow::covers::design_ai(state, &args).await,
        Action::ApplyUploadCover => workflow::covers::apply(state, &args).await,
        Action::UpdateUploadDanmu => workflow::update_upload_danmu(state, &args).await,
        Action::DeleteUpload => {
            let id = argument(&args, "id")?;
            state
                .db
                .get_upload(id)
                .await
                .map_err(|_| format!("Upload {id} not found"))?;
            handlers::upload::delete_upload(command_state, id).await?;
            Ok(json!({ "success": true }))
        }
        Action::InspectMaterialStory => {
            handlers::project::inspect_material_story(state, argument(&args, "video_id")?).await
        }
        Action::ReviewExportAudio => {
            handlers::project::review_export_audio(state, &argument::<String>(&args, "task_id")?)
                .await
        }
        Action::ExtractVideoFrames => {
            let timestamps = args
                .get("timestamps")
                .map(|_| argument(&args, "timestamps"))
                .transpose()?
                .unwrap_or_default();
            let max_frames = args
                .get("max_frames")
                .map(|_| argument(&args, "max_frames"))
                .transpose()?
                .unwrap_or(5);
            let frames = handlers::video_editing::extract_inspection_frames(
                command_state,
                argument(&args, "video_id")?,
                timestamps,
                max_frames,
            )
            .await?;
            let timestamps = frames
                .iter()
                .map(|frame| frame.timestamp)
                .collect::<Vec<_>>();
            let parts = frames.into_iter().map(|frame| json!({ "type": "image", "data": frame.image_base64, "mimeType": "image/jpeg" })).collect::<Vec<_>>();
            Ok(
                json!({ "response": { "video_id": args["video_id"], "timestamps": timestamps, "frame_count": parts.len() }, "parts": parts }),
            )
        }
        #[cfg(feature = "gui")]
        Action::GetVideoMetadata => {
            let metadata = handlers::video_editing::get_video_metadata(
                command_state,
                argument(&args, "video_id")?,
            )
            .await?;
            serde_json::to_value(metadata).map_err(|error| error.to_string())
        }
        #[cfg(feature = "gui")]
        Action::GetArchiveMetadata => {
            handlers::video_editing::get_archive_metadata(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "room_id")?,
                argument(&args, "live_id")?,
            )
            .await
        }
        #[cfg(feature = "gui")]
        Action::MergeVideos => {
            let transition = args
                .get("transition")
                .map(|_| argument(&args, "transition"))
                .transpose()?;
            let video_id = handlers::video_editing::merge_videos(
                command_state,
                argument(&args, "video_ids")?,
                argument(&args, "output_title")?,
                argument(&args, "output_note")?,
                transition,
                args.get("render_settings")
                    .map(|_| argument(&args, "render_settings"))
                    .transpose()?,
            )
            .await?;
            Ok(json!({ "video_id": video_id }))
        }
        #[cfg(feature = "gui")]
        Action::ExtractVideoAudio => {
            let path = handlers::video_editing::extract_video_audio(
                command_state,
                argument(&args, "video_id")?,
            )
            .await?;
            Ok(json!({ "path": path }))
        }
    }?;
    Ok((output, None))
}

#[cfg(all(test, feature = "headless"))]
mod export_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn write_receipts_keep_job_and_product_ids_without_replaying_payloads() {
        let args = json!({"clip_range_params":{"live_id":"live","cover":"image bytes"}});
        for result in [
            json!({"task_id":"cut","status":"processing"}),
            json!({"task_id":"cut","status":"success","result":{"material_ids":[4,5],"project_id":6}}),
        ] {
            let receipt = write_receipt("generate_materials", &args, &result).unwrap();
            assert_eq!(receipt["live_id"], "live");
            assert_eq!(receipt["task_id"], "cut");
            assert_eq!(receipt["status"], result["status"]);
            assert_eq!(receipt["material_ids"], result["result"]["material_ids"]);
            assert_eq!(receipt["project_id"], result["result"]["project_id"]);
            assert!(receipt.get("cover").is_none());
        }
        let draft = json!({"upload":{"id":7,"profile":{"desc":"private"}}});
        assert_eq!(
            write_receipt("create_upload_draft", &json!({}), &draft),
            Some(json!({"upload_id":7}))
        );
        assert_eq!(write_receipt("get_upload", &json!({"id":7}), &draft), None);
        let dry_run = json!({"dry_run":true});
        assert_eq!(
            write_receipt("edit_project_composition", &json!({}), &dry_run),
            None
        );
    }

    #[tokio::test]
    async fn video_cover_reads_output_file_and_returns_image_bytes_with_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = [0xff, 0xd8, 0xff, 0xd9];
        tokio::fs::write(directory.path().join("cover.jpg"), bytes)
            .await
            .unwrap();
        let result = video_cover_result(directory.path(), 42, "cover.jpg")
            .await
            .unwrap();
        assert_eq!(result["response"], json!({"id": 42, "cover": "cover.jpg"}));
        let image = &result["parts"][0];
        assert_eq!(image["type"], "image");
        assert_eq!(image["mimeType"], "image/jpeg");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(image["data"].as_str().unwrap())
                .unwrap(),
            bytes
        );
    }

    #[tokio::test]
    async fn video_cover_reports_absent_missing_and_empty_files() {
        let directory = tempfile::tempdir().unwrap();
        assert!(video_cover_result(directory.path(), 42, "")
            .await
            .unwrap_err()
            .contains("has no cover"));
        assert!(video_cover_result(directory.path(), 42, "missing.jpg")
            .await
            .unwrap_err()
            .contains("Failed to read video cover"));
        tokio::fs::write(directory.path().join("empty.jpg"), [])
            .await
            .unwrap();
        assert!(video_cover_result(directory.path(), 42, "empty.jpg")
            .await
            .unwrap_err()
            .contains("Video cover is empty"));
    }

    #[tokio::test]
    async fn video_cover_uses_image_bytes_instead_of_filename_for_mime_type() {
        let directory = tempfile::tempdir().unwrap();
        for (bytes, mime) in [
            (b"\x89PNG\r\n\x1a\n".as_slice(), "image/png"),
            (b"GIF89a".as_slice(), "image/gif"),
            (b"RIFF\x00\x00\x00\x00WEBP".as_slice(), "image/webp"),
        ] {
            tokio::fs::write(directory.path().join("cover.jpg"), bytes)
                .await
                .unwrap();
            let result = video_cover_result(directory.path(), 42, "cover.jpg")
                .await
                .unwrap();
            assert_eq!(result["parts"][0]["mimeType"], mime);
        }
        tokio::fs::write(directory.path().join("cover.jpg"), b"not an image")
            .await
            .unwrap();
        assert!(video_cover_result(directory.path(), 42, "cover.jpg")
            .await
            .unwrap_err()
            .contains("Unsupported video cover image format"));
    }

    #[tokio::test]
    async fn legacy_inline_video_covers_return_images_without_duplicate_base64_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = b"\x89PNG\r\n\x1a\n";
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        // The byte signature, rather than the legacy header, is authoritative.
        let cover = format!("data:image/jpeg;base64,{data}");
        let result = video_cover_result(directory.path(), 42, &cover)
            .await
            .unwrap();
        assert_eq!(result["parts"][0]["data"], data);
        assert_eq!(result["parts"][0]["mimeType"], "image/png");
        assert_eq!(result["response"], json!({"id": 42, "cover": null}));
        assert!(!result["response"].to_string().contains(&data));
        for invalid in [
            "data:image/png,unencoded",
            "data:image/png;base64,invalid!",
            "data:text/plain;base64,aGVsbG8=",
        ] {
            assert!(video_cover_result(directory.path(), 42, invalid)
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn video_cover_rejects_absolute_paths_and_parent_traversal() {
        let directory = tempfile::tempdir().unwrap();
        for cover in [
            directory.path().join("cover.jpg").to_str().unwrap(),
            "../cover.jpg",
            "nested/../../cover.jpg",
        ] {
            assert!(video_cover_result(directory.path(), 42, cover)
                .await
                .unwrap_err()
                .contains("must be a relative path"));
        }
    }

    #[test]
    fn adding_a_recorder_does_not_return_its_private_configuration() {
        let row = crate::database::recorder::RecorderRow {
            platform: "rtmp".into(),
            room_id: "studio".into(),
            created_at: String::new(),
            auto_start: true,
            audio_only: false,
            extra: "private ingest configuration".into(),
            storage_backend_id: None,
        };
        let result = recorder_result(&row);
        assert_eq!(result["recorder"]["room_id"], "studio");
        assert!(result["recorder"].get("extra").is_none());
        assert!(!result.to_string().contains(&row.extra));
    }

    #[test]
    fn catalog_contains_only_unique_executable_tools() {
        let tools = definitions(false);
        let mut names = HashSet::new();
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            assert!(names.insert(name));
            assert!(resolve_action(name, false).is_ok());
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        }
        for name in [
            "get_accounts",
            "extract_video_frames",
            "get_video_cover",
            "get_danmu_record",
            "clip_range",
            "add_recorder",
            "delete_video",
        ] {
            assert!(names.contains(name));
        }
        for name in [
            "open_clip",
            "list_folder",
            "generic_ffmpeg_command",
            "post_video_to_bilibili",
        ] {
            assert!(!names.contains(name));
            assert!(resolve_action(name, false).is_err());
            assert!(!mutates(name));
            assert_eq!(write_receipt(name, &json!({}), &json!({})), None);
        }
    }

    #[test]
    fn idempotent_tools_can_be_open_world_reads_or_local_writes() {
        let tools = definitions(false);
        for (name, readonly, open_world) in [
            ("get_video_typelist", true, true),
            ("prepare_sound_effect", false, false),
            ("import_project_subtitles", false, false),
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            let hints = &tool["annotations"];
            assert_eq!(hints["readOnlyHint"], readonly, "{name}");
            assert_eq!(hints["destructiveHint"], false, "{name}");
            assert_eq!(hints["idempotentHint"], true, "{name}");
            assert_eq!(hints["openWorldHint"], open_world, "{name}");
            assert_eq!(resolve_action(name, true).is_ok(), readonly, "{name}");
            assert_eq!(mutates(name), !readonly, "{name}");
            let receipt = write_receipt(name, &json!({}), &json!({}));
            assert_eq!(receipt.is_some(), !readonly, "{name}");
        }
    }

    #[test]
    fn readonly_catalog_and_execution_boundary_reject_mutations() {
        let tools = definitions(true);
        assert!(!tools.is_empty());
        assert!(tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true));
        assert!(resolve_action("get_recorder_list", true).is_ok());
        assert!(resolve_action("get_video_subtitle", true).is_ok());
        assert!(resolve_action("extract_video_frames", true).is_ok());
        assert!(resolve_action("get_video_cover", true).is_ok());
        for name in [
            "add_recorder",
            "delete_archive",
            "clip_range",
            "generate_archive_subtitle",
        ] {
            assert!(resolve_action(name, true).is_err());
            assert!(!tools.iter().any(|tool| tool["name"] == name));
        }
    }

    #[test]
    fn deletion_and_overwrite_annotations_warn_external_clients() {
        let tools = definitions(false);
        for name in [
            "delete_video",
            "delete_archive",
            "generate_archive_subtitle",
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["annotations"]["readOnlyHint"], false);
            assert_eq!(tool["annotations"]["destructiveHint"], true);
            assert!(!tool["description"]
                .as_str()
                .unwrap()
                .contains("after user confirmation"));
        }
    }

    #[test]
    fn mcp_platform_schemas_cover_supported_platforms_including_nested_clips() {
        let tools = definitions(false);
        let expected = json!(PlatformType::ALL.map(|platform| platform.as_str()));
        let recorder = tools
            .iter()
            .find(|tool| tool["name"] == "add_recorder")
            .unwrap();
        let clip = tools
            .iter()
            .find(|tool| tool["name"] == "clip_range")
            .unwrap();
        assert_eq!(
            recorder["inputSchema"]["properties"]["platform"]["enum"],
            expected
        );
        let removal = tools
            .iter()
            .find(|tool| tool["name"] == "remove_account")
            .unwrap();
        assert_eq!(
            removal["inputSchema"]["properties"]["uid"]["type"],
            "string"
        );
        assert_eq!(
            clip["inputSchema"]["properties"]["clip_range_params"]["properties"]["platform"]
                ["enum"],
            expected
        );
    }

    #[test]
    fn material_and_project_tools_share_the_output_canvas_choices() {
        let tools: Vec<_> = agent_definitions(false).collect();
        for name in [
            "clip_range",
            "generate_materials",
            "generate_whole_clip",
            "encode_video_subtitle",
            "update_project_output_settings",
            "update_upload_render_settings",
            "update_auto_generate",
        ] {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            let mut fields = &tool.parameters["properties"];
            if matches!(name, "clip_range" | "generate_materials") {
                fields = &fields["clip_range_params"]["properties"];
            }
            assert_eq!(
                fields["render_settings"]["properties"]["resolution"],
                render_resolution_schema(),
                "{name}"
            );
        }
    }

    #[test]
    fn both_clients_share_the_catalog_and_readonly_filter() {
        for readonly in [false, true] {
            let mcp = definitions(readonly);
            let assistant: Vec<_> = agent_definitions(readonly).collect();
            assert_eq!(mcp.len(), assistant.len());
            for (external, mut tool) in mcp.iter().zip(assistant) {
                assert_eq!(external["name"], tool.name);
                assert_eq!(external["description"], tool.description);
                if !readonly && tool.name == "preview_project_frames" {
                    let args = json!({"id":1, "preview_id":"trial", "frames":[0]});
                    validate_agent_args(&tool, &args).unwrap();
                    assert!(super::super::protocol::validate_arguments(
                        &external["inputSchema"],
                        &args,
                        "arguments"
                    )
                    .is_err());
                    tool.parameters["properties"]
                        .as_object_mut()
                        .unwrap()
                        .remove("preview_id");
                }
                assert_eq!(external["inputSchema"], tool.parameters);
                assert_eq!(
                    external["annotations"]["readOnlyHint"],
                    resolve_action(&tool.name, true).is_ok(),
                    "{}",
                    tool.name
                );
                assert!(!readonly || external["annotations"]["readOnlyHint"] == true);
            }
        }
    }

    #[test]
    fn clip_schema_omits_unused_reason() {
        let tools = definitions(false);
        let clip = tools
            .iter()
            .find(|tool| tool["name"] == "clip_range")
            .unwrap();
        assert!(clip["inputSchema"]["properties"].get("reason").is_none());
        assert_eq!(
            clip["inputSchema"]["required"],
            json!(["clip_range_params"])
        );
    }

    #[test]
    fn subtitle_styles_accept_editor_defaults_and_normal_ass_values() {
        for style in [
            "",
            "FontName=Arial,FontSize=18,PrimaryColour=&HFFFFFF,OutlineColour=&H000000,Outline=2,Alignment=2,MarginV=20,MarginL=20,MarginR=20",
            "FontName=Noto Sans CJK SC,FontSize=24.5,Outline=0.5,Alignment=9",
            "FontName=思源黑体 (Regular),PrimaryColour=&H00ffffff&,OutlineColour=&h80000000,Alignment=10,MarginL=0",
            "FontName=Source-Han_Sans.2,Outline=4,Alignment=11",
        ] {
            assert!(validate_subtitle_style(style).is_ok(), "Rejected valid style: {style}");
            assert!(validate_arguments("encode_video_subtitle", &json!({ "id": 1, "srt_style": style })).is_ok());
        }
    }

    #[test]
    fn subtitle_styles_reject_filter_injection_paths_and_unknown_overrides() {
        for style in [
            "FontName=Arial',movie=/etc/passwd[out];[in]overlay[out]",
            "FontName=Arial\\',movie=http://127.0.0.1/private",
            "FontName=Arial\"",
            "FontName=Arial;movie=secret",
            "FontName=Arial[other]",
            "FontName=http://127.0.0.1/private",
            "FontName=file:/etc/passwd",
            "FontName=../secret/font.ttf",
            "FontName=C:\\Windows\\secret.ttf",
            "FontName=Arial\nFontSize=18",
            "FontName=Arial\0",
            "FontName=Arial,filename=/etc/passwd",
            "FontName=Arial,fontsdir=/private/fonts",
            "Bold=1",
            "FontName=Arial,FontName=Other",
            "FontName=Arial,",
            "PrimaryColour=&HFFFFFF:filename=secret",
            "OutlineColour=&HFFFFFF'",
            "FontSize=18:enable=1",
            "MarginV=20,drawtext=text=secret",
        ] {
            assert!(
                validate_subtitle_style(style).is_err(),
                "Accepted unsafe style: {style}"
            );
            assert!(validate_arguments(
                "encode_video_subtitle",
                &json!({ "id": 1, "srt_style": style })
            )
            .is_err());
        }
    }

    #[test]
    fn subtitle_style_values_must_follow_supported_ass_field_grammars() {
        for style in [
            "FontName=",
            "FontSize=0",
            "FontSize=NaN",
            "FontSize=1e6",
            "Outline=-1",
            "Outline=5",
            "Alignment=0",
            "Alignment=12",
            "Alignment=2.5",
            "MarginV=-10",
            "MarginL=20.5",
            "MarginR=2147483648",
            "PrimaryColour=#FFFFFF",
            "PrimaryColour=&H123",
            "PrimaryColour=&HGGGGGG",
            "OutlineColour=&HFFFFFFFFFF",
        ] {
            assert!(
                validate_subtitle_style(style).is_err(),
                "Accepted invalid ASS value: {style}"
            );
        }
        assert!(validate_subtitle_style(&format!("FontName={}", "A".repeat(2048))).is_err());
    }

    #[test]
    fn validates_pagination_and_highlight_inputs_before_loading_data() {
        assert!(validate_arguments("get_archives", &json!({ "offset": 0, "limit": 20 })).is_ok());
        for args in [
            json!({ "offset": -1, "limit": 20 }),
            json!({ "offset": 0, "limit": 0 }),
            json!({ "offset": 0, "limit": 1001 }),
        ] {
            assert!(validate_arguments("get_archives", &args).is_err());
        }
        assert!(validate_arguments(
            "analyze_danmu_highlights",
            &json!({ "time_window": 30, "min_density": 5 })
        )
        .is_ok());
        assert!(validate_arguments(
            "analyze_danmu_highlights",
            &json!({ "time_window": 0.0001, "min_density": 5 })
        )
        .is_err());
        assert!(validate_arguments(
            "search_danmu_keywords",
            &json!({ "keywords": [""], "context_seconds": 0 })
        )
        .is_err());
        assert!(validate_arguments(
            "search_danmu_keywords",
            &json!({ "keywords": ["高光"], "context_seconds": -1 })
        )
        .is_err());
    }

    #[test]
    fn validates_frames_with_defaults_and_limits() {
        for invalid in [
            json!({"id":1,"preview_id":null}),
            json!({"id":1,"preview_id":""}),
            json!({"id":1,"preview_id":"x".repeat(129)}),
            json!({"id":1,"preview_id":"x","timeline":"{}"}),
            json!({"id":1,"preview_id":"x","page":0,"frames":[2]}),
        ] {
            assert!(validate_arguments("preview_project_frames", &invalid).is_err());
        }
        assert!(validate_arguments("preview_project_frames", &json!({"id":1})).is_ok());
        assert!(validate_arguments("preview_project_frames", &json!({"id":1, "page":0})).is_ok());
        assert!(validate_arguments(
            "preview_project_frames",
            &json!({"id":1,"page":0,"frames":[5]})
        )
        .is_err());
        assert!(
            validate_arguments("preview_project_frames", &json!({"id":1, "frames":[0,5]})).is_ok()
        );
        for frames in [
            json!([]),
            json!([-1]),
            json!([0, 1, 2, 3, 4, 5]),
            json!([0.1]),
        ] {
            assert!(validate_arguments(
                "preview_project_frames",
                &json!({"id":1, "frames":frames})
            )
            .is_err());
        }
        assert!(validate_arguments("extract_video_frames", &json!({ "video_id": 1 })).is_ok());
        assert!(validate_arguments("extract_video_frames", &json!({ "max_frames": 0 })).is_err());
        assert!(validate_arguments("extract_video_frames", &json!({ "max_frames": 11 })).is_err());
        assert!(
            validate_arguments("extract_video_frames", &json!({ "timestamps": [-1] })).is_err()
        );
        assert!(validate_arguments(
            "extract_video_frames",
            &json!({ "timestamps": [0, 2.5], "max_frames": 2 })
        )
        .is_ok());
    }

    #[test]
    fn window_arguments_are_strict_for_mcp_assistant_and_direct_calls() {
        let name = "preview_project_frames";
        let schema = workflow::preview_project_frames_schema(false);
        let mcp =
            |args: &Value| super::super::protocol::validate_arguments(&schema, args, "arguments");
        let tool = agent_definitions(false).find(|t| t.name == name).unwrap();
        let window = json!({"from_frame":0,"duration_frames":240});
        for args in [
            json!({"id":1,"window":window}),
            json!({"id":1,"window":{"from_frame":8,"duration_frames":2,"max_frames":2}}),
        ] {
            mcp(&args).unwrap();
            validate_agent_args(&tool, &args).unwrap();
            validate_arguments(name, &args).unwrap();
        }
        let draft = json!({"id":1,"window":window,"preview_id":"trial"});
        assert!(mcp(&draft).is_err());
        validate_agent_args(&tool, &draft).unwrap();
        validate_arguments(name, &draft).unwrap();

        let reject = |args: Value| {
            assert!(mcp(&args).is_err(), "{args}");
            assert!(validate_agent_args(&tool, &args).is_err(), "{args}");
            assert!(validate_arguments(name, &args).is_err(), "{args}");
        };
        reject(json!({"id":1,"window":window,"page":0}));
        reject(json!({"id":1,"window":window,"frames":[0]}));
        reject(json!({"id":1,"frames":[0],"page":0}));
        reject(json!({"id":1,"window":window,"max_frames":2}));
        for invalid in [
            Value::Null,
            json!([]),
            json!({}),
            json!({"from_frame":0}),
            json!({"duration_frames":3}),
            json!({"from_frame":-1,"duration_frames":3}),
            json!({"from_frame":0.5,"duration_frames":3}),
            json!({"from_frame":0,"duration_frames":"3"}),
            json!({"from_frame":0,"duration_frames":1}),
            json!({"from_frame":0,"duration_frames":241}),
            json!({"from_frame":0,"duration_frames":3,"fps":60}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":null}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":1}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":25}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":2.5}),
        ] {
            reject(json!({"id":1,"window":invalid}));
        }
    }

    #[test]
    fn clip_ranges_require_valid_order_and_integral_local_offset() {
        let mut args = json!({ "clip_range_params": { "room_id": "1", "live_id": "2", "platform": "bilibili", "title": "Clip", "note": "", "cover": "", "danmu": false, "fix_encoding": false, "local_offset": 0, "ranges": [{ "start": 10, "end": 20 }] } });
        assert!(validate_arguments("clip_range", &args).is_ok());
        args["clip_range_params"]["ranges"][0]["end"] = json!(9);
        assert!(validate_arguments("clip_range", &args).is_err());
        args["clip_range_params"]["ranges"][0]["end"] = json!(20);
        args["clip_range_params"]["local_offset"] = json!(0.5);
        assert!(validate_arguments("clip_range", &args).is_err());
    }

    #[test]
    fn workflow_tools_cover_projects_and_drafts_but_never_post() {
        let tools = definitions(false);
        let names: HashSet<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        for name in [
            "get_task",
            "cancel_task",
            "generate_materials",
            "get_projects",
            "get_project",
            "create_project",
            "set_project_clips",
            "import_project_subtitles",
            "prepare_rough_subtitles",
            "get_project_composition",
            "edit_project_composition",
            "cut_project_ranges",
            "analyze_material_rhythm",
            "highlight_danmu",
            "preview_project_frames",
            "update_project_info",
            "update_project_output_settings",
            "delete_project",
            "export_project",
            "get_video_typelist",
            "get_uploads",
            "get_upload",
            "create_upload_draft",
            "update_upload_draft",
            "update_upload_danmu",
            "delete_upload",
        ] {
            assert!(names.contains(name), "missing {name}");
        }
        for name in ["post_upload", "upload_procedure", "post_video_to_bilibili"] {
            assert!(!names.contains(name));
        }
        let readonly: HashSet<String> = definitions(true)
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect();
        for name in [
            "get_task",
            "get_projects",
            "get_project",
            "get_project_composition",
            "analyze_material_rhythm",
            "preview_project_frames",
            "get_uploads",
            "get_upload",
            "get_video_typelist",
        ] {
            assert!(readonly.contains(name), "read-only mode lacks {name}");
        }
        for name in [
            "generate_materials",
            "create_project",
            "set_project_clips",
            "import_project_subtitles",
            "prepare_rough_subtitles",
            "edit_project_composition",
            "cut_project_ranges",
            "highlight_danmu",
            "create_upload_draft",
            "delete_upload",
            "cancel_task",
            "export_project",
        ] {
            assert!(!readonly.contains(name), "read-only mode offers {name}");
            assert!(resolve_action(name, true).is_err());
        }
        for name in [
            "set_project_clips",
            "edit_project_composition",
            "cut_project_ranges",
            "delete_project",
            "delete_upload",
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["annotations"]["destructiveHint"], true);
        }
    }

    #[test]
    fn import_project_subtitles_is_a_local_additive_write_with_a_bounded_receipt() {
        let name = "import_project_subtitles";
        let tool = definitions(false)
            .into_iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["annotations"]["destructiveHint"], false);
        assert_eq!(tool["annotations"]["idempotentHint"], true);
        assert_eq!(tool["annotations"]["openWorldHint"], false);
        let agent = agent_definitions(false)
            .find(|tool| tool.name == name)
            .unwrap();
        assert_eq!(agent.parameters, tool["inputSchema"]);
        let args = json!({"id":12,"clip_id":"cut"});
        for valid in [json!({"id":12}), args.clone()] {
            validate_agent_args(&agent, &valid).unwrap();
            validate_arguments(name, &valid).unwrap();
        }
        for invalid in [
            json!({}),
            json!({"id":0}),
            json!({"id":12,"clip_id":null}),
            json!({"id":12,"clip_id":""}),
            json!({"id":12,"clipId":"cut"}),
            json!({"id":12,"srt":"input"}),
            json!({"id":12,"overwrite":true}),
        ] {
            assert!(validate_agent_args(&agent, &invalid).is_err());
            assert!(validate_arguments(name, &invalid).is_err());
        }
        let output = json!({
            "project_id":12, "imported_clips":1, "imported_cues":2345,
            "skipped_existing":0, "skipped_no_cues":0, "subtitles":["do not retain"]
        });
        assert_eq!(
            write_receipt(name, &args, &output).unwrap(),
            json!({
                "id":12, "clip_id":"cut", "project_id":12, "imported_clips":1,
                "imported_cues":2345, "skipped_existing":0, "skipped_no_cues":0
            })
        );
    }

    #[test]
    fn clip_parameters_with_defaults_may_be_omitted() {
        let tools = definitions(false);
        for name in ["clip_range", "generate_materials"] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            let params = &tool["inputSchema"]["properties"]["clip_range_params"];
            assert_eq!(
                params["required"],
                json!(["room_id", "live_id", "ranges", "title", "platform"])
            );
            assert_eq!(params["properties"]["local_offset"]["type"], "integer");
            assert_eq!(params["properties"]["ranges"]["minItems"], 1);
        }
        let args = json!({ "clip_range_params": { "room_id": "1", "live_id": "2", "platform": "bilibili", "title": "Clip", "ranges": [{ "start": 10, "end": 20 }] } });
        assert!(validate_arguments("generate_materials", &args).is_ok());
        let params = clip_range_params(&args).unwrap();
        assert!(!params.danmu && !params.fix_encoding);
        assert_eq!(params.local_offset, 0);
        assert!(params.cover.is_empty() && params.note.is_empty());
        let mut args = args;
        args["clip_range_params"]["ranges"] = json!([]);
        assert!(validate_arguments("generate_materials", &args).is_err());
    }

    #[test]
    fn danmu_windows_and_project_clips_are_validated() {
        assert!(validate_arguments("get_danmu_record", &json!({})).is_ok());
        assert!(
            validate_arguments("get_danmu_record", &json!({ "start": 60, "end": 120 })).is_ok()
        );
        assert!(validate_arguments("get_danmu_record", &json!({ "end": 30 })).is_ok());
        assert!(validate_arguments("get_danmu_record", &json!({ "start": -1 })).is_err());
        assert!(
            validate_arguments("get_danmu_record", &json!({ "start": 60, "end": 60 })).is_err()
        );
        let clips = |clips: Value| json!({ "id": 1, "clips": clips });
        assert!(
            validate_arguments("set_project_clips", &clips(json!([{ "material_id": 3 }]))).is_ok()
        );
        assert!(validate_arguments(
            "set_project_clips",
            &clips(
                json!([{ "clip_id": "a", "material_id": 3, "start": 2, "end": 9.5, "volume": 0.5 }])
            )
        )
        .is_ok());
        assert!(validate_arguments("set_project_clips", &clips(json!([]))).is_err());
        assert!(validate_arguments(
            "set_project_clips",
            &clips(json!([{ "material_id": 3, "start": 5, "end": 5 }]))
        )
        .is_err());
    }

    #[test]
    fn gui_only_tools_are_not_advertised_by_headless_builds() {
        let names = definitions(false)
            .into_iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect::<HashSet<_>>();
        for name in [
            "get_video_metadata",
            "merge_videos",
            "extract_video_audio",
            "get_archive_metadata",
        ] {
            assert_eq!(names.contains(name), cfg!(feature = "gui"));
        }
    }
}
