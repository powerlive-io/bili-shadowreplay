//! MCP tools for the recording library, projects (切片) and upload drafts
//! (投稿草稿). External clients prepare drafts only; a person
//! reviews and posts them from the uploads page.

pub(super) mod library;

use serde_json::{json, Value};

use super::tools::argument;
use crate::{
    handlers::{self, project::ClipRequest},
    project::RenderSettings,
    state::State,
};

pub(super) mod composition;

fn integer() -> Value {
    json!({ "type": "integer" })
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn id_schema(description: &str) -> Value {
    schema(
        json!({ "id": { "type": "integer", "description": description } }),
        &["id"],
    )
}

pub(super) fn preview_project_frames_schema() -> Value {
    schema(
        json!({
            "id": {"type":"integer","minimum":1,"description":"Saved project ID."},
            "page":{"type":"integer","minimum":0,"default":0,"description":"Automatic contact sheets, zero-based page. Omit frames. Follow next_page until null."},
            "frames": {"type":"array","minItems":1,"maxItems":5,
                "items":{"type":"integer","minimum":0},
                "description":"Optional detail view instead of automatic sampling. 1–5 zero-based project frames, NOT material timestamps. Omit page."}
        }),
        &["id"],
    )
}

pub(super) fn import_project_subtitles_schema() -> Value {
    schema(
        json!({
            "id": { "type": "integer", "minimum": 1, "description": "Saved project id, not material id." },
            "clip_id": { "type": "string", "minLength": 1, "description": "One main-track clips[].id from get_project_composition. Omit for all main-track clips." },
            "fill_gaps":{"type":"boolean","default":false,"description":"For one explicit clip_id only, append new SRT lines in gaps. Never overwrite or overlap existing cues."}
        }),
        &["id"],
    )
}

fn render_settings_schema() -> Value {
    schema(
        json!({
            "resolution": { "type": "string", "enum": ["original", "4k", "2k", "1080p"], "default": "original" },
            "codec": { "type": "string", "enum": ["hevc", "h264"], "default": "hevc" },
            "priority": { "type": "string", "enum": ["speed", "quality"], "default": "speed" },
            "bitrate_kbps": { "type": "integer", "minimum": 500, "maximum": 100000, "default": 10000, "description": "Target video bitrate in Kbps." }
        }),
        &["codec", "priority", "bitrate_kbps"],
    )
}

/// The upload form fields clients may fill.
fn profile_properties() -> serde_json::Map<String, Value> {
    let Value::Object(properties) = json!({
        "uid": text("Bilibili account that will post it, from get_accounts (platform bilibili)."),
        "title": { "type": "string", "minLength": 1, "description": "Title of the submission." },
        "desc": text("Description."),
        "tag": text("Comma-separated tags."),
        "tid": { "type": "integer", "minimum": 1, "description": "Category (分区) id from get_video_typelist." },
        "dynamic": text("Text of the dynamic (动态) published with it.")
    }) else {
        unreachable!("a JSON object literal")
    };
    properties
}

/// Tool name, description and input schema of each tool defined here.
pub(super) fn definitions(clip_range_params: Value) -> Vec<(&'static str, String, Value)> {
    library::definitions()
        .into_iter()
        .chain(editing_definitions(clip_range_params))
        .collect()
}

fn editing_definitions(clip_range_params: Value) -> Vec<(&'static str, String, Value)> {
    let mut create_upload = profile_properties();
    create_upload.insert(
        "source".into(),
        json!({ "type": "string", "enum": ["material", "project"], "description": "Post a material (video) as is, or a project rendered from its timeline." }),
    );
    create_upload.insert(
        "source_id".into(),
        json!({ "type": "integer", "description": "Id of the material or project." }),
    );
    let mut update_upload = profile_properties();
    update_upload.insert(
        "id".into(),
        json!({ "type": "integer", "description": "Upload id." }),
    );
    let mut tools = vec![
        (
            "get_task",
            "Get a background task: status is pending, processing, success, failed or cancelled. Long tools return a task_id; once it succeeds, metadata.result holds what it produced.".into(),
            schema(json!({
                "id": text("Task id."),
                "wait_seconds": { "type": "integer", "minimum": 0, "maximum": 30, "default": 0, "description": "Wait up to this many seconds for completion. Use 20 when a later step needs the result; on timeout returns the latest status." }
            }), &["id"]),
        ),
        (
            "cancel_task",
            "Cancel a pending or running background task. Tasks that do not run on the task queue, such as subtitle generation, cannot be cancelled.".into(),
            schema(json!({ "id": text("Task id.") }), &["id"]),
        ),
        (
            "generate_materials",
            "Cut materials from an archive in the background: one material per range, or with merge one material joining them in order. With create_project, also create a project playing the materials in order. Returns a task_id; metadata.result has material_ids and project_id.".into(),
            schema(
                json!({
                    "clip_range_params": clip_range_params,
                    "merge": { "type": "boolean", "description": "Join all ranges into one material (re-encodes). Default false." },
                    "create_project": { "type": "boolean", "description": "Also create a project of the new materials. Default false." },
                    "align_project": { "type": "boolean", "default": false, "description": "Trim project clips to requested ranges using actual keyframe timing, and import available archive subtitles as editable cues. Requires create_project=true and merge=false." }
                }),
                &["clip_range_params"],
            ),
        ),
        (
            "get_project",
            "Get a project with its timeline: clips play back to back in order; start and end are in and out points within each clip's material, in seconds. Subtitles are anchored to clips in material time.".into(),
            id_schema("Project id."),
        ),
        (
            "create_project",
            "Create a project with one full-length clip per material, in order. Clips get their materials' recognized subtitles. Pass an empty array for a blank project.".into(),
            schema(
                json!({
                    "material_ids": { "type": "array", "items": integer() },
                    "title": text("Defaults to the first material's title."),
                    "room_id": text("Defaults to the first material's room."),
                    "platform": text("Defaults to the first material's platform.")
                }),
                &["material_ids"],
            ),
        ),
        (
            "set_project_clips",
            "Replace a project's main track with clips, in play order. Give the clip_id of an existing clip of the same material to keep it with its subtitles, texts, stickers, picture-in-picture and sounds; content anchored to clips left out is removed. Clips without subtitles get their material's recognized subtitles. Do not use while the project is open in the editor, which would overwrite the change.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Project id." },
                    "clips": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "clip_id": text("Existing clip to keep."),
                                "material_id": integer(),
                                "start": { "type": "number", "minimum": 0, "description": "In point within the material, in seconds. Default 0." },
                                "end": { "type": "number", "exclusiveMinimum": 0, "description": "Out point within the material, in seconds. Default the material's end." },
                                "volume": { "type": "number", "minimum": 0, "maximum": crate::project::MAX_VOLUME, "description": "Of the material's sound. Default 1." }
                            },
                            "required": ["material_id"],
                            "additionalProperties": false
                        }
                    }
                }),
                &["id", "clips"],
            ),
        ),
        (
            "preview_project_frames",
            "Review the saved composition (not a dry run). Pass only id for contact sheets around cuts and visible layers, in sheet order; check coverage and next_page. Use frames for optional detail. Images have no audio.".into(),
            preview_project_frames_schema(),
        ),
        (
            "prepare_rough_subtitles",
            "Fill missing dialogue on a saved project from local SRT or offline speech models, without overwriting existing clip subtitles or contacting a service. Returns bounded material-time cues, coverage, missing material IDs and limitations. Does not replace material files.".into(),
            schema(json!({"id":{"type":"integer","minimum":1}}), &["id"]),
        ),
        (
            "import_project_subtitles",
            "Import existing material SRT into a saved project as editable subtitles, e.g. after generate_video_subtitle succeeds. Uses material timestamps and clip trims automatically. Skips clips with subtitles unless fill_gaps is true for one clip. No transcription, network or other edits.".into(),
            import_project_subtitles_schema(),
        ),
        (
            "update_project_info",
            "Change a project's title, note or both.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Project id." },
                    "title": { "type": "string", "minLength": 1 },
                    "note": { "type": "string" }
                }),
                &["id"],
            ),
        ),
        (
            "update_project_output_settings",
            "Change how a project is rendered for exports and uploads: burning the materials' danmaku, and the video codec, encoding priority, resolution and bitrate.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Project id." },
                    "danmu": { "type": "boolean", "description": "Burn the materials' danmaku." },
                    "render_settings": render_settings_schema()
                }),
                &["id"],
            ),
        ),
        (
            "delete_project",
            "Delete a project and its files. Its materials are kept.".into(),
            id_schema("Project id."),
        ),
        (
            "export_project",
            "Queue an MP4 export of the saved project, without editing it. Returns task_id, local path and download (relative to /cache/ on the BSR web server). Poll get_task; use metadata.result.path or .download only on success, before BSR exits. Network-dependent image danmaku require the editor.".into(),
            id_schema("Saved project id."),
        ),
        (
            "get_video_typelist",
            "Get Bilibili's submission categories (分区) and their ids, using a configured Bilibili account.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_uploads",
            "List uploads (投稿): drafts and earlier submissions, with their status (draft, exporting, posting, submitting, unconfirmed, posted, failed) and upload form. Verify unconfirmed submissions on Bilibili; do not retry them.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_upload",
            "Get an upload with its upload form.".into(),
            id_schema("Upload id."),
        ),
        (
            "create_upload_draft",
            "Create an upload draft of a material or project. It is not posted: a person reviews and posts it from BSR's uploads page. Omitted fields use the upload form's defaults; the cover defaults to the source's.".into(),
            schema(Value::Object(create_upload), &["source", "source_id", "title"]),
        ),
        (
            "update_upload_draft",
            "Change fields of an upload draft. Fields left out keep their stored values. Drafts being posted or already posted cannot change.".into(),
            schema(Value::Object(update_upload), &["id"]),
        ),
        (
            "design_upload_cover",
            "Preview editable 16:9 and 4:3 draft covers locally from one library material frame. Returns JPEGs in that order and a temporary design_id for apply_upload_cover. Does not change the draft.".into(),
            covers::frame_schema(),
        ),
        (
            "design_upload_cover_ai",
            "Only with explicit user consent: sends candidate frames from the selected material and the cover title to BSR's configured vision model, which may be remote. Preview 16:9 and 4:3 covers without saving; use apply_upload_cover with the returned design_id to save.".into(),
            covers::ai_schema(),
        ),
        (
            "apply_upload_cover",
            "Replace the draft's covers and editable cover project with the reviewed design. Requires the original unchanged draft and a recent, single-use design_id. Never publishes.".into(),
            schema(json!({
                "id": { "type": "integer", "minimum": 1, "description": "Original upload draft id." },
                "design_id": { "type": "string", "minLength": 36, "maxLength": 36, "description": "From design_upload_cover or design_upload_cover_ai." }
            }), &["id", "design_id"]),
        ),
        (
            "update_upload_danmu",
            "Burn the danmaku into the posted video or not. For a project this changes the project's own setting.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Upload id." },
                    "danmu": { "type": "boolean" }
                }),
                &["id", "danmu"],
            ),
        ),
        (
            "delete_upload",
            "Delete an upload record and its files. A posted video stays on Bilibili.".into(),
            id_schema("Upload id."),
        ),
    ];
    tools.extend(composition::definitions());
    tools
}

