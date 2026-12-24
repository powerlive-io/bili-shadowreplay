//! Frame-based views and bounded edits of the editor's saved Timeline. The
//! frame rate belongs to the main track, not the source of an overlay.

mod changes;
mod dialogue;
mod explain;
mod graphics;
pub(in crate::mcp) mod rhythm;
mod schema;
mod splice;
mod subtitle_style;
#[cfg(test)]
mod tests;
mod zoom;

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::ffmpeg::project::{overlay_png_dimensions, project_frame_rate};
use crate::mcp::tools::ProjectPreview;
use crate::project::{
    timeline_revision as revision, AudioSource, OverlayContent, PlacedOverlay, Timeline,
    TIMELINE_VERSION,
};
use crate::state::State;
use changes::{Edit, Item};

pub(super) use schema::definitions;
pub(in crate::mcp) use splice::cut;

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

static CALLOUTS: LazyLock<Vec<String>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Callout {
        preset: String,
    }
    serde_json::from_str::<Vec<Callout>>(include_str!(
        "../../../../src/lib/components/cover/callouts.json"
    ))
    .expect("bundled callout manifest")
    .into_iter()
    .map(|item| item.preset)
    .collect()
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
        .chain(CALLOUTS.iter().map(|preset| format!("callout-{preset}")))
        .chain(
            crate::handlers::project::graphic_story::themes().flat_map(|theme| {
                crate::handlers::project::graphic_story::ART
                    .into_iter()
                    .map(move |art| format!("art-{theme}-{art}"))
            }),
        )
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
    graphic_template: Option<String>,
    explain: Option<crate::handlers::project::graphic_story::Explainer>,
    subtitle_style: Option<subtitle_style::Patch>,
    #[serde(default)]
    edits: Vec<Edit>,
}

struct Media {
    duration: f64,
    picture_end: f64,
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
    let probe = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|_| "Cannot probe library media")?;
    inspected_media(probe, recorded)
}

