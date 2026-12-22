//! Old FLV recordings can have a single EXTINF spanning nearly 2^32 ms.
//! Correct a read-only view: the archive itself may be remote or still in use.
use std::io;

use ffmpeg_utils::{execute_media_plan, probe_local_media, StreamMode};
use m3u8_rs::MediaPlaylist;
use recording_storage::RecordingStorage;

use crate::ffmpeg::Range;

// A single native TS object (bounded to 64 MiB) cannot cover an entire
// MPEG-TS timestamp cycle. This is a segment limit, not an archive limit.
const TS_CYCLE_SECONDS: f64 = (1_u64 << 33) as f64 / 90_000.0;
pub(crate) const REBASE_QUERY: &str = "bsr_rebase=1";

fn native_segment(key: &str) -> bool {
    key.strip_suffix(".ts")
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// A reset may be *inside* the segment, before its next keyframe. Probing
/// the original TS duration or fixing EXTINF alone still leaves a huge gap
/// in the player's buffer. Use the same packet clock as archive exports.
pub(crate) async fn rebase_segment(
    storage: &RecordingStorage,
    key: &str,
) -> io::Result<tempfile::TempPath> {
    if !native_segment(key) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let data = storage
        .read_bounded(key, recorder::core::NATIVE_HLS_OBJECT_BYTES)
        .await?;
    let source = tempfile::NamedTempFile::new()?.into_temp_path();
    let target = tempfile::NamedTempFile::new()?.into_temp_path();
    tokio::fs::write(&source, data).await?;
    let mut plan =
        super::super::clip::single_input_plan(&source, &target, StreamMode::Copy, StreamMode::Copy);
    // Never auto-detect external playlists in an archive supplied by a user.
    plan.inputs[0].format = Some("mpegts".into());
    plan.outputs[0].format = Some("mpegts".into());
    execute_media_plan(plan, None)
        .await
        .map_err(io::Error::other)?;
    Ok(target)
}

/// Return the indices requiring rebased TS responses. Materialization keeps
/// the original URIs because its assembled transport stream is already rebased.
pub(crate) async fn repair(
    storage: &RecordingStorage,
    playlist: &mut MediaPlaylist,
    ranges: &[Range],
) -> io::Result<Vec<usize>> {
    let last_end = ranges.iter().map(|range| range.end).reduce(f64::max);
    let mut start = 0.0;
    let mut repaired = Vec::new();
    for index in 0..playlist.segments.len() {
        // Earlier repairs affect all later offsets. Once the corrected clock
        // passes the inclusive end, later media is not a dependency.
        if last_end.is_some_and(|end| start > end) {
            break;
        }
        let segment = &mut playlist.segments[index];
        if f64::from(segment.duration) < TS_CYCLE_SECONDS || !native_segment(&segment.uri) {
            start += f64::from(segment.duration);
            continue;
        }
        let path = rebase_segment(storage, &segment.uri).await?;
        let duration = probe_local_media(&path)
            .await
            .map_err(io::Error::other)?
            .duration;
        if !(duration > 0.0 && duration < TS_CYCLE_SECONDS) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "无法恢复录播分片时长",
            ));
        }
        segment.duration = duration as f32;
        start += f64::from(segment.duration);
        segment.discontinuity = true;
        if let Some(next) = playlist.segments.get_mut(index + 1) {
            next.discontinuity = true;
        }
        repaired.push(index);
    }
    if !repaired.is_empty() {
        playlist.target_duration = 0;
        recorder::core::playlist::normalize_archive_playlist(playlist);
    }
    Ok(repaired)
}
