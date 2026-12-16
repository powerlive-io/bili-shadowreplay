//! Frame-based views and bounded edits of the editor's saved Timeline. The
//! frame rate belongs to the main track, not the source of an overlay.

mod changes;
mod schema;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ffmpeg::project::{overlay_png_dimensions, project_frame_rate};
use crate::project::{AudioSource, Timeline, TIMELINE_VERSION};
use crate::state::State;
use changes::{Edit, Item};

pub(super) use schema::definitions;

const MAX_EDITS: usize = 100;
const MAX_PAGE: usize = 200;
const EPSILON: f64 = 1e-6;
const STALE: &str = "Timeline or fps changed; call get_project_composition again and replan";

// Share the editor's catalog, not user-supplied image URLs, CSS or file paths.
static STYLES: LazyLock<HashMap<String, Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../crates/native-overlay/src/cover-styles.json"
    ))
    .expect("bundled text styles")
});

static BUILTINS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let catalog: Value = serde_json::from_str(include_str!(
        "../../../../src/lib/components/cover/stickers.json"
    ))
    .expect("bundled sticker manifest");
    catalog["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["stickers"].as_array().unwrap())
        .map(|sticker| sticker["id"].as_str().unwrap().to_owned())
        .collect()
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    id: i64,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: i64,
    revision: String,
    dry_run: Option<bool>,
    edits: Vec<Edit>,
}

struct Media {
    duration: f64,
    fps: f64,
    dimensions: (u32, u32),
    has_audio: bool,
}

/// Also reject links outside the output tree, including in library directories.
async fn output_file(output: &Path, file: &str) -> Result<PathBuf, String> {
    let path = Path::new(file);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("Invalid library file".into());
    }
    let path = tokio::fs::canonicalize(output.join(path))
        .await
        .map_err(|_| "Missing library file")?;
    if !path.starts_with(output) || !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
        return Err("Invalid library file".into());
    }
    Ok(path)
}

async fn probe(output: &Path, file: &str, recorded: f64) -> Result<Media, String> {
    let path = output_file(output, file).await?;
    let probe = ffmpeg_utils::probe_media(&path)
        .await
        .map_err(|_| "Cannot probe library media")?;
    let meta = probe.metadata;
    // Unlike the UI's lazy migration, even probing a legacy row in a dry run
    // must not write anything. Do not guess a duration from whole seconds.
    let duration = if recorded > 0.0 {
        recorded.min(meta.duration)
    } else {
        meta.duration
    };
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Unknown source duration".into());
    }
    Ok(Media {
        duration,
        fps: meta.fps,
        dimensions: probe.display_dimensions,
        has_audio: !meta.audio_codec.is_empty(),
    })
}

#[derive(Default)]
struct Sources {
    materials: HashMap<i64, Media>,
    audio: HashMap<i64, f64>,
    stickers: HashMap<String, (String, f64)>,
}

impl Sources {
    async fn material(&mut self, state: &State, output: &Path, id: i64) -> Result<(), String> {
        if self.materials.contains_key(&id) {
            return Ok(());
        }
        let video = state
            .db
            .get_video(id)
            .await
            .map_err(|_| format!("Unknown material {id}"))?;
        let source = probe(output, &video.file, video.duration)
            .await
            .map_err(|e| format!("Material {id}: {e}"))?;
        if source.dimensions.0 == 0 || source.dimensions.1 == 0 {
            return Err(format!("Material {id} has no picture"));
        }
        self.materials.insert(id, source);
        Ok(())
    }

    async fn stickers(
        &mut self,
        state: &State,
        output: &Path,
        edits: &[Edit],
    ) -> Result<(), String> {
        let mut custom = None;
        for edit in edits {
            let Some(Item::Sticker {
                sticker_id: Some(id),
                ..
            }) = &edit.item
            else {
                continue;
            };
            if self.stickers.contains_key(id) {
                continue;
            }
            let builtin = id.strip_prefix("builtin:").unwrap_or(id);
            // The editor's Fluent emoji SVGs all have square view boxes.
            let reference = if BUILTINS.contains(builtin) {
                (format!("builtin:{builtin}"), 1.0)
            } else {
                let name = id.strip_prefix("custom:").unwrap_or(id);
                let library = match &custom {
                    Some(library) => library,
                    None => custom.insert(
                        crate::handlers::sticker::get_cover_stickers(command_state!(state)).await?,
                    ),
                };
                let sticker = library
                    .iter()
                    .find(|s| s.id == name)
                    .ok_or("Unknown sticker_id; use a built-in or imported sticker id")?;
                let file = output_file(output, &sticker.file).await?;
                (format!("custom:{}", sticker.id), png_aspect(&file).await?)
            };
            self.stickers.insert(id.clone(), reference);
        }
        Ok(())
    }