fn inspected_media(probe: ffmpeg_utils::MediaProbe, recorded: f64) -> Result<Media, String> {
    let playback = probe.playback_duration();
    let picture_end = crate::ffmpeg::project::picture_end(&probe);
    let meta = probe.metadata;
    // Unlike the UI's lazy migration, even probing a legacy row in a dry run
    // must not write anything. Do not guess a duration from whole seconds.
    let duration = if recorded > 0.0 {
        recorded.min(playback)
    } else {
        playback
    };
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Unknown source duration".into());
    }
    Ok(Media {
        duration,
        picture_end: picture_end.min(duration),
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
            // All bundled stickers have square view boxes.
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

    fn validate(
        &self,
        timeline: &Timeline,
        changed: Option<&[String]>,
        fps: f64,
    ) -> Result<(), String> {
        let edited = |id: &String| changed.is_none_or(|ids| ids.contains(id));
        let material = |id| self.materials.get(&id).map(|m| m.duration);
        let audio = |id| self.audio.get(&id).copied();
        timeline.validate(material, audio)?;
        timeline.validate_keyframes(fps)?;
        // The render validator tolerates half a second of padding for legacy
        // cuts and skips hidden items. New edits must fit their whole source,
        // allowing only the editor's 0.01 frame tolerance for rounded rates.
        let check = |id: &String, start: f64, duration: f64, limit: Option<f64>| {
            if edited(id)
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
                if video.playback_rate.is_some() {
                    let source = self
                        .materials
                        .get(&video.material_id)
                        .ok_or("Missing replay material")?;
                    video.validate_replay(overlay.duration, source.picture_end)?;
                    video.validate_crop(source.dimensions)?;
                    continue;
                }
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
                    if edited(&item.id)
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

/// The longest uncovered interval of the main track. A zero-width span
/// (a cut) interrupts a shot, but isn't a caption or graphic.
fn longest_gap(spans: &mut [(f64, f64)], length: f64) -> (f64, f64) {
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut cursor = 0.0_f64;
    let mut longest = (0.0, 0.0);
    for (start, end) in spans.iter().copied().chain([(length, length)]) {
        if start - cursor > longest.1 {
            longest = (cursor, start - cursor);
        }
        cursor = cursor.max(end);
    }
    longest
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
        crate::project::timeline_frame(seconds, self.fps)
    }

    /// Splitting a continuous shot into adjacent pieces is not a pacing edit.
    /// Count actual changes of source/time and visible accents, not source
    /// subtitles. These are review cues, never instructions to delete footage.
    fn editorial_checks(&self, overlays: &[PlacedOverlay<'_>], long_punch_ins: &[Value]) -> Value {
        let timeline = &self.timeline;
        let length = timeline.main_duration();
        let margin = (length * 0.1).min(5.0);
        let mut events = Vec::new();
        for pair in timeline.placed().windows(2) {
            let (left, right) = (pair[0].clip, pair[1].clip);
            if !left.continues_into(right, self.fps) {
                events.push((pair[1].offset, pair[1].offset));
            }
        }
        let cuts = events.len();
        let joins = dialogue::cut_dialogue(timeline, self.fps, &events);
        // Pacing and cue coverage are independent of packaging. Dropping an
        // emoji every few seconds must never make a long shot pass review.
        let shot = longest_gap(&mut events, length);
        let mut accents = 0;
        let mut interior = 0;
        let mut hard_to_read = Vec::new();
        for item in overlays {
            if item.start >= length || item.overlay.video().is_some_and(|v| v.opacity == 0.0) {
                continue;
            }
            accents += 1;
            if item.start >= margin && item.start < length - margin {
                interior += 1;
            }
            if let OverlayContent::Text { element } = &item.overlay.content {
                let text = element["content"].as_str().unwrap_or_default();
                let detail = element["card"]["detail"].as_str().unwrap_or_default();
                let chars = text
                    .chars()
                    .chain(detail.chars())
                    .filter(|c| !c.is_whitespace())
                    .count();
                let size = element["fontSize"].as_f64().unwrap_or(0.);
                if chars as f64 > 10. * (item.end - item.start) || (size > 0. && size < 36.) {
                    hard_to_read.push(&item.overlay.id);
                }
            }
            events.push((item.start, item.end.min(length)));
        }
        let longest = longest_gap(&mut events, length);
        json!({
            "cuts":cuts, "graphics":accents, "interior_graphics":interior,
            "longest_plain_from_frame":self.frame(longest.0),
            "longest_plain_seconds":(longest.1 * 100.).round() / 100.,
            "longest_shot_from_frame":self.frame(shot.0),
            "longest_shot_seconds":(shot.1 * 100.).round() / 100.,
            "hard_to_read_count":hard_to_read.len(),
            "hard_to_read_examples":hard_to_read.iter().take(5).collect::<Vec<_>>(),
            "early_text_matches":dialogue::early_text_matches(timeline, self.fps),
            "cut_dialogue":joins,
            "long_punch_ins":long_punch_ins,
            "review_pacing":shot.1 >= 20.0 || (length >= 15.0 && cuts == 0)
        })
    }

    /// Factual checks on the whole composition, including cues outside this
    /// page. A gap in captions is not evidence of silence or a bad edit.
    fn quality_checks(&self) -> Value {
        let timeline = &self.timeline;
        let clips: HashMap<_, _> = timeline
            .placed()
            .into_iter()
            .map(|p| (&p.clip.id, p))
            .collect();
        let overlays = timeline.placed_overlays();
        let mut zooms = zoom::Review::default();
        for p in &overlays {
            if let Some(anchor) = clips.get(&p.overlay.clip_id) {
                zooms.inspect(self, p, anchor.clip);
            }
        }
        let mut visible = 0;
        let mut local_asr_cues = 0;
        let mut truncated = 0;
        let mut examples = Vec::new();
        let mut dialogue = Vec::new();
        let mut covered = HashSet::new();
        for cue in &timeline.subtitles {
            let Some(p) = clips.get(&cue.clip_id) else {
                continue;
            };
            let clip = p.clip;
            if cue.end <= clip.start || cue.start >= clip.end || cue.text.trim().is_empty() {
                continue;
            }
            covered.insert(&clip.id);
            dialogue.push((
                p.offset + cue.start.max(clip.start) - clip.start,
                p.offset + cue.end.min(clip.end) - clip.start,
            ));
            visible += 1;
            if cue.local_asr.is_some() {
                local_asr_cues += 1;
            }
            if cue.truncated_by(clip, self.fps) {
                truncated += 1;
                if examples.len() < 5 {
                    examples.push(&cue.id);
                }
            }
        }
        let gap = longest_gap(&mut dialogue, timeline.main_duration());
        // longest_gap sorts the visible spans; count their union, not hidden
        // handles or the same instant twice under overlapping subtitles.
        let mut until: f64 = 0.;
        let mut captioned = 0.;
        for (start, end) in dialogue {
            captioned += (end - start.max(until)).max(0.);
            until = until.max(end);
        }
        let unverified: Vec<_> = timeline
            .clips
            .iter()
            .filter(|c| !covered.contains(&c.id))
            .map(|c| &c.id)
            .collect();
        let silent = timeline
            .clips
            .iter()
            .filter(|clip| {
                clip.volume == 0.0 || !self.sources.materials[&clip.material_id].has_audio
            })
            .map(|clip| &clip.id)
            .collect::<Vec<_>>();
        json!({
            "visible_subtitles":visible, "truncated_subtitles":truncated,
            "zoom_crop_count":zooms.count, "zoom_crops":zooms.crops,
            "captioned_seconds":(captioned*100.).round()/100.,
            "local_asr_cues":local_asr_cues,
            "clips_without_cues":unverified,
            "longest_uncaptioned_from_frame":self.frame(gap.0),
            "longest_uncaptioned_seconds":(gap.1*100.).round()/100.,
            "truncated_cue_examples":examples, "clips_without_original_sound":silent,
            "frames_past_main_video":self.frame(timeline.duration()).saturating_sub(self.frame(timeline.main_duration())),
            "editorial":self.editorial_checks(&overlays, &zooms.long_punch_ins)
        })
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
                    if video.playback_rate.is_some() {
                        if let Some(&(start, _, skip)) = spans.get(&item.id) {
                            // A quarter-speed head cut can leave a fractional source frame.
                            let into = (self.frame(start) as f64 / self.fps - start).max(0.);
                            value["visible_source_start_seconds"] =
                                json!(video.source_at(skip + into));
                        }
                    }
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
                value["duck_db"] = json!(item.duck_db);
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
            "graphic_template":timeline.graphic_template,
            "subtitle_style":subtitle_style::view(timeline.subtitle_style.as_ref()),
            "duration_frames":self.frame(timeline.duration()), "main_duration_frames":self.frame(timeline.main_duration()),
            "clips":clips, "items":items, "total_items":total,
            "quality_checks":self.quality_checks()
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

pub(in crate::mcp) async fn edit(
    state: &State,
    args: &Value,
    guard_dialogue: bool,
) -> Result<(Value, Option<ProjectPreview>), String> {
    let request = Request::deserialize(args).map_err(|e| e.to_string())?;
    if request.explain.is_some()
        && (args.get("edits").is_some()
            || request.subtitle_style.is_some()
            || request.graphic_template.is_some())
    {
        return Err("Use explain alone, without edits, graphic_template or subtitle_style".into());
    }
    if request.edits.len() > MAX_EDITS
        || (request.edits.is_empty()
            && request.explain.is_none()
            && request.subtitle_style.is_none()
            && request.graphic_template.is_none())
    {
        return Err(format!(
            "Provide explain alone or graphic_template, subtitle_style and/or 1 to {MAX_EDITS} edits"
        ));
    }
    let _operation = crate::material::output_operation().await;
    let composition = Composition::load(state, request.id).await?;
    apply_edits(state, composition, request, guard_dialogue).await
}

async fn apply_edits(
    state: &State,
    mut composition: Composition,
    request: Request,
    guard_dialogue: bool,
) -> Result<(Value, Option<ProjectPreview>), String> {
    let dry_run = request.dry_run.unwrap_or(true);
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
    if let Some(explain) = request.explain {
        let (changed, report) = explain::insert(timeline, *fps, sources, explain).await?;
        let (mut view, preview) = finish_edit(state, composition, dry_run, Some(changed)).await?;
        view["explain"] = report;
        return Ok((view, preview));
    }
    if let Some(style) = request.subtitle_style {
        timeline.subtitle_style = Some(style.apply(timeline.subtitle_style.as_ref())?);
    }
    let switch = request.graphic_template.is_some();
    if let Some(name) = request.graphic_template {
        timeline.graphic_template = Some(name);
    }
    sources.stickers(state, output, &request.edits).await?;
    // Material need not occur on the main track. Probe before resolving
    // fitted placement, but keep the project's frame rate main-track-only.
    for edit in &request.edits {
        if let Some(Item::Video {
            material_id: Some(id),
            playback_rate: Some(_),
            ..
        }) = &edit.item
        {
            sources.material(state, output, *id).await?;
        }
    }
    let changed = changes::apply(timeline, *fps, sources, request.edits, guard_dialogue)?;
    // Resolve after all operations: an edit may shorten a title for the new
    // preset, or remove it altogether. Keep edited_ids in request order.
    let restyled = graphics::resolve(timeline, &changed, switch, *fps)?;
    let (mut view, preview) = finish_edit(state, composition, dry_run, Some(changed)).await?;
    if switch {
        view["restyled_count"] = json!(restyled);
    }
    Ok((view, preview))
}

/// None means a structural edit: check all sources, show the first page of
/// timed items and report the resulting main-track ids in playback order.
async fn finish_edit(
    state: &State,
    mut composition: Composition,
    dry_run: bool,
    changed: Option<Vec<String>>,
) -> Result<(Value, Option<ProjectPreview>), String> {
    let Composition {
        id,
        saved,
        output,
        timeline,
        fps,
        sources,
    } = &mut composition;
    sources.tracks(state, output, timeline).await?;
    sources.validate(timeline, changed.as_deref(), *fps)?;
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
    let mut view = composition.view(0, MAX_EDITS, changed.as_deref());
    let changed = changed.unwrap_or_else(|| {
        composition
            .timeline
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect()
    });
    view["dry_run"] = json!(dry_run);
    view["edited_ids"] = json!(changed);
    let preview = dry_run.then(|| ProjectPreview {
        timeline: composition.timeline.to_json(),
        edited_ids: changed,
    });
    Ok((view, preview))
}
