//! Clients review images, never round-trip a project or supply an image source.
use std::{
    collections::VecDeque,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use native_overlay::cover;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    database::{upload::UploadRow, Database},
    handlers::{cover_ai, upload, upload::draft},
    state::State,
};

static STYLES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let presets: serde_json::Map<String, Value> = serde_json::from_str(include_str!(
        "../../../crates/native-overlay/src/cover-styles.json"
    ))
    .expect("bundled cover presets");
    presets.keys().cloned().collect()
});
const TITLE_LIMIT: usize = 256;

fn source_properties() -> Value {
    json!({
        "id": { "type": "integer", "minimum": 1, "description": "Editable upload draft id." },
        "material_id": { "type": "integer", "minimum": 1, "description": "Library video id from get_videos or get_project, not an archive or draft id." },
        "title": { "type": "string", "minLength": 1, "maxLength": TITLE_LIMIT, "description": "Cover text only. Defaults to the draft title." }
    })
}

pub(super) fn frame_schema() -> Value {
    let mut fields = source_properties();
    fields["timestamp"] = json!({ "type": "number", "minimum": 0, "description": "Seconds from the start of the material, before its end." });
    fields["style"] = json!({ "type": "string", "enum": *STYLES, "default": "yellow" });
    fields["x"] = json!({ "type": "number", "minimum": 0, "maximum": 1, "default": 0.5, "description": "Title center from the left, adjusted to fit both crops." });
    fields["y"] = json!({ "type": "number", "minimum": 0, "maximum": 1, "default": 0.78, "description": "Title center from the top." });
    super::schema(fields, &["id", "material_id", "timestamp"])
}

pub(super) fn ai_schema() -> Value {
    let mut fields = source_properties();
    fields["allow_remote"] = json!({ "type": "boolean", "enum": [true], "description": "Set true only after the user explicitly agrees to send frames from the whole material and the title to the configured model." });
    super::schema(fields, &["id", "material_id", "allow_remote"])
}

struct Source {
    upload: UploadRow,
    title: String,
    file: PathBuf,
}

async fn source(
    state: &State,
    id: i64,
    material_id: i64,
    title: Option<&str>,
) -> Result<Source, String> {
    if id <= 0 || material_id <= 0 {
        return Err("id and material_id must be positive".into());
    }
    let upload = state.db.get_upload(id).await?;
    upload::ensure_editable(&upload)?;
    let profile: Value = serde_json::from_str(&upload.profile).map_err(|_| "Invalid draft form")?;
    let title = title
        .or_else(|| profile["title"].as_str())
        .unwrap_or_default();
    if title.trim().is_empty() || title.chars().count() > TITLE_LIMIT || title.contains('\0') {
        return Err(format!(
            "Provide a cover title of 1 to {TITLE_LIMIT} characters"
        ));
    }
    let material = state.db.get_video(material_id).await?;
    let path = Path::new(&material.file);
    let invalid = "Material must be a local file in the output directory";
    if !path.components().all(|c| matches!(c, Component::Normal(_))) || material.file.contains(':')
    {
        return Err(invalid.into());
    }
    let output = state.config.read().await.output.clone();
    let root = tokio::fs::canonicalize(output).await.map_err(|_| invalid)?;
    let file = tokio::fs::canonicalize(root.join(path))
        .await
        .map_err(|_| invalid)?;
    if !file.starts_with(&root) || !tokio::fs::metadata(&file).await.is_ok_and(|m| m.is_file()) {
        return Err(invalid.into());
    }
    Ok(Source {
        upload,
        title: title.trim().into(),
        file,
    })
}