    async fn tracks(
        &mut self,
        state: &State,
        output: &Path,
        timeline: &Timeline,
    ) -> Result<(), String> {
        for id in timeline.material_ids() {
            self.material(state, output, id).await?;
        }
        for id in timeline.audio_ids() {
            let audio = state
                .db
                .get_audio_file(id)
                .await
                .map_err(|_| format!("Unknown audio_id {id}"))?;
            let source = probe(output, &audio.file, audio.duration)
                .await
                .map_err(|e| format!("Audio {id}: {e}"))?;
            if !source.has_audio {
                return Err(format!("Audio file {id} has no sound"));
            }
            self.audio.insert(id, source.duration);
        }
        Ok(())
    }

    fn validate(&self, timeline: &Timeline, changed: &[String], fps: f64) -> Result<(), String> {
        let material = |id| self.materials.get(&id).map(|m| m.duration);
        let audio = |id| self.audio.get(&id).copied();
        timeline.validate(material, audio)?;
        // The render validator tolerates half a second of padding for legacy
        // cuts and skips hidden items. New edits must fit their whole source,
        // allowing only the editor's 0.01 frame tolerance for rounded rates.
        let check = |id: &String, start: f64, duration: f64, limit: Option<f64>| {
            if changed.contains(id)
                && (start < 0.0
                    || duration <= 0.0
                    || !limit.is_some_and(|limit| start + duration <= limit + 0.01 / fps))
            {
                return Err(format!("Item {id} is outside its source"));
            }
            Ok(())
        };
        for clip in &timeline.clips {
            check(
                &clip.id,
                clip.start,
                clip.duration(),
                material(clip.material_id),
            )?;
        }
        for overlay in timeline.tracks.iter().flat_map(|t| &t.items) {
            if let Some(video) = overlay.video() {
                check(
                    &overlay.id,
                    video.source_start,
                    overlay.duration,
                    material(video.material_id),
                )?;
            }
        }
        for item in timeline.audio_tracks.iter().flat_map(|t| &t.items) {
            let limit = match item.source {
                AudioSource::File { audio_id } => audio(audio_id),
                AudioSource::Material { material_id } => {
                    if changed.contains(&item.id)
                        && self
                            .materials
                            .get(&material_id)
                            .is_some_and(|m| !m.has_audio)
                    {
                        return Err(format!("Material {material_id} has no sound"));
                    }
                    material(material_id)
                }
            };
            check(&item.id, item.source_start, item.duration, limit)?;
        }
        Ok(())
    }
}

async fn png_aspect(path: &Path) -> Result<f64, String> {
    use tokio::io::AsyncReadExt;
    let invalid = "Invalid imported sticker PNG";
    let mut file = tokio::fs::File::open(path).await.map_err(|_| invalid)?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).await.map_err(|_| invalid)?;
    let (width, height) = overlay_png_dimensions(&header).ok_or(invalid)?;
    Ok(f64::from(width) / f64::from(height))
}

fn revision(id: i64, saved: &str, fps: f64) -> String {
    let mut hash = Sha256::new();
    hash.update(id.to_le_bytes());
    hash.update(fps.to_le_bytes());
    hash.update(saved);
    format!("{:x}", hash.finalize())
}

struct Composition {
    id: i64,
    saved: String,
    output: PathBuf,
    timeline: Timeline,
    sources: Sources,
    fps: f64,
}

/// Project start, end and source skip of visible overlays and sounds. Hidden
/// items remain in the timeline and intentionally have no entry here.
fn visible_spans(timeline: &Timeline) -> HashMap<&String, (f64, f64, f64)> {
    let mut spans = HashMap::new();
    for p in timeline.placed_overlays() {
        spans.insert(&p.overlay.id, (p.start, p.end, p.skip));
    }
    for p in timeline.placed_audio() {
        spans.insert(&p.item.id, (p.start, p.end, p.skip));
    }
    spans
}

impl Composition {
    async fn load(state: &State, id: i64) -> Result<Self, String> {
        let saved = state.db.get_project(id).await?.timeline;
        let timeline = Timeline::parse(&saved)?;
        if timeline.version != TIMELINE_VERSION || timeline.clips.is_empty() {
            return Err("Expected a current project with at least one main-track clip".into());
        }
        let output = PathBuf::from(&state.config.read().await.output);
        let output = tokio::fs::canonicalize(output)
            .await
            .map_err(|_| "Missing output directory")?;
        let mut sources = Sources::default();
        for clip in &timeline.clips {
            sources.material(state, &output, clip.material_id).await?;
        }
        let fps = project_frame_rate(sources.materials.values().map(|m| m.fps), timeline.danmu);
        if !fps.is_finite() || fps <= 0.0 {
            return Err("Invalid project frame rate".into());
        }
        Ok(Self {
            id,
            saved,
            output,
            timeline,
            sources,
            fps,
        })
    }

    /// Project cues use the first frame at or after each boundary (midFrame
    /// in project-timeline.ts). Round neither the source time nor each clip's
    /// duration before accumulating offsets: existing cuts may be sub-frame.
    fn frame(&self, seconds: f64) -> u64 {
        (seconds * self.fps - EPSILON).ceil() as u64
    }

