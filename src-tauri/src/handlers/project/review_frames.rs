//! Read-only review of the saved cut. Seek only the source pictures on the
//! requested frames; never run a project export or populate its segment cache.
use super::*;
use crate::project::VideoOverlay;
use base64::{engine::general_purpose::STANDARD, Engine};
use native_overlay::cover::{Element, PreviewFrame};
use serde_json::Value;
use std::time::Duration;

mod auto;

const MAX_EDGE: u32 = 960;
const MAX_FRAMES: usize = 5;
const MAX_SOURCES: usize = 32;
const MAX_LAYERS: usize = 16;
const MAX_PIP: usize = 4;
const MAX_SOURCE_JPEG_BYTES: usize = 32 * 1024 * 1024;

// Match get_project_composition and project_subtitle_ass: half-open spans
// on the absolute project grid, never a sum of individually rounded lengths.
fn frame_at(time: f64, fps: f64) -> u64 {
    (time * fps - 1e-6).ceil() as u64
}

#[derive(Clone, Copy)]
struct Layout {
    size: (u32, u32),
    max_edge: u32,
    tiles: usize,
}

impl Layout {
    fn new((width, height): (u32, u32), automatic: bool) -> Self {
        let max_edge = if automatic { auto::EDGE } else { MAX_EDGE };
        let scale = (f64::from(max_edge) / f64::from(width.max(height))).min(1.);
        let resize = |side| (f64::from(side) * scale).round().max(1.) as u32;
        Self {
            size: (resize(width), resize(height)),
            max_edge,
            tiles: if automatic { auto::TILES } else { 1 },
        }
    }

    // A full sheet uses 4×6 landscape or 6×4 portrait tiles. Trim unused
    // rows and columns on the final sheet; only trailing cells can be blank.
    fn grid(self, count: usize) -> (u32, u32) {
        let columns = (count as u32).min(if self.size.0 >= self.size.1 { 4 } else { 6 });
        (columns, (count as u32).div_ceil(columns))
    }

    fn sheets(self, frames: &[u64]) -> Vec<Value> {
        frames
            .chunks(self.tiles)
            .map(|frames| {
                let (columns, rows) = self.grid(frames.len());
                json!({"columns":columns, "rows":rows, "frames":frames})
            })
            .collect()
    }
}

struct Sample {
    material: i64,
    time: f64,
    jpeg: Vec<u8>,
}

impl Sample {
    fn new(material: i64, time: f64) -> Self {
        Self {
            material,
            time,
            jpeg: Vec::new(),
        }
    }
}

enum Layer {
    Artwork(Arc<Element>),
    Video(VideoOverlay, Sample),
}

struct Scene {
    frame: u64,
    main: Option<Sample>,
    layers: Vec<Layer>,
}

impl Scene {
    fn plan(timeline: &Timeline, frames: &[u64], fps: f64) -> Result<Vec<Self>, String> {
        let clips = timeline.placed();
        let mut scenes: Vec<_> = frames
            .iter()
            .map(|&frame| {
                let main = clips.iter().find_map(|p| {
                    let span = frame_at(p.offset, fps)..frame_at(p.offset + p.clip.duration(), fps);
                    span.contains(&frame).then(|| {
                        let at = p.clip.start + (frame as f64 / fps - p.offset).max(0.);
                        Sample::new(p.clip.material_id, at)
                    })
                });
                Self {
                    frame,
                    main,
                    layers: Vec::new(),
                }
            })
            .collect();
        // Place the timeline once, not once per tile. Parse active artwork
        // only once too, even for a title visible throughout a long page.
        for p in timeline.placed_overlays() {
            let span = frame_at(p.start, fps)..frame_at(p.end, fps);
            let mut active = scenes
                .iter_mut()
                .filter(|s| span.contains(&s.frame))
                .peekable();
            if p.overlay.video().is_some_and(|v| v.opacity == 0.) || active.peek().is_none() {
                continue;
            }
            let artwork = saved_export::artwork(p.overlay)?.map(Arc::new);
            for scene in active {
                let frame = scene.frame;
                if scene.layers.len() >= MAX_LAYERS {
                    return Err(format!("Too many visible layers on frame {frame}"));
                }
                if let Some(video) = p.overlay.video() {
                    let videos = scene
                        .layers
                        .iter()
                        .filter(|l| matches!(l, Layer::Video(..)));
                    if videos.count() >= MAX_PIP {
                        return Err(format!(
                            "Too many picture-in-picture videos on frame {frame}"
                        ));
                    }
                    let at = video.source_start + p.skip + (frame as f64 / fps - p.start).max(0.);
                    scene.layers.push(Layer::Video(
                        video.clone(),
                        Sample::new(video.material_id, at),
                    ));
                } else if let Some(element) = &artwork {
                    scene.layers.push(Layer::Artwork(Arc::clone(element)));
                }
            }
        }
        Ok(scenes)
    }

