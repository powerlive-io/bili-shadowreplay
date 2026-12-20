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

pub(super) fn clip_cues(clip: &TimelineClip, cues: &[Cue]) -> Vec<Cue> {
    // Preserve material timestamps, even across a trim boundary. subtitle_span
    // alone clips them to the visible range and adds the preceding clips' time.
    cues.iter()
        .filter(|(start, end, text)| {
            *start < clip.end && *end > clip.start && !text.trim().is_empty()
        })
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
        local_asr: None,
    }));
}

// Only fill whole uncovered sentences. Never truncate the new line around a
// user edit, and compare full source times, including hidden heads or tails.
fn uncovered(timeline: &Timeline, clip: &TimelineClip, cues: &mut Vec<Cue>) {
    let mut spans: Vec<_> = timeline
        .subtitles
        .iter()
        .filter(|s| s.clip_id == clip.id)
        .map(|s| (s.start, s.end))
        .collect();
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut furthest = 0.0_f64;
    for (_, end) in &mut spans {
        furthest = furthest.max(*end);
        *end = furthest;
    }
    cues.retain(|(start, end, _)| {
        let index = spans.partition_point(|(s, _)| s < end);
        index == 0 || spans[index - 1].1 <= *start
    });
}

pub(crate) async fn import_project_subtitles(
    state: &State,
    id: i64,
    clip_id: Option<&str>,
    fill_gaps: bool,
) -> Result<SubtitleImport, String> {
    let _operation = crate::material::output_operation().await;
    let project = state.db.get_project(id).await?;
    import_saved(
        &state.db,
        &output_dir(state).await,
        &project,
        clip_id,
        fill_gaps,
    )
    .await
}

async fn import_saved(
    db: &Database,
    output: &Path,
    project: &ProjectRow,
    clip_id: Option<&str>,
    fill_gaps: bool,
) -> Result<SubtitleImport, String> {
    if fill_gaps && clip_id.is_none() {
        return Err("fill_gaps requires an explicit clip_id".into());
    }
    let mut timeline = Timeline::parse(&project.timeline)?;
    let mut receipt = SubtitleImport {
        project_id: project.id,
        ..Default::default()
    };
    let before = timeline.subtitles.len();
    let mut cache = HashMap::new();
    for clip in targets(&timeline, clip_id)? {
        // By default even one hidden or hand-edited cue protects the clip.
        if !fill_gaps && timeline.subtitles.iter().any(|cue| cue.clip_id == clip.id) {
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
        let mut cues = clip_cues(&clip, material);
        if fill_gaps {
            uncovered(&timeline, &clip, &mut cues);
        }
        if cues.is_empty() {
            receipt.skipped_no_cues += 1;
            continue;
        }
        add(&mut timeline.subtitles, &clip, cues);
        receipt.imported_clips += 1;
    }
    let added = &timeline.subtitles[before..];
    receipt.imported_cues = added.len();
    append_cues(db, project, added).await?;
    Ok(receipt)
}

pub(super) async fn append_cues(
    db: &Database,
    project: &ProjectRow,
    added: &[crate::project::TimelineSubtitle],
) -> Result<(), String> {
    if added.is_empty() {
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
    subtitles.extend(added.iter().map(|cue| json!(cue)));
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
