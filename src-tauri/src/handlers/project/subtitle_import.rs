//! Add already recognized material subtitles to a saved cut, without rebuilding it.
use super::*;
use crate::project::{new_id, TimelineSubtitle, TIMELINE_VERSION};
use std::collections::HashSet;
use tokio::io::AsyncReadExt;

#[derive(Debug, Default, Serialize)]
pub(crate) struct SubtitleImport {
    project_id: i64,
    imported_clips: usize,
    imported_cues: usize,
    replaced_local_cues: usize,
    skipped_existing: usize,
    skipped_no_cues: usize,
}

pub(super) type Cue = (f64, f64, String);

pub(super) fn targets(
    timeline: &Timeline,
    clip_id: Option<&str>,
) -> Result<Vec<TimelineClip>, String> {
    if timeline.version != TIMELINE_VERSION || timeline.clips.is_empty() {
        return Err("Expected a current project with at least one main-track clip".into());
    }
    let mut ids = HashSet::new();
    let mut selected = Vec::new();
    for clip in &timeline.clips {
        if clip_id.is_some_and(|id| id != clip.id) {
            continue;
        }
        if clip.id.trim().is_empty() || !ids.insert(&clip.id) {
            return Err("Expected unique, non-empty main-track clip IDs".into());
        }
        if clip.start < 0.0 || clip.end <= clip.start {
            return Err("Invalid main-track clip range".into());
        }
        selected.push(clip.clone());
    }
    if selected.is_empty() {
        return Err("Unknown clip_id; check clips[].id in get_project_composition".into());
    }
    Ok(selected)
}

pub(super) async fn material_cues(
    output: &Path,
    material: &VideoRow,
    max_bytes: u64,
) -> Result<Vec<Cue>, String> {
    let id = material.id;
    recording_storage::validate_key(&material.file).map_err(|_| "Invalid material path")?;
    let path = output.join(&material.file).with_extension("srt");
    if saved_export::check_file(output, &path).is_err() {
        return Ok(Vec::new());
    }
    // As for native SRT burning, bound the read even if the file grows.
    let mut content = String::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| format!("Cannot open material {id} SRT"))?
        .take(max_bytes + 1)
        .read_to_string(&mut content)
        .await
        .map_err(|_| format!("Cannot read material {id} UTF-8 SRT"))?;
    if content.len() as u64 > max_bytes {
        return Err(format!("Material {id} SRT exceeds {} MiB", max_bytes >> 20));
    }
    tokio::task::spawn_blocking(move || srt_cues(&content))
        .await
        .map_err(|_| format!("Cannot parse material {id} SRT"))
}

fn visible(clip: &TimelineClip, start: f64, end: f64, text: &str) -> bool {
    start.is_finite()
        && end.is_finite()
        && start.max(clip.start) < end.min(clip.end)
        && !text.trim().is_empty()
}

pub(super) fn clip_cues(clip: &TimelineClip, cues: &[Cue]) -> Vec<Cue> {
    // Preserve material timestamps, even across a trim boundary. subtitle_span
    // alone clips them to the visible range and adds the preceding clips' time.
    cues.iter()
        .filter(|(start, end, text)| visible(clip, *start, *end, text))
        .cloned()
        .collect()
}

/// Unlike set_clip_subtitles, preserve hidden cues and hand edits.
pub(super) fn add(subtitles: &mut Vec<TimelineSubtitle>, clip: &TimelineClip, cues: Vec<Cue>) {
    subtitles.extend(cues.into_iter().map(|(start, end, text)| TimelineSubtitle {
        id: new_id(),
        clip_id: clip.id.clone(),
        start,
        end,
        text,
        emphasis: None,
        local_asr: None,
    }));
}

// Prefix maximum ends let us check even nested, unsorted spans in O(log n).
fn overlaps_any(mut spans: Vec<(f64, f64)>) -> impl Fn(f64, f64) -> bool {
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut furthest = 0.0_f64;
    for (_, end) in &mut spans {
        furthest = furthest.max(*end);
        *end = furthest;
    }
    move |start, end| {
        let index = spans.partition_point(|(s, _)| *s < end);
        index > 0 && spans[index - 1].1 > start
    }
}

/// Import whole SRT lines in material time, including gaps. A visible draft
/// is expendable only if an accepted line actually overlaps it on this clip.
pub(super) fn merge_recognized(
    timeline: &mut Timeline,
    clip: &TimelineClip,
    cues: Vec<Cue>,
) -> (usize, usize) {
    merge_cues(timeline, clip, cues, true)
}

