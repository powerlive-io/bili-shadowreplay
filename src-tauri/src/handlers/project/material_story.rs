//! A bounded index of saved evidence, not a transcript, shot detector or edit.
//! All times are relative to the material, including the saved chat clock.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::subtitle_import::Cue;
use super::{material_duration, output_dir, saved_export, State, VideoRow};
use crate::{material, project::srt_cues};

const MAX_SEGMENTS: usize = 24;
const MAX_SAMPLES: usize = 12;
const MAX_SRT_BYTES: u64 = 4 << 20;
const MAX_DANMU_BYTES: u64 = 16 << 20;

pub(super) async fn index_material(state: &State, video_id: i64) -> Result<Value, String> {
    read_material(state, video_id, inspect).await
}

async fn read_material(
    state: &State,
    video_id: i64,
    read: impl FnOnce(&Path, &VideoRow) -> Result<Value, String> + Send + 'static,
) -> Result<Value, String> {
    let operation = material::output_operation().await;
    let video = state.db.get_video(video_id).await?;
    let output = output_dir(state).await;
    tokio::task::spawn_blocking(move || {
        let _operation = operation;
        read(&output, &video)
    })
    .await
    .map_err(|_| "Cannot index material metadata".to_owned())?
}

fn material_path(output: &Path, video: &VideoRow) -> Result<(std::path::PathBuf, f64), String> {
    // In particular, don't use ensure_material_duration: it probes and writes.
    let duration = material_duration(video);
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Material duration is unknown".into());
    }
    let path = saved_export::local_path(output, &video.file)
        .map_err(|_| "Invalid or missing material file")?;

    Ok((path, duration))
}

