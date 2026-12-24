//! The model can request preparation, never authorize an upload. Bind a
//! confirmation to whole, deduplicated short materials, not edited durations.
use super::*;
use crate::config::Config;
use crate::subtitle_generator::powerlive::PowerLiveOptions;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;

pub(crate) const TRANSCRIBE_BATCH: &str = "transcribe_project_materials";
const STALE: &str = "工程、素材或字幕服务已变化，请重新准备字幕并确认";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Scope {
    id: i64,
    service: SubtitleGeneratorType,
    material_ids: Vec<i64>,
    duration_seconds: u64,
    revision: String,
}

struct Plan {
    scope: Scope,
    materials: Vec<Material>,
    skipped: Vec<i64>,
}

struct Material {
    video: VideoRow,
    size: u64,
    modified: std::time::SystemTime,
}

fn missing_sidecar(path: &Path) -> bool {
    path.with_extension("srt")
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

impl Material {
    // A later member of a batch can change while the first is uploading.
    async fn checked_path(&self, state: &State, config: &Config) -> Result<PathBuf, String> {
        if state.config.read().await.output != config.output
            || state.db.get_video(self.video.id).await?.file != self.video.file
        {
            return Err(STALE.into());
        }
        let path = saved_export::local_path(Path::new(&config.output), &self.video.file)?;
        let meta = path.metadata().map_err(|e| e.to_string())?;
        if meta.len() != self.size
            || meta.modified().ok() != Some(self.modified)
            || !missing_sidecar(&path)
        {
            return Err(STALE.into());
        }
        Ok(path)
    }
}

async fn plan(
    state: &State,
    config: &Config,
    project: &ProjectRow,
    timeline: &Timeline,
) -> Result<Plan, String> {
    let service = SubtitleGeneratorType::parse(&config.subtitle_generator_type)?;
    if service == SubtitleGeneratorType::Whisper || timeline.clips.len() > MAX_CLIPS {
        return Err(STALE.into());
    }
    let mut hash = Sha256::new();
    hash.update(project.timeline.as_bytes());
    if service == SubtitleGeneratorType::WhisperOnline {
        hash.update(config.openai_api_endpoint.as_bytes());
    }
    let mut seen = HashSet::new();
    let mut materials = Vec::new();
    let mut skipped = Vec::new();
    let mut total = 0.;
    for clip in targets(timeline, None)? {
        if !needs_dialogue(timeline, &clip, true) || !seen.insert(clip.material_id) {
            continue;
        }
        let video = state.db.get_video(clip.material_id).await?;
        let path = saved_export::local_path(Path::new(&config.output), &video.file)?;
        // An existing SRT can legitimately be silent in this cut. Even an
        // unreadable or unparseable sidecar must not be replaced implicitly.
        if !missing_sidecar(&path) {
            skipped.push(video.id);
            continue;
        }
        let probe = ffmpeg_utils::probe_local_media_details(&path).await?;
        let duration = probe.playback_duration();
        if probe.audio.is_none()
            || !duration.is_finite()
            || duration <= 0.
            || duration > local::MAX_CLIP
            || total + duration > local::MAX_TOTAL
        {
            skipped.push(video.id);
            continue;
        }
        total += duration;
        let meta = path.metadata().map_err(|e| e.to_string())?;
        let modified = meta.modified().map_err(|e| e.to_string())?;
        hash.update(json!([video.id, path, meta.len(), modified]).to_string());
        materials.push(Material {
            video,
            size: meta.len(),
            modified,
        });
    }
    Ok(Plan {
        scope: Scope {
            id: project.id,
            service,
            material_ids: materials.iter().map(|m| m.video.id).collect(),
            duration_seconds: total.ceil() as u64,
            revision: format!("{:x}", hash.finalize()),
        },
        materials,
        skipped,
    })
}

pub(super) async fn propose(
    state: &State,
    project: &ProjectRow,
    timeline: &Timeline,
    result: &mut Value,
) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let config = state.config.read().await.clone();
    let plan = plan(state, &config, project, timeline).await?;
    if !plan.skipped.is_empty() {
        result["skipped_material_ids"] = json!(plan.skipped);
        result["skip_reason"] = json!(format!("Already has a sidecar, no audio or exceeds short-material budget ({}s each, {}s total). Do not upload a long file; use a shorter material or explicitly choose offline_only.", local::MAX_CLIP, local::MAX_TOTAL));
    }
    if !plan.materials.is_empty() {
        result["awaiting_user_approval"] = json!(true);
        result["cloud_transcription"] = json!(plan.scope);
    }
    Ok(())
}