fn merge_cues(
    timeline: &mut Timeline,
    clip: &TimelineClip,
    mut cues: Vec<Cue>,
    replace_local_drafts: bool,
) -> (usize, usize) {
    if cues.is_empty() {
        return (0, 0);
    }
    let replaceable = |s: &TimelineSubtitle| {
        replace_local_drafts && s.local_asr.is_some() && visible(clip, s.start, s.end, &s.text)
    };
    // Protect full source ranges, including hidden heads and tails. Never
    // truncate a recognized sentence to work around a protected line.
    let mut has_drafts = false;
    let mut protected = Vec::new();
    for s in timeline.subtitles.iter().filter(|s| s.clip_id == clip.id) {
        if replaceable(s) {
            has_drafts = true;
        } else {
            protected.push((s.start, s.end));
        }
    }
    let protected = overlaps_any(protected);
    cues.retain(|(start, end, text)| visible(clip, *start, *end, text) && !protected(*start, *end));
    if cues.is_empty() {
        return (0, 0);
    }
    let before = timeline.subtitles.len();
    if has_drafts {
        let covered = overlaps_any(cues.iter().map(|&(start, end, _)| (start, end)).collect());
        timeline.subtitles.retain(|s| {
            s.clip_id != clip.id
                || !replaceable(s)
                || !covered(s.start.max(clip.start), s.end.min(clip.end))
        });
    }
    let replaced = before - timeline.subtitles.len();
    let imported = cues.len();
    add(&mut timeline.subtitles, clip, cues);
    (imported, replaced)
}

/// Default: bare clips only. `fill_gaps` preserves every existing cue on one
/// explicit clip. `replace_local_drafts` also fills gaps but can upgrade drafts
/// on the selected clip or, without a selector, on all clips.
pub(crate) async fn import_project_subtitles(
    state: &State,
    id: i64,
    clip_id: Option<&str>,
    fill_gaps: bool,
    replace_local_drafts: bool,
) -> Result<SubtitleImport, String> {
    let _operation = crate::material::output_operation().await;
    let project = state.db.get_project(id).await?;
    import_saved(
        &state.db,
        &output_dir(state).await,
        &project,
        clip_id,
        fill_gaps,
        replace_local_drafts,
    )
    .await
}

async fn import_saved(
    db: &Database,
    output: &Path,
    project: &ProjectRow,
    clip_id: Option<&str>,
    fill_gaps: bool,
    replace_local_drafts: bool,
) -> Result<SubtitleImport, String> {
    if fill_gaps && replace_local_drafts {
        return Err("fill_gaps and replace_local_drafts are mutually exclusive".into());
    }
    if fill_gaps && clip_id.is_none() {
        return Err("fill_gaps requires an explicit clip_id".into());
    }
    let mut timeline = Timeline::parse(&project.timeline)?;
    let mut receipt = SubtitleImport {
        project_id: project.id,
        ..Default::default()
    };
    let before = timeline.subtitles.clone();
    let mut cache = HashMap::new();
    for clip in targets(&timeline, clip_id)? {
        // By default even one hidden or hand-edited cue protects the clip.
        if !fill_gaps
            && !replace_local_drafts
            && timeline.subtitles.iter().any(|cue| cue.clip_id == clip.id)
        {
            receipt.skipped_existing += 1;
            continue;
        }
        let material = match cache.entry(clip.material_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let row = db.get_video(clip.material_id).await?;
                entry.insert(material_cues(output, &row, 64 * 1024 * 1024).await?)
            }
        };
        let cues = clip_cues(&clip, material);
        let (imported, replaced) = merge_cues(&mut timeline, &clip, cues, replace_local_drafts);
        if imported == 0 {
            receipt.skipped_no_cues += 1;
            continue;
        }
        receipt.imported_clips += 1;
        receipt.imported_cues += imported;
        receipt.replaced_local_cues += replaced;
    }
    save_cues(db, project, &before, &timeline.subtitles).await?;
    Ok(receipt)
}

/// Both importers retain untouched cues in saved order and append new ones.
pub(super) async fn save_cues(
    db: &Database,
    project: &ProjectRow,
    before: &[TimelineSubtitle],
    after: &[TimelineSubtitle],
) -> Result<(), String> {
    if before == after {
        return Ok(());
    }

    // Patch only the array: serializing the whole Timeline would normalize
    // legacy render settings and discard fields owned by a newer editor.
    let mut saved: serde_json::Value =
        serde_json::from_str(&project.timeline).map_err(|e| e.to_string())?;
    let subtitles = saved
        .as_object_mut()
        .ok_or("Invalid timeline")?
        .entry("subtitles")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("Invalid subtitles")?;
    if subtitles.len() != before.len() {
        return Err("Expected original saved subtitles".into());
    }
    // Match by position and content, not just ID: a split or repeated clip
    // must keep its own raw object, including fields unknown to this version.
    let mut remaining = after;
    for (cue, raw) in before.iter().zip(std::mem::take(subtitles)) {
        if remaining.first() == Some(cue) {
            subtitles.push(raw);
            remaining = &remaining[1..];
        } else if cue.local_asr.is_none() {
            return Err("Cannot replace a protected subtitle".into());
        }
    }
    subtitles.extend(remaining.iter().map(|cue| json!(cue)));
    let now = Local::now().to_rfc3339();
    if !db
        .replace_project_timeline(project.id, &project.timeline, &saved.to_string(), &now)
        .await?
    {
        return Err("Timeline changed; check get_project_composition before retrying".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