pub(in crate::mcp) async fn design(state: &State, args: &Value) -> Result<Value, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Frame<'a> {
        id: i64,
        material_id: i64,
        timestamp: f64,
        #[serde(borrow)]
        title: Option<&'a str>,
        #[serde(borrow)]
        style: Option<&'a str>,
        x: Option<f64>,
        y: Option<f64>,
    }
    let frame = Frame::deserialize(args).map_err(|_| "Invalid cover frame arguments")?;
    let (x, y) = (frame.x.unwrap_or(0.5), frame.y.unwrap_or(0.78));
    let style = frame.style.unwrap_or("yellow");
    if !STYLES.iter().any(|s| s == style) || !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y)
    {
        return Err("Use a listed style and title coordinates between 0 and 1".into());
    }
    let operation = crate::material::output_operation().await;
    let Source {
        upload,
        title,
        file,
    } = source(state, frame.id, frame.material_id, frame.title).await?;
    let duration = ffmpeg_utils::extract_video_metadata(&file).await?.duration;
    if !duration.is_finite() || !(0.0..duration).contains(&frame.timestamp) {
        return Err("timestamp must be within the material, in seconds".into());
    }
    let jpeg =
        ffmpeg_utils::extract_jpeg_scaled(&file, frame.timestamp, Some(2), Some(1920)).await?;
    drop(operation);
    let style = style.to_owned();
    let project = tokio::task::spawn_blocking(move || {
        cover::design(cover::jpeg_url(&jpeg), &title, &style, x as f32, y as f32)
    })
    .await
    .map_err(|e| e.to_string())??;
    preview(
        state,
        upload,
        project,
        json!({ "material_id": frame.material_id, "timestamp": frame.timestamp }),
    )
    .await
}

pub(in crate::mcp) async fn design_ai(state: &State, args: &Value) -> Result<Value, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Ai<'a> {
        id: i64,
        material_id: i64,
        #[serde(borrow)]
        title: Option<&'a str>,
        allow_remote: bool,
    }
    let ai = Ai::deserialize(args).map_err(|_| "Expected id, material_id and allow_remote")?;
    if !ai.allow_remote {
        return Err("Sending frames and the title to a possibly remote model requires explicit user consent".into());
    }
    let operation = crate::material::output_operation().await;
    let source = source(state, ai.id, ai.material_id, ai.title).await?;
    // Pin the approved material, not a possibly unrelated file or changing timeline.
    // Only the cover title, not the rest of the upload form, goes to the model.
    let design = cover_ai::design_upload_cover(
        command_state!(state),
        0,
        Some(draft::DraftSource {
            source: "material".into(),
            source_id: ai.material_id,
            file: String::new(),
        }),
        Some(json!({ "title": source.title })),
    )
    .await?;
    drop(operation);
    let mut response = json!({ "material_id": ai.material_id });
    if design.warning.is_some() {
        response["warning"] =
            json!("AI suggestion failed; preview uses the default frame and layout.");
    }
    preview(state, source.upload, design.project, response).await
}

// Keep the exact preview (including a nondeterministic AI choice) server-side.
// Tokens are single-use, scoped to the running database and original draft.
struct Design {
    token: String,
    db: Weak<Database>,
    id: i64,
    expected_at: String,
    created: Instant,
    project: cover::Project,
}

static DESIGNS: Mutex<VecDeque<Design>> = Mutex::new(VecDeque::new());
const MAX_DESIGNS: usize = 8;
const LIFETIME: Duration = Duration::from_secs(15 * 60);

async fn preview(
    state: &State,
    upload: UploadRow,
    project: cover::Project,
    mut response: Value,
) -> Result<Value, String> {
    let (project, parts) = tokio::task::spawn_blocking(move || {
        let pair = project.render()?;
        let parts = [pair.wide, pair.home].map(|jpeg| {
            json!({ "type": "image", "mimeType": "image/jpeg", "data": STANDARD.encode(jpeg) })
        });
        Ok::<_, String>((project, parts))
    })
    .await
    .map_err(|e| e.to_string())??;
    let token = uuid::Uuid::new_v4().to_string();
    response["id"] = json!(upload.id);
    response["design_id"] = json!(token);
    response["expires_in_seconds"] = json!(LIFETIME.as_secs());
    response["previews"] = json!(["16:9", "4:3"]);
    response["applied"] = json!(false);
    let mut designs = DESIGNS.lock().unwrap_or_else(|e| e.into_inner());
    designs.push_front(Design {
        token,
        db: Arc::downgrade(&state.db),
        id: upload.id,
        expected_at: upload.updated_at,
        created: Instant::now(),
        project,
    });
    designs.truncate(MAX_DESIGNS);
    drop(designs);
    let mut result = json!({ "response": response });
    result["parts"] = Value::Array(parts.into());
    Ok(result)
}