    fn view(&self, offset: usize, limit: usize, changed: Option<&[String]>) -> Value {
        let timeline = &self.timeline;
        let clips: Vec<_> = timeline.placed().iter().map(|placed| {
            let clip = placed.clip;
            let media = &self.sources.materials[&clip.material_id];
            let from = self.frame(placed.offset);
            json!({
                "id":clip.id, "material_id":clip.material_id, "volume":clip.volume,
                "from_frame":from, "duration_frames":self.frame(placed.offset + clip.duration()) - from,
                "source_start_frame": (clip.start * self.fps).round() as u64,
                "source_start_seconds":clip.start, "source_end_seconds":clip.end,
                "material_seconds":media.duration, "material_fps":media.fps, "has_audio":media.has_audio
            })
        }).collect();
        let (width, height) = self.sources.materials[&timeline.clips[0].material_id].dimensions;
        let (width, height) = timeline
            .render_settings
            .resolution
            .dimensions(width, height);
        let spans = visible_spans(timeline);
        let mut items = Vec::new();
        let mut total = 0;
        let mut include = |id: &String| {
            let index = total;
            total += 1;
            changed.map_or(index >= offset && index - offset < limit, |ids| {
                ids.contains(id)
            })
        };
        let mut push = |mut value: Value, span: Option<(f64, f64, f64)>| {
            if let Some((start, end, skip)) = span {
                value["from_frame"] = json!(self.frame(start));
                value["duration_frames"] = json!(self.frame(end) - self.frame(start));
                value["skip_frames"] = json!((skip * self.fps).round() as u64);
            } else {
                value["hidden"] = json!(true);
            }
            items.push(value);
        };
        for track in &timeline.tracks {
            for item in track.items.iter().filter(|item| include(&item.id)) {
                let mut value = json!(item);
                value["track_id"] = json!(track.id);
                if let Some(video) = item.video() {
                    value["source_start_frame"] =
                        json!((video.source_start * self.fps).round() as u64);
                    value["opacity"] = json!(video.opacity);
                }
                push(value, spans.get(&item.id).copied());
            }
        }
        for track in &timeline.audio_tracks {
            for item in track.items.iter().filter(|item| include(&item.id)) {
                let mut value = json!(item);
                value["track_id"] = json!(track.id);
                value["kind"] = json!("audio");
                value["source_start_frame"] = json!((item.source_start * self.fps).round() as u64);
                value["fade_in_frames"] = json!((item.fade_in * self.fps).round() as u64);
                value["fade_out_frames"] = json!((item.fade_out * self.fps).round() as u64);
                push(value, spans.get(&item.id).copied());
            }
        }
        for cue in timeline.subtitles.iter().filter(|cue| include(&cue.id)) {
            let mut value = json!(cue);
            value["kind"] = json!("subtitle");
            push(
                value,
                timeline
                    .subtitle_span(cue)
                    .map(|(start, end)| (start, end, 0.0)),
            );
        }
        json!({
            "id":self.id, "revision":revision(self.id, &self.saved, self.fps), "fps":self.fps,
            "width":width, "height":height, "danmu":timeline.danmu,
            "duration_frames":self.frame(timeline.duration()), "main_duration_frames":self.frame(timeline.main_duration()),
            "clips":clips, "items":items, "total_items":total
        })
    }
}

pub(in crate::mcp) async fn get(state: &State, args: &Value) -> Result<Value, String> {
    let args = Inspect::deserialize(args).map_err(|e| e.to_string())?;
    let limit = args.limit.unwrap_or(100);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(format!("limit must be between 1 and {MAX_PAGE}"));
    }
    let _operation = crate::material::output_operation().await;
    let composition = Composition::load(state, args.id).await?;
    Ok(composition.view(args.offset.unwrap_or(0), limit, None))
}

pub(in crate::mcp) async fn edit(state: &State, args: &Value) -> Result<Value, String> {
    let request = Request::deserialize(args).map_err(|e| e.to_string())?;
    if !(1..=MAX_EDITS).contains(&request.edits.len()) {
        return Err(format!("Provide 1 to {MAX_EDITS} edits"));
    }
    let dry_run = request.dry_run.unwrap_or(true);
    let _operation = crate::material::output_operation().await;
    let mut composition = Composition::load(state, request.id).await?;
    let Composition {
        id,
        saved,
        output,
        timeline,
        fps,
        sources,
    } = &mut composition;
    if request.revision != revision(*id, saved, *fps) {
        return Err(STALE.into());
    }
    sources.stickers(state, output, &request.edits).await?;
    let changed = changes::apply(timeline, *fps, sources, request.edits)?;
    sources.tracks(state, output, timeline).await?;
    sources.validate(timeline, &changed, *fps)?;
    if !dry_run {
        // Do not retry or rebase a validated plan on a different timeline.
        let next = timeline.to_json();
        let now = chrono::Local::now().to_rfc3339();
        if !state
            .db
            .replace_project_timeline(*id, saved, &next, &now)
            .await?
        {
            return Err(STALE.into());
        }
        *saved = next;
    }
    let mut view = composition.view(0, MAX_EDITS, Some(&changed));
    view["dry_run"] = json!(dry_run);
    view["edited_ids"] = json!(changed);
    Ok(view)
}