    fn samples(&mut self) -> impl Iterator<Item = &mut Sample> {
        self.main
            .iter_mut()
            .chain(self.layers.iter_mut().filter_map(|layer| match layer {
                Layer::Video(_, sample) => Some(sample),
                Layer::Artwork(_) => None,
            }))
    }

    fn picture(
        &self,
        size: (u32, u32),
        sticker_png: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<PreviewFrame, String> {
        if cancelled() {
            return Err("Preview cancelled".into());
        }
        let main = self.main.as_ref().map(|sample| sample.jpeg.as_slice());
        let mut picture = PreviewFrame::new(size, main)?;
        for layer in &self.layers {
            if cancelled() {
                return Err("Preview cancelled".into());
            }
            match layer {
                Layer::Artwork(element) => {
                    picture.element(element, &mut *sticker_png)?;
                }
                Layer::Video(video, sample) => {
                    let p = &video.element;
                    picture.video(
                        &sample.jpeg,
                        (p.x as f32, p.y as f32),
                        p.width as f32,
                        p.rotation as f32,
                        video.opacity as f32,
                    )?;
                }
            }
        }
        Ok(picture)
    }
}

struct Source {
    path: PathBuf,
    probe: ffmpeg_utils::MediaProbe,
}

async fn load_source(
    state: &State,
    output: &Path,
    sources: &mut HashMap<i64, Source>,
    id: i64,
) -> Result<(), String> {
    if sources.contains_key(&id) {
        return Ok(());
    }
    if sources.len() >= MAX_SOURCES {
        return Err(format!(
            "Preview supports at most {MAX_SOURCES} video sources"
        ));
    }
    let row = state
        .db
        .get_video(id)
        .await
        .map_err(|_| format!("Unknown material {id}"))?;
    let path = saved_export::local_path(output, &row.file)?;
    let probe = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|_| format!("Cannot probe local material {id}"))?;
    let (w, h) = probe.display_dimensions;
    if w.min(h) == 0
        || w.max(h) > 8192
        || u64::from(w) * u64::from(h) > 16_777_216
        || !probe.metadata.duration.is_finite()
        || probe.metadata.duration <= 0.
    {
        return Err(format!(
            "Unsupported video dimensions or duration for material {id}"
        ));
    }
    sources.insert(id, Source { path, probe });
    Ok(())
}

async fn decode(
    state: &State,
    output: &Path,
    timeline: &Timeline,
    sources: &mut HashMap<i64, Source>,
    scenes: &mut [Scene],
    max_edge: u32,
) -> Result<(), String> {
    let mut groups = HashMap::<i64, Vec<&mut Sample>>::new();
    for sample in scenes.iter_mut().flat_map(Scene::samples) {
        groups.entry(sample.material).or_default().push(sample);
    }
    for &id in groups.keys() {
        load_source(state, output, sources, id).await?;
    }
    // The validator treats zero as unknown. Audio and off-frame PiPs contribute
    // spans but require no file access. Every sampled video was probed above.
    timeline.validate(
        |id| Some(sources.get(&id).map_or(0., |s| s.probe.metadata.duration)),
        |_| Some(0.),
    )?;
    let mut remaining = MAX_SOURCE_JPEG_BYTES;
    for (id, mut group) in groups {
        let source = &sources[&id];
        // A repeated clip or PiP can share both the input and decoded GOP
        // with other samples of this material, even in reverse request order.
        for batch in group.chunks_mut(10) {
            saved_export::check_file(output, &source.path)?;
            // Timeline validation permits a small overrun. Like the export's
            // tpad, hold the last picture instead of seeking beyond EOF.
            let last = (source.probe.metadata.duration - 0.001).max(0.);
            let times: Vec<_> = batch.iter().map(|s| s.time.min(last)).collect();
            let pictures =
                ffmpeg_utils::extract_local_jpeg_previews(&source.path, &times, Some(3), max_edge)
                    .await
                    .map_err(|e| format!("Cannot sample material {id}: {e}"))?;
            for (sample, jpeg) in batch.iter_mut().zip(pictures) {
                remaining = remaining
                    .checked_sub(jpeg.len())
                    .ok_or("Preview source pictures exceed 32 MiB")?;
                sample.jpeg = jpeg;
            }
        }
    }
    Ok(())
}