fn subtitles(path: &Path, duration: f64) -> Result<(Vec<Cue>, &'static str), String> {
    let (mut cues, status) = sidecar(&path.with_extension("srt"), MAX_SRT_BYTES, |bytes| {
        let text = std::str::from_utf8(bytes)
            .ok()?
            .trim_start_matches('\u{feff}');
        let cues = srt_cues(text);
        (!cues.is_empty() || text.trim().is_empty()).then_some(cues)
    })?;
    cues.retain(|(start, _, text)| (0.0..duration).contains(start) && !text.trim().is_empty());
    cues.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok((cues, status))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogueRange {
    start: f64,
    end: f64,
}

pub(crate) async fn material_dialogue(
    state: &State,
    video_id: i64,
    ranges: Vec<DialogueRange>,
) -> Result<Value, String> {
    read_material(state, video_id, move |output, video| {
        dialogue_windows(output, video, &ranges)
    })
    .await
}

// Separate results per range so two unrelated exchanges never appear to
// be one continuous conversation. Return the whole intersecting cue, not
// just the part inside the requested window (it may straddle a cut).
fn dialogue_windows(
    output: &Path,
    video: &VideoRow,
    ranges: &[DialogueRange],
) -> Result<Value, String> {
    let (path, duration) = material_path(output, video)?;
    if !(1..=4).contains(&ranges.len())
        || ranges.iter().any(|r| {
            !(0.0..duration).contains(&r.start)
                || !r.end.is_finite()
                || r.end <= r.start
                || r.end - r.start > 90.
        })
    {
        return Err(
            "Provide 1–4 ranges of up to 90 seconds each, starting inside the material".into(),
        );
    }
    let (cues, status) = subtitles(&path, duration)?;
    let windows: Vec<_> = ranges
        .iter()
        .map(|r| {
            let end = r.end.min(duration);
            let mut visible = cues
                .iter()
                .take_while(|c| c.0 < end)
                .filter(|c| c.1 > r.start);
            let dialogue: Vec<_> = visible
                .by_ref()
                .take(24)
                .map(|cue| {
                    let mut chars = cue.2.trim().chars();
                    let text: String = chars.by_ref().take(128).collect();
                    json!({
                        "start_seconds":cue.0, "end_seconds":cue.1.min(duration),
                        "text":text, "text_truncated":chars.next().is_some()
                    })
                })
                .collect();
            json!({
                "start_seconds":r.start, "end_seconds":end,
                "dialogue":dialogue, "more_cues":visible.next().is_some()
            })
        })
        .collect();
    Ok(json!({"video_id":video.id,"srt":status,"windows":windows}))
}

fn inspect(output: &Path, video: &VideoRow) -> Result<Value, String> {
    let (path, duration) = material_path(output, video)?;
    let (cues, srt) = subtitles(&path, duration)?;
    let (mut events, danmu) = if video.danmu_embedded {
        (Vec::new(), "embedded")
    } else {
        sidecar(&material::danmu_path(&path), MAX_DANMU_BYTES, |bytes| {
            serde_json::from_slice::<Vec<Event>>(bytes).ok()
        })?
    };
    events.retain(|e| !matches!(e.kind, Kind::Other) && (0.0..duration).contains(&e.seconds()));
    events.sort_unstable_by_key(|e| e.ts);

    let (segments, points) = index(duration, &cues, &events);
    let samples = shortlist(&points, duration);
    let sample_seconds: Vec<_> = samples.iter().map(|p| p.seconds).collect();
    Ok(json!({
        "video_id": video.id, "duration_seconds": duration,
        "sources": {"srt": srt, "danmu": danmu},
        "verified": false,
        "note": "Unverified material-time leads only. Chat timestamps do not establish when a reaction occurred. Dialogue is excerpted from saved SRT.",
        "segments": segments, "sample_seconds": sample_seconds, "samples": samples
    }))
}

// The parent directories have already been checked by check_file. Never
// follow a sidecar link, read a special file, or parse an oversized prefix.
fn sidecar<T: Default>(
    path: &Path,
    limit: u64,
    parse: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<(T, &'static str), String> {
    let before = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((T::default(), "missing")),
        Ok(m) if m.is_file() => m,
        _ => return Err("Invalid material sidecar".into()),
    };
    if before.len() > limit {
        return Ok((T::default(), "too_large"));
    }
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot open material sidecar")?;
    let opened = file
        .metadata()
        .map_err(|_| "Cannot stat material sidecar")?;
    if !opened.is_file() {
        return Err("Invalid material sidecar".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.nlink() != 1 || opened.dev() != before.dev() || opened.ino() != before.ino() {
            return Err("Linked or replaced material sidecar".into());
        }
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read material sidecar")?;
    if bytes.len() as u64 > limit {
        return Ok((T::default(), "too_large"));
    }
    Ok(match parse(&bytes) {
        Some(data) => (data, "available"),
        None => (T::default(), "invalid"),
    })
}

// Project just the timing fields of DanmuEntry; no usernames or chat text
// are needed, even when indexing a whole stream.
#[derive(Deserialize)]
struct Event {
    ts: i64,
    #[serde(rename = "type")]
    kind: Kind,
    price: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Danmu,
    SuperChat,
    #[serde(other)]
    Other,
}

impl Event {
    fn seconds(&self) -> f64 {
        self.ts as f64 / 1000.0
    }
}

#[derive(Serialize)]
struct Point {
    seconds: f64,
    reason: &'static str,
    #[serde(skip)]
    score: usize,
}

// Keep contiguous coverage even through long silences. Move boundaries
// toward pauses, but never so far that one talkative part crowds out another.
fn index(duration: f64, cues: &[Cue], events: &[Event]) -> (Vec<Value>, Vec<Point>) {
    let count = ((duration / 45.0).ceil() as usize).clamp(1, MAX_SEGMENTS);
    let width = duration / count as f64;
    let mut start: f64 = 0.0;
    let mut lines = cues;
    let mut chat = events;
    (1..=count)
        .map(|i| {
            let target = width * i as f64;
            let end = if i == count {
                duration
            } else {
                lines.windows(2)
                    .take_while(|pair| pair[1].0 <= target + width * 0.2)
                    .filter(|pair| pair[1].0 >= target - width * 0.2 && pair[1].0 - pair[0].1 >= 2.0)
                    .map(|pair| pair[1].0)
                    .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
                    .unwrap_or(target)
            };
            // Count starts exactly once; keep the real SRT end of a line
            // crossing an internal boundary, not the end of the bucket.
            let (local, rest) = lines.split_at(lines.partition_point(|c| c.0 < end));
            lines = rest;
            let (rows, rest) = chat.split_at(chat.partition_point(|e| e.seconds() < end));
            chat = rest;
            let (dialogue, point) = evidence(local, rows, duration, start.midpoint(end));
            let sc = rows.iter().filter(|e| matches!(e.kind, Kind::SuperChat)).count();
            let segment = json!({
                "start_seconds": start, "end_seconds": end,
                "cue_count": local.len(), "dialogue": dialogue,
                "danmu_count": rows.len() - sc, "super_chat_count": sc,
                "interactions_per_minute": (rows.len() as f64 * 600.0 / (end - start)).round() / 10.0
            });
            start = end;
            (segment, point)
        })
        .unzip()
}

fn excerpt(cue: &Cue, duration: f64) -> Value {
    let mut chars = cue
        .2
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c });
    let mut text: String = chars.by_ref().take(48).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    json!({"start_seconds":cue.0, "end_seconds":cue.1.min(duration), "text":text})
}

/// A short exchange is useful even without chat. Cap the audience bonus
/// so a repeated message cannot overwhelm the dialogue signal.
fn evidence(cues: &[Cue], rows: &[Event], duration: f64, center: f64) -> (Vec<Value>, Point) {
    let sc = rows
        .iter()
        .filter(|e| matches!(e.kind, Kind::SuperChat))
        .max_by_key(|e| e.price.unwrap_or_default());
    let best = cues
        .iter()
        .enumerate()
        .map(|(i, (start, end, text))| {
            let following = rows.partition_point(|e| e.seconds() < end.min(*start + 8.0) + 8.0)
                - rows.partition_point(|e| e.seconds() < *start);
            let context = i > 0 && start - cues[i - 1].1 <= 4.0;
            let near_sc = sc.is_some_and(|e| (e.seconds() - start).abs() <= 10.0);
            let words = text
                .chars()
                .filter(|c| c.is_alphanumeric())
                .take(24)
                .count();
            let score = words + 8 * usize::from(context) + 3 * following.min(5);
            (near_sc, score, i, following)
        })
        .max();
    let mut dialogue = Vec::new();
    if let Some((_, _, i, _)) = best {
        // Keep the lead-in when there is one, otherwise the next line.
        let first = if i > 0 && cues[i].0 - cues[i - 1].1 <= 4.0 {
            i - 1
        } else {
            i
        };
        dialogue.extend(
            cues[first..]
                .iter()
                .take(2)
                .map(|cue| excerpt(cue, duration)),
        );
    }
    let point = if let Some(event) = sc {
        Point {
            seconds: event.seconds(),
            reason: "super_chat",
            score: 100usize.saturating_add(event.price.unwrap_or_default() as usize),
        }
    } else if let Some((_, score, i, following)) = best {
        Point {
            seconds: cues[i].0,
            reason: if following > 0 {
                "dialogue_and_chat"
            } else {
                "dialogue"
            },
            score: 10 + score,
        }
    } else {
        burst(rows).unwrap_or(Point {
            seconds: center,
            reason: "coverage",
            score: 0,
        })
    };
    (dialogue, point)
}

// A local burst, not the midpoint of a potentially long segment.
fn burst(rows: &[Event]) -> Option<Point> {
    let mut end = 0;
    let (count, at) = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            while end < rows.len() && rows[end].seconds() - row.seconds() < 8.0 {
                end += 1;
            }
            (end - i, i)
        })
        .max()?;
    Some(Point {
        seconds: rows[at].seconds(),
        reason: "danmu",
        score: count.min(10),
    })
}