pub(crate) struct ApprovedBatch {
    project: ProjectRow,
    timeline: Timeline,
    plan: Plan,
    config: Config,
    _permit: tokio::sync::OwnedMutexGuard<()>,
}

pub(crate) async fn approved_batch(state: &State, args: Value) -> Result<ApprovedBatch, String> {
    let requested: Scope = serde_json::from_value(args).map_err(|e| e.to_string())?;
    let permit = state
        .agent
        .subtitle_batch
        .clone()
        .try_lock_owned()
        .map_err(|_| "已有切片字幕转写任务进行中，请勿重复提交")?;
    let _operation = crate::material::output_operation().await;
    let project = state.db.get_project(requested.id).await?;
    let timeline = Timeline::parse(&project.timeline)?;
    let config = state.config.read().await.clone();
    let plan = plan(state, &config, &project, &timeline).await?;
    if plan.materials.is_empty() || requested != plan.scope {
        return Err(STALE.into());
    }
    Ok(ApprovedBatch {
        project,
        timeline,
        plan,
        config,
        _permit: permit,
    })
}

impl ApprovedBatch {
    pub(crate) fn metadata(&self) -> Value {
        json!({"project_id":self.project.id,"material_ids":self.plan.scope.material_ids,
            "service":self.plan.scope.service,"duration_seconds":self.plan.scope.duration_seconds})
    }

    pub(crate) async fn run(mut self, state: &State, task: &str) -> Result<Value, String> {
        let reporter = ProgressReporter::new(state.db.clone(), &state.events, task).await?;
        let before = self.timeline.subtitles.clone();
        let mut imported = 0;
        let mut replaced = 0;
        for (index, material) in self.plan.materials.iter().enumerate() {
            let video = &material.video;
            reporter
                .update(&format!(
                    "转写素材 {}/{}",
                    index + 1,
                    self.plan.materials.len()
                ))
                .await;
            if state.db.get_project(self.project.id).await?.timeline != self.project.timeline {
                return Err(STALE.into());
            }
            let path = material.checked_path(state, &self.config).await?;
            // Freeze the selected service and its settings for the entire
            // batch. for_room merges the room and global PowerLive hotwords.
            let options = PowerLiveOptions::for_room(
                &state.db,
                &self.config,
                &video.platform,
                &video.room_id,
            );
            let generated = crate::ffmpeg::generate_video_subtitle(
                Some(&reporter),
                &path,
                self.plan.scope.service,
                &state.resource_dir,
                &self.config,
                Some(options),
            )
            .await?;
            let text = generated.to_srt();
            let cues = srt_cues(&text);
            if cues.is_empty() || text.len() as u64 > MAX_SRT_BYTES {
                return Err(format!("素材 {} 的转写结果为空或过大", video.id));
            }
            // Keep successful SRTs for a retry, but never overwrite an SRT
            // created during the request. Patch the project only once by CAS.
            let operation = crate::material::output_operation().await;
            let srt = material
                .checked_path(state, &self.config)
                .await?
                .with_extension("srt");
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let _operation = operation;
                let mut tmp = tempfile::NamedTempFile::new_in(srt.parent().ok_or(STALE)?)
                    .map_err(|e| e.to_string())?;
                tmp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
                tmp.persist_noclobber(srt)
                    .map_err(|e| e.error.to_string())?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;
            for clip in targets(&self.timeline, None)?
                .into_iter()
                .filter(|clip| clip.material_id == video.id)
            {
                if needs_dialogue(&self.timeline, &clip, true) {
                    let (added, removed) =
                        merge_recognized(&mut self.timeline, &clip, clip_cues(&clip, &cues));
                    imported += added;
                    replaced += removed;
                }
            }
        }
        save_cues(&state.db, &self.project, &before, &self.timeline.subtitles).await?;
        let mut result = self.metadata();
        result["imported_cues"] = json!(imported);
        result["replaced_local_cues"] = json!(replaced);
        result["visible_cues"] = json!(self.timeline.visible_subtitles().count());
        Ok(result)
    }
}