fn render(
    mut timeline: Timeline,
    scenes: Vec<Scene>,
    fps: f64,
    layout: Layout,
    output: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<(Vec<Value>, Vec<&'static str>), String> {
    let size = layout.size;
    let mut warnings = vec![
        "Downscaled JPEG review; source timing, colors and system fonts may differ from export.",
    ];
    if timeline.danmu {
        warnings
            .push("Danmu is enabled but not drawn. Frames use the composition's danmu frame rate.");
    }
    // Only shape cues that cover a requested frame. Keep the original anchors
    // and absolute times so trimming, styling and stacking match saved export.
    let cues = std::mem::take(&mut timeline.subtitles);
    for cue in cues {
        if cancelled() {
            return Err("Preview cancelled".into());
        }
        if let Some((start, end)) = timeline.subtitle_span(&cue) {
            let span = frame_at(start, fps)..frame_at(end, fps);
            if scenes.iter().any(|s| span.contains(&s.frame)) {
                if timeline.subtitles.len() >= 64.max(scenes.len()) || cue.text.len() > 8192 {
                    return Err("Too many or oversized subtitles on selected frames".into());
                }
                timeline.subtitles.push(cue);
            }
        }
    }
    let mut subtitles = crate::ffmpeg::project_subtitle_ass(&timeline, fps)?
        .map(|text| {
            let input = native_overlay::RenderInput {
                documents: vec![native_overlay::AssSource {
                    kind: native_overlay::SourceKind::Subtitle,
                    text,
                }],
                images: Vec::new(),
            };
            crate::ffmpeg::native_overlay::system_renderer(size.0, size.1, input)
        })
        .transpose()?;
    // An adjacent run often reuses the same graphic. Avoid repeatedly
    // rasterizing its SVG or opening its PNG. Keep at most one max-size
    // sticker's worth of encoded bytes, local to this request.
    let mut stickers = HashMap::<String, Vec<u8>>::new();
    let mut available = crate::handlers::sticker::MAX_STICKER_BYTES;
    let mut sticker_png = |src: &str| {
        if let Some(bytes) = stickers.get(src) {
            return Ok(bytes.clone());
        }
        let bytes = saved_export::sticker_png(output, src)?;
        if bytes.len() <= available {
            available -= bytes.len();
            stickers.insert(src.to_owned(), bytes.clone());
        }
        Ok(bytes)
    };
    let mut parts = Vec::with_capacity(scenes.len().div_ceil(layout.tiles));
    for chunk in scenes.chunks(layout.tiles) {
        let jpeg = if let [scene] = chunk {
            scene
                .picture(size, &mut sticker_png, &cancelled)?
                .jpeg(subtitles.as_mut(), scene.frame as f64 / fps)?
        } else {
            let (columns, rows) = layout.grid(chunk.len());
            let mut sheet = PreviewFrame::new((columns * size.0, rows * size.1), None)?;
            for (i, scene) in chunk.iter().enumerate() {
                let origin = (i as u32 % columns * size.0, i as u32 / columns * size.1);
                sheet.tile(
                    scene.picture(size, &mut sticker_png, &cancelled)?,
                    origin,
                    subtitles.as_mut(),
                    scene.frame as f64 / fps,
                )?;
            }
            sheet.jpeg(None, 0.)?
        };
        if jpeg.len() > 1024 * 1024 {
            return Err("Preview JPEG exceeds 1 MiB".into());
        }
        parts.push(json!({"type":"image", "mimeType":"image/jpeg", "data":STANDARD.encode(jpeg)}));
    }
    if subtitles.is_some_and(|s| s.missing_glyph_count() > 0) {
        warnings.push("Some subtitle glyphs are missing on this machine.");
    }
    Ok((parts, warnings))
}

pub(crate) async fn preview_project_frames(
    state: &State,
    id: i64,
    frames: Vec<u64>,
) -> Result<Value, String> {
    if !(1..=MAX_FRAMES).contains(&frames.len()) {
        return Err(format!("Expected 1 to {MAX_FRAMES} project frames"));
    }
    review(state, id, Request::Explicit(frames)).await
}

pub(crate) async fn auto_preview(state: &State, id: i64, page: usize) -> Result<Value, String> {
    review(state, id, Request::Automatic(page)).await
}

enum Request {
    Explicit(Vec<u64>),
    Automatic(usize),
}

async fn review(state: &State, id: i64, request: Request) -> Result<Value, String> {
    tokio::time::timeout(Duration::from_secs(30), preview(state, id, request))
        .await
        .map_err(|_| "Project preview timed out".to_string())?
}

async fn preview(state: &State, id: i64, request: Request) -> Result<Value, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS.acquire().await.map_err(|e| e.to_string())?;
    let operation = crate::material::output_operation().await;
    let saved = state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Unknown project {id}"))?;
    if saved.timeline.len() > 4 * 1024 * 1024 {
        return Err("Saved timeline too large for frame review".into());
    }
    let timeline = Timeline::parse(&saved.timeline)?;
    let overlays: usize = timeline.tracks.iter().map(|t| t.items.len()).sum();
    let sounds: usize = timeline.audio_tracks.iter().map(|t| t.items.len()).sum();
    if !(1..=256).contains(&timeline.clips.len())
        || timeline.subtitles.len() > 8192
        || overlays + sounds > 8192
    {
        return Err("Empty or overly complex project for frame review".into());
    }
    saved_export::check_structure(&timeline)?;
    let output = output_dir(state).await;
    let mut sources = HashMap::new();
    for clip in &timeline.clips {
        load_source(state, &output, &mut sources, clip.material_id).await?;
    }
    let fps = project_frame_rate(
        sources.values().map(|s| s.probe.metadata.fps),
        timeline.danmu,
    );
    if !(1.0..=60.).contains(&fps) {
        return Err("Unsupported project frame rate".into());
    }
    let revision = crate::project::timeline_revision(id, &saved.timeline, fps);
    let duration_frames = frame_at(timeline.duration(), fps);
    let automatic = matches!(request, Request::Automatic(_));
    let auto::Selection {
        frames,
        mut metadata,
        mut warnings,
    } = match request {
        Request::Explicit(frames) => auto::Selection {
            frames,
            metadata: json!({}),
            warnings: vec![],
        },
        Request::Automatic(page) => auto::select(&timeline, fps, duration_frames, page)?,
    };
    if frames.iter().any(|&frame| frame >= duration_frames) {
        return Err(format!(
            "Expected zero-based frames below {duration_frames}"
        ));
    }
    let first = &sources[&timeline.clips[0].material_id].probe;
    let canvas = hwaccel::output_dimensions_from_probe(first, Some(&timeline.render_settings));
    let layout = Layout::new(canvas, automatic);
    let mut scenes = Scene::plan(&timeline, &frames, fps)?;
    decode(
        state,
        &output,
        &timeline,
        &mut sources,
        &mut scenes,
        layout.max_edge,
    )
    .await?;

    // FFmpeg's workers interrupt on drop. The Skia worker checks its receiver
    // between layers and keeps its output read lock and slot until it stops.
    let (send, receive) = oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _guards = (operation, slot);
        let result = render(timeline, scenes, fps, layout, &output, || send.is_closed());
        let _ = send.send(result);
    });
    let (parts, render_warnings) = receive
        .await
        .map_err(|_| "Project preview worker failed")??;
    warnings.extend(render_warnings);
    if automatic {
        metadata["sheets"] = json!(layout.sheets(&frames));
    }
    metadata["project_id"] = json!(id);
    metadata["revision"] = json!(revision);
    metadata["fps"] = json!(fps);
    metadata["duration_frames"] = json!(duration_frames);
    metadata["width"] = json!(layout.size.0);
    metadata["height"] = json!(layout.size.1);
    metadata["frames"] = json!(frames);
    metadata["frame_count"] = json!(frames.len());
    metadata["warnings"] = json!(warnings);
    Ok(json!({"response":metadata, "parts":parts}))
}

#[cfg(test)]
mod tests;