/// `value` with the JSON text in `key` parsed, as clients read it.
fn parse_field(mut value: Value, key: &str) -> Value {
    if let Some(parsed) = value[key]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        value[key] = parsed;
    }
    value
}

fn to_value(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn optional<T: serde::de::DeserializeOwned>(args: &Value, name: &str) -> Result<Option<T>, String> {
    args.get(name).map(|_| argument(args, name)).transpose()
}

fn project_result(view: handlers::project::ProjectView) -> Result<Value, String> {
    let mut project = parse_field(to_value(view)?, "timeline");
    if let Some(fields) = project.as_object_mut() {
        // Upload details of projects migrated from before uploads had records.
        fields.remove("profile");
    }
    Ok(json!({ "project": project }))
}

pub(super) async fn get_project(state: &State, args: &Value) -> Result<Value, String> {
    let view = handlers::project::get_project(command_state!(state), argument(args, "id")?).await?;
    project_result(view)
}

pub(super) async fn create_project(state: &State, args: &Value) -> Result<Value, String> {
    let material_ids: Vec<i64> = argument(args, "material_ids")?;
    for id in &material_ids {
        state
            .db
            .get_video(*id)
            .await
            .map_err(|_| format!("Material {id} not found"))?;
    }
    let view = handlers::project::create_project(
        command_state!(state),
        optional(args, "title")?.unwrap_or_default(),
        optional(args, "room_id")?.unwrap_or_default(),
        optional(args, "platform")?.unwrap_or_default(),
        material_ids,
    )
    .await?;
    project_result(view)
}

pub(super) async fn set_project_clips(state: &State, args: &Value) -> Result<Value, String> {
    let clips: Vec<ClipRequest> = argument(args, "clips")?;
    let view = handlers::project::set_project_clips(state, argument(args, "id")?, clips).await?;
    project_result(view)
}

pub(super) async fn import_project_subtitles(state: &State, args: &Value) -> Result<Value, String> {
    let id = argument(args, "id")?;
    let clip_id: Option<String> = optional(args, "clip_id")?;
    let fill_gaps = optional(args, "fill_gaps")?.unwrap_or(false);
    to_value(
        handlers::project::import_project_subtitles(state, id, clip_id.as_deref(), fill_gaps)
            .await?,
    )
}

pub(super) async fn update_project_info(state: &State, args: &Value) -> Result<Value, String> {
    let title: Option<String> = optional(args, "title")?;
    let note: Option<String> = optional(args, "note")?;
    if title.is_none() && note.is_none() {
        return Err("Provide title, note or both".into());
    }
    let id = argument(args, "id")?;
    state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Project {id} not found"))?;
    handlers::project::update_project_info(command_state!(state), id, title, note, None).await?;
    get_project(state, args).await
}

pub(super) async fn update_project_output_settings(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let danmu: Option<bool> = optional(args, "danmu")?;
    let render_settings: Option<RenderSettings> = optional(args, "render_settings")?;
    if danmu.is_none() && render_settings.is_none() {
        return Err("Provide danmu, render_settings or both".into());
    }
    handlers::project::update_project_output_settings(
        command_state!(state),
        argument(args, "id")?,
        danmu,
        render_settings,
    )
    .await?;
    get_project(state, args).await
}

pub(super) mod covers;

fn upload_result(view: handlers::upload::UploadView) -> Result<Value, String> {
    Ok(json!({ "upload": parse_field(to_value(view)?, "profile") }))
}

pub(super) async fn get_uploads(state: &State) -> Result<Value, String> {
    let uploads = handlers::upload::get_uploads(command_state!(state))
        .await?
        .into_iter()
        .map(|view| Ok(parse_field(to_value(view)?, "profile")))
        .collect::<Result<Vec<_>, String>>()?;
    Ok(json!({ "uploads": uploads }))
}

pub(super) async fn get_upload(state: &State, args: &Value) -> Result<Value, String> {
    upload_result(handlers::upload::get_upload(command_state!(state), argument(args, "id")?).await?)
}

/// Copy the upload form fields given in `args` into `profile`.
fn apply_profile_fields(args: &Value, profile: &mut Value) {
    for key in ["title", "desc", "tag", "tid", "dynamic"] {
        if let Some(value) = args.get(key) {
            profile[key] = value.clone();
        }
    }
}

pub(super) async fn create_upload_draft(state: &State, args: &Value) -> Result<Value, String> {
    let uid: Option<String> = optional(args, "uid")?;
    if let Some(uid) = &uid {
        state
            .db
            .get_account("bilibili", uid)
            .await
            .map_err(|_| format!("No Bilibili account with UID {uid}"))?;
    }
    let mut profile = to_value(recorder::platforms::bilibili::profile::Profile::default())?;
    apply_profile_fields(args, &mut profile);
    let view = handlers::upload::create_upload(
        command_state!(state),
        argument(args, "source")?,
        argument(args, "source_id")?,
        String::new(),
        profile,
    )
    .await?;
    let view = match uid {
        Some(uid) => {
            handlers::upload::patch_upload(state, view.upload.id, Some(&uid), |_| {}).await?
        }
        None => view,
    };
    upload_result(view)
}

pub(super) async fn update_upload_draft(state: &State, args: &Value) -> Result<Value, String> {
    let uid: Option<String> = optional(args, "uid")?;
    let view =
        handlers::upload::patch_upload(state, argument(args, "id")?, uid.as_deref(), |profile| {
            apply_profile_fields(args, profile)
        })
        .await?;
    upload_result(view)
}

pub(super) async fn update_upload_danmu(state: &State, args: &Value) -> Result<Value, String> {
    upload_result(
        handlers::upload::update_upload_danmu(
            command_state!(state),
            argument(args, "id")?,
            argument(args, "danmu")?,
        )
        .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_settings_schema_matches_current_render_settings() {
        let (_, _, schema) = definitions(json!({}))
            .into_iter()
            .find(|(name, _, _)| *name == "update_project_output_settings")
            .unwrap();
        let settings = &schema["properties"]["render_settings"];
        assert_eq!(
            settings["required"],
            json!(["codec", "priority", "bitrate_kbps"])
        );
        let properties = &settings["properties"];
        assert_eq!(properties["codec"]["enum"], json!(["hevc", "h264"]));
        assert_eq!(
            properties["resolution"]["enum"],
            json!(["original", "4k", "2k", "1080p"])
        );
        assert_eq!(properties["priority"]["enum"], json!(["speed", "quality"]));
        assert_eq!(properties["bitrate_kbps"]["minimum"], 500);
        assert_eq!(properties["bitrate_kbps"]["maximum"], 100000);
        assert!(properties.get("quality").is_none());
        let defaults = serde_json::to_value(RenderSettings::default()).unwrap();
        for field in ["codec", "priority", "bitrate_kbps", "resolution"] {
            assert_eq!(properties[field]["default"], defaults[field]);
        }
    }

    #[test]
    fn profile_fields_patch_only_what_is_given() {
        let mut profile =
            to_value(recorder::platforms::bilibili::profile::Profile::default()).unwrap();
        apply_profile_fields(&json!({ "title": "高光", "tid": 171 }), &mut profile);
        assert_eq!(profile["title"], "高光");
        assert_eq!(profile["tid"], 171);
        assert_eq!(profile["copyright"], 1);
        assert_eq!(profile["desc"], "");
        assert!(
            serde_json::from_value::<recorder::platforms::bilibili::profile::Profile>(profile)
                .is_ok()
        );
    }

    #[test]
    fn results_show_stored_json_as_objects() {
        let value = parse_field(json!({ "profile": "{\"title\":\"a\"}" }), "profile");
        assert_eq!(value["profile"]["title"], "a");
        // Text that is not JSON stays as it is.
        let value = parse_field(json!({ "profile": "" }), "profile");
        assert_eq!(value["profile"], "");
    }
}
