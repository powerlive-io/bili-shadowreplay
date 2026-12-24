//! Read-only review of a saved or staged cut. Seek only the source pictures on the
//! requested frames; never run a project export or populate its segment cache.
use super::*;
use crate::project::{timeline_frame as frame_at, ArtworkPose, TransitionFade, VideoPlacement};
use base64::{engine::general_purpose::STANDARD, Engine};
use native_overlay::cover::{Element, FrameEffect, PreviewFrame};
use serde_json::Value;
use std::time::Duration;

mod auto;
mod composition;
pub(super) mod story;
mod storyboard;
mod window;
pub(crate) use storyboard::inspect_material_story;
pub(crate) use window::{Window, MAX_WINDOW_FRAMES, MAX_WINDOW_SAMPLES};

const MAX_EDGE: u32 = 960;
const MAX_FRAMES: usize = 5;
const MAX_SOURCES: usize = 32;
const MAX_LAYERS: usize = 16;
const MAX_PIP: usize = 4;
const MAX_SOURCE_JPEG_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_TIMELINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Layout {
    output: (u32, u32),
    size: (u32, u32),
    max_edge: u32,
    tiles: usize,
}

impl Layout {
    fn new((width, height): (u32, u32), contact_sheet: bool) -> Self {
        let max_edge = if contact_sheet { auto::EDGE } else { MAX_EDGE };
        let scale = (f64::from(max_edge) / f64::from(width.max(height))).min(1.);
        let resize = |side| (f64::from(side) * scale).round().max(1.) as u32;
        Self {
            output: (width, height),
            size: (resize(width), resize(height)),
            max_edge,
            tiles: if contact_sheet { auto::TILES } else { 1 },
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
    canvas: bool,
    display_dimensions: (u32, u32),
}

impl Sample {
    fn new(material: i64, time: f64) -> Self {
        Self {
            material,
            time,
            jpeg: Vec::new(),
            canvas: false,
            display_dimensions: (0, 0),
        }
    }
}

enum Layer {
    Motion(Arc<native_overlay::cover::MotionElement>, f64, Arc<str>),
    Artwork(Arc<Element>, ArtworkPose, Arc<str>, bool),
    Effect(FrameEffect, f32),
    Video(
        VideoPlacement,
        f32,
        Option<crate::project::VideoCrop>,
        Sample,
    ),
}

struct Scene {
    frame: u64,
    main: Option<Sample>,
    backdrop: bool,
    layers: Vec<Layer>,
}

impl Scene {
    fn plan(timeline: &Timeline, frames: &[u64], fps: f64) -> Result<Vec<Self>, String> {
        timeline.validate_keyframes(fps)?;
        let mut scenes: Vec<_> = frames
            .iter()
            .map(|&frame| {
                let main = timeline
                    .main_picture(fps, frame)
                    .map(|(clip, at)| Sample::new(clip.material_id, at));
                Self {
                    frame,
                    main,
                    backdrop: false,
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
            let effect = p.overlay.frame_effect()?;
            let backdrop = matches!(&p.overlay.content,
                crate::project::OverlayContent::Sticker { element } if element["src"] == "effect:backdrop");
            let motion = p.overlay.motion_element()?.map(Arc::new);
            let id: Arc<str> = p.overlay.id.as_str().into();
            for scene in active {
                let frame = scene.frame;
                scene.backdrop |= backdrop;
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
                    let at = video.source_at(p.skip + (frame as f64 / fps - p.start).max(0.));
                    let placement = video.motion.map_or(video.element, |motion| {
                        motion.placement(&video.element, p.start - p.skip, p.end, frame, fps)
                    });
                    let sample = Sample::new(video.material_id, at);
                    scene.layers.push(Layer::Video(
                        placement,
                        video.opacity as f32,
                        video.crop,
                        sample,
                    ));
                } else if let Some(element) = &motion {
                    let origin = crate::project::motion_frame(p.start - p.skip, fps);
                    scene.layers.push(Layer::Motion(
                        Arc::clone(element),
                        (frame as i64 - origin) as f64 / fps,
                        id.clone(),
                    ));
                } else if let Some(effect) = effect {
                    let opacity = if effect.is_transition() {
                        TransitionFade::new(p.start - p.skip, p.end, fps).opacity(frame as i64)
                    } else {
                        1.
                    };
                    scene.layers.push(Layer::Effect(effect, opacity));
                } else if let Some(element) = &artwork {
                    let pose = p
                        .overlay
                        .artwork_pose(p.start - p.skip, p.end, frame as i64, fps);
                    scene.layers.push(Layer::Artwork(
                        Arc::clone(element),
                        pose,
                        id.clone(),
                        p.overlay.graphic_role.is_none()
                            && p.overlay.keyframes.is_empty()
                            && element.is_text(),
                    ));
                }
            }
        }
        Ok(scenes)
    }

    fn samples(&mut self) -> impl Iterator<Item = &mut Sample> {
        self.main
            .iter_mut()
            .chain(self.layers.iter_mut().filter_map(|layer| match layer {
                Layer::Video(_, _, _, sample) => Some(sample),
                Layer::Artwork(..) | Layer::Effect(..) | Layer::Motion(..) => None,
            }))
    }

    fn picture(
        &self,
        size: (u32, u32),
        review: &mut composition::Review<'_>,
        subtitles: Option<&mut native_overlay::Renderer>,
        time: f64,
        sticker_png: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<PreviewFrame, String> {
        if cancelled() {
            return Err("Preview cancelled".into());
        }
        let main = self.main.as_ref().map(|sample| sample.jpeg.as_slice());
        let mut picture = PreviewFrame::new(size, main)?;
        let mut artwork = Vec::new();
        // Also protect layers too faint to flag, and video inserts whose
        // contents aren't represented in the main-picture grid.
        let mut obstacles = Vec::new();
        // A dark graphic backing is not a black shot. Its text and motion
        // still participate in the rendered-box and subtitle checks below.
        let recording = self
            .main
            .as_ref()
            .filter(|sample| !sample.canvas && !self.backdrop);
        let grid = recording
            .map(|_| {
                picture
                    .luma()
                    .map(|pixels| composition::Grid::measure(size, &pixels))
            })
            .transpose()?;
        for layer in &self.layers {
            if cancelled() {
                return Err("Preview cancelled".into());
            }
            match layer {
                Layer::Motion(element, elapsed, id) => {
                    let bounds = picture.motion(element, *elapsed)?;
                    artwork.push(composition::Graphic {
                        id: id.clone(),
                        bounds,
                        busy: grid.as_ref().is_some_and(|grid| grid.busy(bounds)),
                        subtitle: false,
                        movable: false,
                    });
                }
                Layer::Effect(effect, opacity) => {
                    picture.effect(*effect, *opacity)?;
                    if *opacity > 0. {
                        obstacles.push([0., 0., 1., 1.]);
                    }
                }
                Layer::Artwork(element, pose, id, movable) => {
                    let bounds = picture.element(
                        element,
                        pose.scale as f32,
                        (pose.dx as f32, pose.dy as f32),
                        pose.opacity as f32,
                        pose.reveal as f32,
                        &mut *sticker_png,
                    )?;
                    if pose.opacity >= 0.5 {
                        let busy = grid.as_ref().is_some_and(|grid| grid.busy(bounds));
                        artwork.push(composition::Graphic {
                            id: id.clone(),
                            bounds,
                            busy,
                            subtitle: false,
                            movable: *movable,
                        });
                    } else if pose.opacity > 0. {
                        obstacles.push(bounds);
                    }
                }
                Layer::Video(p, opacity, crop, sample) => {
                    picture.video_region(
                        &sample.jpeg,
                        (p.x as f32, p.y as f32),
                        p.width as f32,
                        p.rotation as f32,
                        *opacity,
                        crop.map(|c| {
                            [c.left as f32, c.top as f32, c.right as f32, c.bottom as f32]
                        }),
                    )?;
                    obstacles.push(composition::video_bounds(
                        review.output,
                        p,
                        *crop,
                        sample.display_dimensions,
                    ));
                }
            }
        }
        let mask = match subtitles {
            Some(renderer) => picture.subtitles(renderer, time, !artwork.is_empty())?,
            None => Vec::new(),
        };
        if !artwork.is_empty() {
            review.check_layout(size, &mask, grid.as_ref(), &mut artwork);
            review.check_motion(self, size, &mask, grid.as_ref(), &artwork, &obstacles);
        }
        if let (Some(sample), Some(grid)) = (recording, grid) {
            review.sample(sample.material, sample.time, self.frame, grid);
        }
        review.artwork(self.frame, recording.map(|s| s.material), artwork);
        Ok(picture)
    }
}

struct Source {
    path: PathBuf,
    probe: ffmpeg_utils::MediaProbe,
    canvas: bool,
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
    let canvas = super::canvas::is_backing(&row);
    sources.insert(
        id,
        Source {
            path,
            probe,
            canvas,
        },
    );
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
        |id| Some(sources.get(&id).map_or(0., |s| s.probe.playback_duration())),
        |_| Some(0.),
    )?;
    for placed in timeline.placed_overlays() {
        if let Some(video) = placed.overlay.video() {
            if let Some(source) = sources.get(&video.material_id) {
                video.validate_replay(
                    placed.overlay.duration,
                    crate::ffmpeg::project::picture_end(&source.probe),
                )?;
                video.validate_crop(source.probe.display_dimensions)?;
            }
        }
    }
    let mut remaining = MAX_SOURCE_JPEG_BYTES;
    for (id, mut group) in groups {
        let source = &sources[&id];
        let first_picture = source
            .probe
            .video_start_time
            .zip(source.probe.container_start_time)
            .map_or(0., |(video, origin)| video - origin);
        let picture_end = crate::ffmpeg::project::picture_end(&source.probe);
        // A repeated clip or PiP can share both the input and decoded GOP
        // with other samples of this material, even in reverse request order.
        for batch in group.chunks_mut(10) {
            saved_export::check_file(output, &source.path)?;
            // Timeline validation permits a small overrun. Like the export's
            // tpad, hold the last picture instead of seeking beyond EOF.
            let last = (source.probe.playback_duration() - 0.001).max(0.);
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
                sample.canvas = source.canvas;
                sample.display_dimensions = source.probe.display_dimensions;
                // A held first/last picture is not a new observation.
                sample.time = sample.time.max(first_picture).min(picture_end);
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
    mut changes: Option<&mut window::Changes>,
    cancelled: impl Fn() -> bool,
) -> Result<(Vec<Value>, Vec<&'static str>, Value), String> {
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
    let mut review = composition::Review::new(layout.output, timeline.subtitle_style.as_ref());
    let mut picture = |scene: &Scene| {
        let mut picture = scene.picture(
            size,
            &mut review,
            subtitles.as_mut(),
            scene.frame as f64 / fps,
            &mut sticker_png,
            &cancelled,
        )?;
        if let Some(changes) = &mut changes {
            changes.add(picture.luma()?);
        }
        Ok::<_, String>(picture)
    };
    for chunk in scenes.chunks(layout.tiles) {
        let jpeg = if let [scene] = chunk {
            picture(scene)?.jpeg()?
        } else {
            let (columns, rows) = layout.grid(chunk.len());
            let mut sheet = PreviewFrame::new((columns * size.0, rows * size.1), None)?;
            for (i, scene) in chunk.iter().enumerate() {
                let origin = (i as u32 % columns * size.0, i as u32 / columns * size.1);
                sheet.tile(picture(scene)?, origin);
            }
            sheet.jpeg()?
        };
        if jpeg.len() > 1024 * 1024 {
            return Err("Preview JPEG exceeds 1 MiB".into());
        }
        parts.push(json!({"type":"image", "mimeType":"image/jpeg", "data":STANDARD.encode(jpeg)}));
    }
    if subtitles.is_some_and(|s| s.missing_glyph_count() > 0) {
        warnings.push("Some subtitle glyphs are missing on this machine.");
    }
    Ok((parts, warnings, review.report(fps)))
}

/// Only populated from a successful server-side edit, never from tool arguments.
pub(crate) struct Draft {
    pub preview_id: String,
    pub project_id: i64,
    pub base_revision: String,
    pub fps: f64,
    pub timeline: String,
    pub edited_ids: Vec<String>,
}

pub(crate) enum Request {
    Explicit(Vec<u64>),
    Automatic(usize),
    Window(Window),
}

pub(crate) async fn preview_project_frames(
    state: &State,
    id: i64,
    request: Request,
    draft: Option<&Draft>,
) -> Result<Value, String> {
    if matches!(&request, Request::Explicit(frames) if !(1..=MAX_FRAMES).contains(&frames.len())) {
        return Err(format!("Expected 1 to {MAX_FRAMES} project frames"));
    }
    if draft.is_some_and(|d| d.project_id != id) {
        return Err("Preview belongs to a different project; repeat the dry run".into());
    }
    tokio::time::timeout(Duration::from_secs(30), preview(state, id, request, draft))
        .await
        .map_err(|_| "Project preview timed out".to_string())?
}

async fn load_timeline(
    state: &State,
    output: &Path,
    sources: &mut HashMap<i64, Source>,
    raw: &str,
) -> Result<(Timeline, f64), String> {
    if raw.len() > MAX_TIMELINE_BYTES {
        return Err("Timeline too large for frame review".into());
    }
    let timeline = Timeline::parse(raw)?;
    let overlays: usize = timeline.tracks.iter().map(|t| t.items.len()).sum();
    let sounds: usize = timeline.audio_tracks.iter().map(|t| t.items.len()).sum();
    if !(1..=256).contains(&timeline.clips.len())
        || timeline.subtitles.len() > 8192
        || overlays + sounds > 8192
    {
        return Err("Empty or overly complex project for frame review".into());
    }
    saved_export::check_structure(&timeline)?;
    for clip in &timeline.clips {
        load_source(state, output, sources, clip.material_id).await?;
    }
    // A trial cut can remove the fastest clip. Reuse probes, not its base grid.
    let fps = project_frame_rate(
        timeline
            .clips
            .iter()
            .map(|c| sources[&c.material_id].probe.metadata.fps),
        timeline.danmu,
    );
    if !(1.0..=60.).contains(&fps) {
        return Err("Unsupported project frame rate".into());
    }
    Ok((timeline, fps))
}

async fn preview(
    state: &State,
    id: i64,
    request: Request,
    draft: Option<&Draft>,
) -> Result<Value, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS.acquire().await.map_err(|e| e.to_string())?;
    let operation = crate::material::output_operation().await;
    let saved = state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Unknown project {id}"))?;
    let output = output_dir(state).await;
    let mut sources = HashMap::new();
    let (mut timeline, mut fps) =
        load_timeline(state, &output, &mut sources, &saved.timeline).await?;
    let revision = crate::project::timeline_revision(id, &saved.timeline, fps);
    const STALE: &str =
        "Stale preview: timeline or fps changed; read the project and repeat the dry run";
    if let Some(draft) = draft {
        if draft.base_revision != revision {
            return Err(STALE.into());
        }
        (timeline, fps) = load_timeline(state, &output, &mut sources, &draft.timeline).await?;
        if fps != draft.fps {
            return Err(STALE.into());
        }
    }
    let duration_frames = frame_at(timeline.duration(), fps);
    let contact_sheet = !matches!(request, Request::Explicit(_));
    let mut changes = matches!(request, Request::Window(_)).then(window::Changes::default);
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
        Request::Window(window) => window.select(fps, duration_frames)?,
    };
    if frames.iter().any(|&frame| frame >= duration_frames) {
        return Err(format!(
            "Expected zero-based frames below {duration_frames}"
        ));
    }
    let first = &sources[&timeline.clips[0].material_id].probe;
    let canvas = hwaccel::output_dimensions_from_probe(first, Some(&timeline.render_settings));
    let layout = Layout::new(canvas, contact_sheet);
    let mut scenes = Scene::plan(&timeline, &frames, fps)?;
    let story_flags = story::flags(&timeline, fps, |id| sources[&id].canvas);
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
        let result = render(
            timeline,
            scenes,
            fps,
            layout,
            &output,
            changes.as_mut(),
            || send.is_closed(),
        );
        let _ = send.send((result, changes.map(window::Changes::report)));
    });
    let (result, change_hint) = receive.await.map_err(|_| "Project preview worker failed")?;
    let (parts, render_warnings, mut layout_review) = result?;
    layout_review["story_flags"] = Value::Array(story_flags);
    let windows = window::dark_cut_windows(
        &metadata["coverage"],
        &layout_review["dark_center_frames"],
        fps,
        duration_frames,
    );
    if !windows.is_empty() {
        layout_review["dark_cut_windows"] = Value::Array(windows);
        warnings.push("Dark sample near a cut. Inspect dark_cut_windows with window before saving; these are not detected black intervals.");
    }
    warnings.extend(render_warnings);
    if contact_sheet {
        metadata["sheets"] = json!(layout.sheets(&frames));
    }
    if let Some(hint) = change_hint {
        metadata["window"]["change_hint"] = hint;
    }
    metadata["project_id"] = json!(id);
    if let Some(draft) = draft {
        if state.db.get_project(id).await?.timeline != saved.timeline {
            return Err(STALE.into());
        }
        // Only saved frames have a revision eligible for sync evidence.
        metadata["dry_run"] = json!(true);
        metadata["preview_id"] = json!(draft.preview_id);
        metadata["base_revision"] = json!(revision);
    } else {
        metadata["revision"] = json!(revision);
    }
    metadata["fps"] = json!(fps);
    metadata["duration_frames"] = json!(duration_frames);
    metadata["width"] = json!(layout.size.0);
    metadata["height"] = json!(layout.size.1);
    metadata["frames"] = json!(frames);
    metadata["frame_count"] = json!(frames.len());
    metadata["layout_review"] = layout_review;
    metadata["warnings"] = json!(warnings);
    Ok(json!({"response":metadata, "parts":parts}))
}

#[cfg(test)]
mod tests;