pub(in crate::mcp) async fn apply(state: &State, args: &Value) -> Result<Value, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Apply<'a> {
        id: i64,
        design_id: &'a str,
    }
    let request = Apply::deserialize(args).map_err(|_| "Expected id and design_id")?;
    let design = {
        let db = Arc::downgrade(&state.db);
        let mut designs = DESIGNS.lock().unwrap_or_else(|e| e.into_inner());
        designs.retain(|d| d.created.elapsed() < LIFETIME);
        let index = designs
            .iter()
            .position(|d| d.token == request.design_id && d.id == request.id && d.db.ptr_eq(&db));
        index
            .and_then(|i| designs.remove(i))
            .ok_or("Unknown or expired design for this draft; preview again")?
    };
    let upload = state.db.get_upload(design.id).await?;
    upload::ensure_editable(&upload)?;
    if upload.updated_at != design.expected_at {
        return Err("Draft changed; preview the cover again".into());
    }
    let profile: Value = serde_json::from_str(&upload.profile).map_err(|_| "Invalid draft form")?;
    // save_upload_draft checks expectedAt again inside its transaction after rendering.
    let edit: draft::DraftEdit = serde_json::from_value(json!({
        "id": upload.id, "expectedAt": design.expected_at, "uid": upload.uid,
        "profile": profile, "coverProject": design.project
    }))
    .map_err(|e| e.to_string())?;
    let saved = draft::save_upload_draft(command_state!(state), edit).await?;
    Ok(json!({ "id": saved.upload.id, "applied": true, "updated_at": saved.upload.updated_at }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools;

    #[test]
    fn only_local_preview_is_read_only_and_apply_warns_about_overwriting() {
        let list = crate::mcp::protocol::tool_list(tools::definitions(false));
        let tools = list["tools"].as_array().unwrap();
        let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
        let ai = tool("design_upload_cover_ai");
        assert_eq!(ai["annotations"]["openWorldHint"], true);
        assert_eq!(
            tool("design_upload_cover")["annotations"]["openWorldHint"],
            false
        );
        assert_eq!(
            ai["inputSchema"]["properties"]["allow_remote"]["enum"],
            json!([true])
        );
        assert_eq!(
            tool("apply_upload_cover")["annotations"]["destructiveHint"],
            true
        );
        let readonly = tools::definitions(true);
        assert!(readonly.iter().any(|t| t["name"] == "design_upload_cover"));
        for name in ["design_upload_cover_ai", "apply_upload_cover"] {
            assert!(!readonly.iter().any(|t| t["name"] == name));
        }
    }

    #[cfg(feature = "headless")]
    async fn fixture() -> (tempfile::TempDir, State, UploadRow) {
        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let output = root.path().join("output");
        std::fs::create_dir_all(&output).unwrap();
        let video = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        std::fs::copy(video, output.join("clip.mp4")).unwrap();
        let material = state
            .db
            .add_video(
                &serde_json::from_value(json!({
                    "id": 0, "room_id": "1", "cover": "", "file": "clip.mp4", "note": "",
                    "length": 1, "size": 1, "status": 0, "bvid": "", "title": "clip",
                    "desc": "", "tags": "", "area": 0, "created_at": "", "platform": "bilibili"
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let mut row = draft::DraftSource {
            source: "material".into(),
            source_id: material.id,
            file: String::new(),
        }
        .row(&state, json!({ "title": "Original", "desc": "Keep me" }))
        .await
        .unwrap();
        row.uid = "123".into();
        row.danmu = true;
        let row = state.db.add_upload(&row).await.unwrap();
        (root, state, row)
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn refuses_unsafe_inputs_and_requires_remote_consent() {
        let (_root, state, row) = fixture().await;
        let mut ai = json!({ "id": row.id, "material_id": row.source_id });
        let mut args = ai.clone();
        args["timestamp"] = json!(0.25);
        for (field, invalid) in [
            ("id", json!(0)),
            ("timestamp", json!(-1)),
            ("timestamp", json!(100)),
            ("title", json!(" ")),
            ("title", json!("字".repeat(TITLE_LIMIT + 1))),
            ("style", json!("unknown")),
            ("x", json!(1.1)),
            ("url", json!("https://example.org/")),
            ("file", json!("../outside")),
            ("coverProject", json!({})),
        ] {
            let mut bad = args.clone();
            bad[field] = invalid;
            assert!(design(&state, &bad).await.is_err(), "{field}");
        }
        assert!(design_ai(&state, &ai)
            .await
            .unwrap_err()
            .contains("allow_remote"));
        ai["allow_remote"] = false.into();
        assert!(design_ai(&state, &ai)
            .await
            .unwrap_err()
            .contains("consent"));
        let mut outside = state.db.get_video(row.source_id).await.unwrap();
        outside.file = "../outside.mp4".into();
        let outside = state.db.add_video(&outside).await.unwrap();
        ai["material_id"] = outside.id.into();
        ai["allow_remote"] = true.into();
        assert!(design_ai(&state, &ai)
            .await
            .unwrap_err()
            .contains("local file"));
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn draft_cover_preview_and_guarded_apply() {
        let (root, mut state, row) = fixture().await;
        let output = root.path().join("output");
        let id = row.id;
        let mut args = json!({ "id": id, "material_id": row.source_id, "timestamp": 0.25 });
        let other = tools::call(&state, "design_upload_cover", args.clone())
            .await
            .unwrap();
        args["title"] = json!("反超");
        args["style"] = json!("tag-red");
        let chosen = tools::call(&state, "design_upload_cover", args)
            .await
            .unwrap();
        assert_eq!(chosen["response"]["applied"], false);
        assert_eq!(chosen["response"]["timestamp"], 0.25);
        assert!(chosen["response"].to_string().len() < 256);
        assert_eq!(
            state.db.get_upload(id).await.unwrap().updated_at,
            row.updated_at
        );
        let apply = json!({ "id": id, "design_id": chosen["response"]["design_id"] });
        state.readonly = true;
        assert!(tools::call(&state, "apply_upload_cover", apply.clone())
            .await
            .is_err());
        state.readonly = false;
        let mut wrong = apply.clone();
        wrong["id"] = (id + 1).into();
        assert!(tools::call(&state, "apply_upload_cover", wrong)
            .await
            .is_err());
        let result = tools::call(&state, "apply_upload_cover", apply.clone())
            .await
            .unwrap();
        assert_eq!(result["applied"], true);
        assert!(tools::call(&state, "apply_upload_cover", apply)
            .await
            .is_err());
        let stale = json!({ "id": id, "design_id": other["response"]["design_id"] });
        assert!(tools::call(&state, "apply_upload_cover", stale)
            .await
            .unwrap_err()
            .contains("changed"));

        let saved = state.db.get_upload(id).await.unwrap();
        assert_eq!(saved.status, "draft");
        assert_eq!(saved.uid, row.uid);
        assert_eq!(saved.profile, row.profile);
        assert!(saved.danmu);
        let read = |name: &str| std::fs::read(output.join(name)).unwrap();
        for (i, path) in [&saved.cover, &saved.cover43].into_iter().enumerate() {
            let part = &chosen["parts"][i];
            assert_eq!(part["type"], "image");
            assert_eq!(part["mimeType"], "image/jpeg");
            assert_eq!(part["data"], STANDARD.encode(read(path)));
        }
        let project: Value = serde_json::from_slice(&read(&saved.cover_project)).unwrap();
        for crop in ["wide", "home"] {
            let layer = &project["covers"][crop][0];
            assert_eq!(layer["kind"], "text");
            assert_eq!(layer["content"], "反超");
            assert_eq!(layer["background"], "#FF3B30");
        }
    }
}