fn shortlist(points: &[Point], duration: f64) -> Vec<&Point> {
    // Reserve half the sheet for temporally separated leads, then
    // spend the rest globally (e.g. several SCs in the same part).
    let mut chosen = Vec::new();
    let bands = if points.iter().all(|p| p.score == 0) {
        MAX_SAMPLES
    } else {
        MAX_SAMPLES / 2
    };
    for band in points.chunks(points.len().div_ceil(bands)) {
        let center = band.len() / 2;
        let (_, point) = band
            .iter()
            .enumerate()
            .max_by_key(|(i, p)| (p.score, std::cmp::Reverse(i.abs_diff(center))))
            .unwrap();
        chosen.push(point);
    }
    // Two adjacent bands can peak at essentially the same instant. Keep
    // the stronger anchor (particularly SC), then spend remaining slots.
    chosen.sort_by_key(|p| std::cmp::Reverse(p.score));
    let mut ranked: Vec<_> = points.iter().filter(|p| p.score > 0).collect();
    ranked.sort_by_key(|p| std::cmp::Reverse(p.score));
    let spacing = (duration / 48.0).min(20.0);
    let mut samples: Vec<&Point> = Vec::new();
    for point in chosen.into_iter().chain(ranked) {
        if samples.len() >= MAX_SAMPLES {
            break;
        }
        if samples
            .iter()
            .all(|p| (p.seconds - point.seconds).abs() > spacing)
        {
            samples.push(point);
        }
    }
    samples.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    samples
}

#[cfg(test)]
mod tests;
