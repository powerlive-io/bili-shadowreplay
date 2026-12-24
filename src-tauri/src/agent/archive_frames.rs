//! Inspect a short candidate in recording time without creating a library item.
use super::{BsrTool, BsrToolError, PlatformType, State};
use crate::{ffmpeg::Range, progress::progress_reporter::ProgressReporter};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

// Several overlapping calls can arrive in a single model turn. Limit those
// at dispatch as well as in discovery, before any network or decoder work.
pub(super) const RUN_LIMIT: usize = 3;

pub(super) async fn inspect(state: &State, args: &Value) -> Result<Value, BsrToolError> {
    let platform: PlatformType = BsrTool::string_arg(args, "platform")?
        .parse()
        .map_err(BsrToolError)?;
    let room = BsrTool::string_arg(args, "room_id")?;
    let live = BsrTool::string_arg(args, "live_id")?;
    let range = Range {
        start: BsrTool::f64_arg(args, "start")?,
        end: BsrTool::f64_arg(args, "end")?,
    };
    let count = if args.get("count").is_some() {
        BsrTool::i64_arg(args, "count")?
    } else {
        5
    };
    let record = state
        .db
        .get_record(platform.as_str(), &room, &live)
        .await
        .map_err(|e| BsrToolError(e.to_string()))?;
    if !(1..=8).contains(&count)
        || !record.length.is_finite()
        || range.start < 0.
        || range.end > record.length
        || !(0.1..=60.).contains(&range.duration())
    {
        return Err(BsrToolError(format!(
            "Use 1–8 frames within 0.1–60 recording seconds; archive length: {}s",
            record.length
        )));
    }

    // Bound concurrent downloads as well as decoder sessions. Use the same
    // scoped storage, HLS clock repair and init maps as material generation.
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = SLOTS.acquire().await.expect("static semaphore");
    let storage = state
        .recorder_manager
        .recording_storage(platform, &room, &live)
        .await
        .map_err(|e| BsrToolError(e.to_string()))?;
    let assets =
        crate::recording_materialization::materialize(&storage, std::slice::from_ref(&range))
            .await
            .map_err(|e| BsrToolError(e.to_string()))?;
    let workspace = tempfile::tempdir().map_err(|e| BsrToolError(e.to_string()))?;
    let input = workspace.path().join("sample.mp4");
    let playlist = assets
        .path("playlist.m3u8")
        .map_err(|e| BsrToolError(e.to_string()))?;
    let offset = crate::ffmpeg::playlist::assemble_playlist_media(
        None::<&ProgressReporter>,
        &playlist,
        &input,
        Some(&range),
    )
    .await
    .map_err(BsrToolError)?;
    // The assembly starts at a segment boundary, not at `range.start`.
    let step = range.duration() / count as f64;
    let sample = |start: f64| {
        (0..count)
            .map(|index| start + (index as f64 + 0.5) * step)
            .collect::<Vec<_>>()
    };
    let frames = ffmpeg_utils::extract_local_jpeg_previews(&input, &sample(offset), Some(5), 768)
        .await
        .map_err(BsrToolError)?;
    let parts: Vec<_> = frames
        .into_iter()
        .map(|image| json!({"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(image)}))
        .collect();
    Ok(json!({
        "response":{"platform":platform.as_str(),"room_id":room,"live_id":live,
            "timestamps":sample(range.start),"frame_count":parts.len(),"time_base":"archive_seconds"},
        "parts":parts
    }))
}
