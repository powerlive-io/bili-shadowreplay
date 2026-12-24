//! Reuse existing dialogue first. Preparation itself never uploads audio;
//! only the separate, confirmed batch may contact a transcription service.
use super::subtitle_import::{
    add, clip_cues, material_cues, merge_recognized, save_cues, targets, Cue,
};
use super::*;
use crate::project::TimelineSubtitle;
use crate::subtitle_generator::SubtitleGeneratorType;
use serde_json::Value;
use std::collections::BTreeSet;

mod cloud;
pub(crate) use cloud::{approved_batch, TRANSCRIBE_BATCH};
mod engine;
mod local;
#[cfg(test)]
mod tests;

const MAX_CLIPS: usize = 32;
const MAX_SRT_BYTES: u64 = 1024 * 1024;
const MAX_PREVIEW: usize = 64;

#[derive(Default)]
struct Report {
    engine: Option<&'static str>,
    local_cues: usize,
    replaced_local_cues: usize,
    limitations: BTreeSet<&'static str>,
}

fn visible<'a>(
    timeline: &'a Timeline,
    clip: &'a TimelineClip,
) -> impl Iterator<Item = &'a TimelineSubtitle> {
    timeline.subtitles.iter().filter(move |cue| {
        cue.clip_id == clip.id
            && cue.end.min(clip.end) > cue.start.max(clip.start)
            && !cue.text.trim().is_empty()
    })
}

impl Report {
    fn summary(&self, id: i64, timeline: &Timeline, imported: usize) -> Value {
        let mut covered = 0;
        let mut missing = Vec::new();
        let mut segments = Vec::new();
        let mut visible_cues = 0;
        let mut local_asr_cues = 0;
        let mut preview = Vec::new();
        let mut truncated = false;
        for clip in &timeline.clips {
            let mut cues: Vec<_> = visible(timeline, clip).collect();
            if cues.is_empty() {
                if !missing.contains(&clip.material_id) {
                    missing.push(clip.material_id);
                }
                continue;
            }
            covered += 1;
            visible_cues += cues.len();
            let local = cues.iter().filter(|c| c.local_asr.is_some()).count();
            local_asr_cues += local;
            cues.sort_by(|a, b| a.start.total_cmp(&b.start));
            let mut cursor = clip.start;
            let mut seconds = 0.;
            for cue in &cues {
                let end = cue.end.min(clip.end);
                seconds += (end - cue.start.max(cursor)).max(0.);
                cursor = cursor.max(end);
            }
            segments.push(json!({
                "clip_id":clip.id, "material_id":clip.material_id, "cue_count":cues.len(),
                "local_asr_cues":local,
                "captioned_seconds":(seconds*100.).round()/100., "clip_seconds":clip.duration()
            }));
            for cue in cues.into_iter().take(MAX_PREVIEW - preview.len()) {
                let mut chars = cue.text.chars();
                let text: String = chars.by_ref().take(120).collect();
                truncated |= chars.next().is_some();
                preview.push(json!({
                    "id":cue.id, "clip_id":clip.id, "start":cue.start, "end":cue.end, "text":text,
                    "local_asr":cue.local_asr
                }));
            }
        }
        json!({
            "project_id":id, "imported_cues":imported, "local_cues":self.local_cues,
            "replaced_local_cues":self.replaced_local_cues,
            "local_asr_cues":local_asr_cues,
            "local_engine":self.engine, "missing_material_ids":missing,
            "coverage":{"total_clips":timeline.clips.len(), "covered_clips":covered},
            "segments":segments,
            "guidance":"Coverage measures timing only, not accuracy. local_asr marks offline drafts; check lines in context. Never infer dialogue or silence from chat or gaps. On awaiting_user_approval stop and wait; do not submit other transcription calls.",
            "visible_cues":visible_cues, "cues_truncated":truncated || visible_cues > preview.len(),
            "cues":preview, "limitations":self.limitations
        })
    }
}

async fn import_saved(
    db: &Database,
    output: &Path,
    timeline: &mut Timeline,
    report: &mut Report,
    upgrade_drafts: bool,
) -> Result<Vec<(TimelineClip, String)>, String> {
    let mut cache = HashMap::new();
    let mut pending = Vec::new();
    for clip in targets(timeline, None)? {
        if !needs_dialogue(timeline, &clip, upgrade_drafts) {
            continue;
        }
        let (file, saved) = match cache.entry(clip.material_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let row = db.get_video(clip.material_id).await?;
                let cues = material_cues(output, &row, MAX_SRT_BYTES)
                    .await
                    .unwrap_or_else(|_| {
                        report
                            .limitations
                            .insert("Unreadable or oversized saved SRT.");
                        vec![]
                    });
                entry.insert((row.file, cues))
            }
        };
        let cues = clip_cues(&clip, saved);
        if cues.is_empty() && visible(timeline, &clip).next().is_none() {
            pending.push((clip, file.clone()));
        } else {
            let (_, replaced) = merge_recognized(timeline, &clip, cues);
            report.replaced_local_cues += replaced;
        }
    }
    Ok(pending)
}

fn needs_dialogue(timeline: &Timeline, clip: &TimelineClip, upgrade_drafts: bool) -> bool {
    let mut cues = visible(timeline, clip).peekable();
    cues.peek().is_none() || (upgrade_drafts && cues.any(|c| c.local_asr.is_some()))
}

/// The public MCP tool and explicit offline fallback never initiate approvals.
pub(crate) async fn prepare_rough_subtitles(state: &State, id: i64) -> Result<Value, String> {
    prepare(state, id, false).await
}

pub(crate) async fn prepare_agent_subtitles(state: &State, id: i64) -> Result<Value, String> {
    prepare(state, id, true).await
}

async fn prepare(state: &State, id: i64, configured: bool) -> Result<Value, String> {
    let project = state.db.get_project(id).await?;
    let mut timeline = Timeline::parse(&project.timeline)?;
    if timeline.clips.len() > MAX_CLIPS {
        return Err(format!("Rough subtitles support at most {MAX_CLIPS} clips"));
    }
    let mut report = Report::default();
    let before = timeline.subtitles.clone();
    let service = if configured {
        SubtitleGeneratorType::parse(&state.config.read().await.subtitle_generator_type)?
    } else {
        SubtitleGeneratorType::Whisper
    };
    let pending = {
        let _operation = crate::material::output_operation().await;
        let output = output_dir(state).await;
        import_saved(&state.db, &output, &mut timeline, &mut report, configured).await?
    };
    if service == SubtitleGeneratorType::Whisper && !pending.is_empty() {
        let saved = timeline.subtitles.len();
        local::transcribe(state, pending, &mut timeline, &mut report).await;
        report.local_cues = timeline.subtitles.len() - saved;
    }
    // One compare-and-swap for both sources. Never apply a long-running
    // recognition result to a different trim or overwrite an editor's changes.
    save_cues(&state.db, &project, &before, &timeline.subtitles).await?;
    let imported = timeline.subtitles.len() + report.replaced_local_cues - before.len();
    let mut result = report.summary(id, &timeline, imported);
    if service != SubtitleGeneratorType::Whisper
        && timeline
            .clips
            .iter()
            .any(|c| needs_dialogue(&timeline, c, true))
    {
        let current = state.db.get_project(id).await?;
        if Timeline::parse(&current.timeline)? != timeline {
            return Err(
                "Timeline changed; read the project again before preparing subtitles".into(),
            );
        }
        cloud::propose(state, &current, &timeline, &mut result).await?;
    }
    Ok(result)
}
