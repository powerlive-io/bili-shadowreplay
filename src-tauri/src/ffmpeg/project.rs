//! Render a project (切片) timeline into one video.
//!
//! The timeline is rendered in segments of up to a minute (see
//! `project_plan`), each by its own native media job, a few at a time, into a video
//! file and a WAV file of its sound. The videos are then joined without
//! encoding them again, and the sound is encoded once for the whole project.
//!
//! In a segment, every part of a clip is a separate input seeked with
//! a bounded input time range, so FFmpeg only decodes what is used when material is
//! hours long. Parts are normalized to one canvas, frame rate and audio
//! format, joined with `concat`, and then overlays, subtitles and danmaku are
//! drawn on them, in that order. Video overlays are inputs of their own like
//! clips, and their sound is mixed into the clips'. The frames carry project
//! time while they are drawn on, so the overlays' spans, the subtitles and the
//! danmaku apply unchanged in every segment.
//!
//! A project's segments are kept in its segment cache by a key of everything
//! they are made of, with times from their first frame. A later render uses
//! those it finds again, with edits elsewhere in the timeline that move them by
//! whole frames, and renders only the others.
//!
//! The sounds of the audio tracks are not part of the segments: they are mixed
//! into the joined sound while it is encoded, each read on from one place
//! however many segments it spans, so music plays on across them without a
//! seam, and editing them renders no segment again.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ::native_overlay::cover::{FrameEffect, MotionElement};
use futures::{stream, TryStreamExt};
use recorder::danmu::DanmuEntry;

use crate::danmu2ass::Danmu2AssOptions;
use crate::progress::progress_reporter::ProgressReporterTrait;
use crate::project::{ArtworkAnimation, ArtworkKeyframe, VideoCrop, VideoMotion, MAX_FPS};

use super::{
    danmu, hwaccel,
    project_plan::{plan_segments, PlanClip, SegmentLimits},
};

mod audio;
mod cache;
mod filter;
mod segment;

use audio::join_segments;
use cache::{
    clean_cache, digest, file_identity, overlay_image_name, segment_sound_name, segment_video_name,
    CacheKeep, RenderWorkspace,
};
use filter::{segment_overlays, shown_in_segment};
use segment::{AssDocument, Danmaku, NativeFonts, Render, SegmentProgress, Subtitles};

pub use cache::limit_segment_caches;
pub(crate) use filter::overlay_png_dimensions;

/// Output frame rate when no clip reports one.
const DEFAULT_FPS: f64 = 30.0;
const SEGMENT_LIMITS: SegmentLimits = SegmentLimits {
    seconds: 60.0,
    parts: 16,
};
/// Segments rendering at once. Encoders use several threads already, but the
/// filters drawing on the picture mostly one, and consumer GPUs allow only a
/// few encoding sessions.
const PARALLEL_SEGMENTS: usize = 2;
/// Inputs are read from this long before their in point: a decoder starting
/// there, as an AAC one does, first needs what comes before.
const PREROLL: f64 = 1.0;
/// A video overlay is read from at least this long before the end of its
/// file, so that its last frame is there to hold after the file ends.
const LAST_FRAME_MARGIN: f64 = 1.0;
/// Overlaps this short, from rounding, do not count.
const EPSILON: f64 = 1e-6;
/// The stage segments report their progress in.
const RENDER_STAGE: &str = "导出切片";
/// Part of every segment's key: change it with what a segment's graph draws,
/// so that segments rendered before are not used again.
/// 7: configurable canvas dimensions and normalized overlay scaling.
const RENDER_VERSION: u32 = 7;

pub struct RenderClip {
    /// The same however the timeline is edited around the clip.
    pub id: String,
    /// Empty for black and silence, as after the main track while overlays
    /// or sounds run on past it.
    pub path: PathBuf,
    /// In point within the file, in seconds.
    pub start: f64,
    pub duration: f64,
    pub has_audio: bool,
    /// Frame rate of the file, `0.0` when unknown.
    pub fps: f64,
    /// Length of the file's video, `0.0` when unknown.
    pub file_duration: f64,
    /// Of its sound, 0 to 1.
    pub volume: f64,
}

impl RenderClip {
    /// Black and silence for `duration`, after the clips of the main track.
    pub fn blank(duration: f64) -> Self {
        Self {
            id: "blank".to_string(),
            path: PathBuf::new(),
            start: 0.0,
            duration,
            has_audio: false,
            fps: 0.0,
            file_duration: 0.0,
            volume: 1.0,
        }
    }

    fn is_blank(&self) -> bool {
        self.path.as_os_str().is_empty()
    }

    /// How long the plan takes the clip to last at `fps`. Black after the
    /// clips, which end on a frame, lasts whole frames, at least one, so the
    /// project ends on a frame too.
    fn planned_duration(&self, fps: f64) -> f64 {
        if self.is_blank() {
            ((self.duration * fps - EPSILON).ceil().max(1.0)) / fps
        } else {
            self.duration
        }
    }
}

/// Something laid over the joined clips from `start` to `end`, project time.
pub struct RenderOverlay {
    pub start: f64,
    pub end: f64,
    pub layer: OverlayLayer,
}

pub enum OverlayLayer {
    /// A straight-alpha raster generated at each visible project frame.
    /// `element.x/y` are its center, `skip` the trimmed head in seconds.
    Motion {
        element: MotionElement,
        skip: f64,
    },
    /// A native full-canvas mask, not a uniformly scaled piece of artwork.
    Effect {
        effect: FrameEffect,
        skip: f64,
    },
    /// A PNG the editor drew, placed with its top left at `x`, `y`.
    Image {
        png: Vec<u8>,
        x: f64,
        y: f64,
        animation: ArtworkAnimation,
        keyframes: Vec<ArtworkKeyframe>,
        /// Hidden at the head of the anchor clip, before segment clipping.
        skip: f64,
    },
    Video(VideoLayer),
}

pub struct VideoLayer {
    pub path: PathBuf,
    /// In point within the file, in seconds.
    pub source_start: f64,
    /// A silent replay, including a hold at zero; None is an ordinary PiP.
    pub playback_rate: Option<f64>,
    pub crop: Option<VideoCrop>,
    /// Length of the file's video, `0.0` when unknown.
    pub duration: f64,
    pub has_audio: bool,
    /// Center on the 1920×1080 picture.
    pub x: f64,
    pub y: f64,
    /// The height follows the file's aspect ratio.
    pub width: f64,
    /// Degrees, clockwise.
    pub rotation: f64,
    /// Motion and its original project start, before any head trim.
    pub motion: Option<(VideoMotion, f64)>,
    /// 0 to 1.
    pub volume: f64,
    /// 0 to 1.
    pub opacity: f64,
}

/// Sound heard with the joined clips from `start` to `end`, project time.
pub struct RenderSound {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    /// Where in the file the sound heard at `start` is, in seconds.
    pub source_start: f64,
    /// Seek the file to it rather than read the file from its start: exact
    /// in a material, which is MP4, and quicker in one hours long.
    pub seek: bool,
    /// 0 to 1.
    pub volume: f64,
    /// Seconds it fades in over from `start`, and out over until `end`.
    pub fade_in: f64,
    pub fade_out: f64,
    /// Linear attenuation knots (project seconds, gain), empty when disabled.
    pub duck: Vec<(f64, f64)>,
}

impl RenderSound {
    pub(crate) fn from_placed(
        path: &Path,
        placed: &crate::project::PlacedAudio<'_>,
        dialogue: &crate::project::Dialogue,
    ) -> Self {
        let item = placed.item;
        Self {
            path: path.to_path_buf(),
            start: placed.start,
            end: placed.end,
            source_start: item.source_start + placed.skip,
            seek: item.material_id().is_some(),
            volume: item.volume,
            fade_in: item.fade_in,
            fade_out: item.fade_out,
            duck: if item.volume > 0.0 {
                dialogue.envelope(placed.start, placed.end, item.duck_db)
            } else {
                Vec::new()
            },
        }
    }
}

pub struct ProjectRender<'a> {
    pub clips: Vec<RenderClip>,
    /// The same frame grid used to prepare subtitles and map danmaku, even
    /// when no danmaku fall inside the clips.
    pub fps: f64,
    /// Drawn in order, so each covers those before it.
    pub overlays: Vec<RenderOverlay>,
    pub sounds: Vec<RenderSound>,
    /// App-generated ASS subset in project time, drawn by the same Skia renderer as preview.
    pub subtitle_ass: Option<String>,
    /// Font files the preview used for the subtitles.
    pub fonts_directory: Option<&'a Path>,
    /// Danmaku in project time; empty to burn none.
    pub danmus: Vec<DanmuEntry>,
    pub danmu_options: Danmu2AssOptions,
    pub render_settings: crate::project::RenderSettings,
    pub output: &'a Path,
    /// Where the project's segments are kept for later renders, which use
    /// those unchanged again. Without it they are rendered in a temporary
    /// folder.
    pub segment_cache: Option<&'a Path>,
}

pub(crate) fn output_fps(clips: &[RenderClip], danmu: bool) -> f64 {
    project_frame_rate(clips.iter().map(|clip| clip.fps), danmu)
}

/// Source times use the container clock. Audio may lead or outlast the video.
pub(crate) fn picture_end(probe: &ffmpeg_utils::MediaProbe) -> f64 {
    let offset = probe
        .video_start_time
        .zip(probe.container_start_time)
        .map_or(0., |(video, origin)| video - origin);
    (offset + probe.metadata.duration).min(probe.playback_duration())
}

/// The frame rate a project of clips whose files have `rates` is rendered at,
/// using the main track and the timeline's danmaku setting, not the number
/// of visible messages. The editor puts edits on these frames.
pub fn project_frame_rate(rates: impl IntoIterator<Item = f64>, danmu: bool) -> f64 {
    let fps = rates
        .into_iter()
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .fold(0.0, f64::max);
    let fps = if fps > 0.0 {
        fps.min(MAX_FPS)
    } else {
        DEFAULT_FPS
    };
    if danmu {
        danmu::danmu_output_fps(fps)
    } else {
        // Keep the usual rational rates (29.97, 59.94) exact enough for ffmpeg.
        (fps * 1000.0).round() / 1000.0
    }
}

/// Keep caller-created assets alive through all segment workers and renderers.
pub async fn render_project_with_resources<R: ProgressReporterTrait>(
    reporter: &R,
    job: ProjectRender<'_>,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
) -> Result<(), String> {
    let pipeline = hwaccel::get_render_pipeline(&job.render_settings).await;
    render_with_pipeline_and_resources(reporter, &job, SEGMENT_LIMITS, pipeline, resources).await?;
    Ok(())
}

/// How many segments a render had, and how many of them it found rendered.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RenderStats {
    segments: usize,
    reused: usize,
}

#[cfg(test)]
async fn render_in_segments<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
) -> Result<RenderStats, String> {
    let pipeline = hwaccel::get_render_pipeline(&job.render_settings).await;
    render_with_pipeline_and_resources(reporter, job, limits, pipeline, Vec::new()).await
}

#[cfg(test)]
async fn render_with_encoder<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
    encoder: &'static str,
) -> Result<RenderStats, String> {
    let pipeline = hwaccel::RenderPipeline::cpu(encoder);
    render_with_pipeline_and_resources(reporter, job, limits, pipeline, Vec::new()).await
}

async fn render_with_pipeline_and_resources<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
    mut pipeline: hwaccel::RenderPipeline,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
) -> Result<RenderStats, String> {
    job.render_settings.validate()?;
    if job.clips.is_empty() {
        return Err("时间轴上没有片段".to_string());
    }
    let fps = job.fps;
    let canvas = if let Some(first) = job.clips.iter().find(|clip| !clip.is_blank()) {
        hwaccel::output_dimensions(&first.path, Some(&job.render_settings)).await?
    } else {
        job.render_settings.resolution.dimensions(1920, 1080)
    };
    if pipeline.uses_gpu() {
        let mut sources = std::collections::HashSet::new();
        sources.extend(
            job.clips
                .iter()
                .filter(|clip| !clip.is_blank())
                .map(|clip| clip.path.clone()),
        );
        let end = job
            .clips
            .iter()
            .map(|clip| clip.planned_duration(fps))
            .sum();
        for shown in segment_overlays(&job.overlays, 0.0, end) {
            if let OverlayLayer::Video(layer) = &shown.overlay.layer {
                sources.insert(layer.path.clone());
            }
        }
        // CPU image/video overlay has already blended its pixels before the GPU
        // sees a frame. A final transfer conversion cannot recover mixed-TRC
        // layers. Pure clip concat and native Skia overlays keep per-frame TRC
        // and can use the shared sRGB conversion safely.
        let allow_srgb = job.overlays.is_empty();
        for source in sources {
            let supported = if allow_srgb {
                ffmpeg_utils::video_supports_gpu_sdr(&source).await?
            } else {
                ffmpeg_utils::video_is_sdr_bt709(&source).await?
            };
            if !supported {
                log::info!(
                    "Project source colour metadata selects the existing CPU composition backend"
                );
                pipeline = hwaccel::RenderPipeline::cpu(
                    hwaccel::get_cpu_render_encoder(&job.render_settings).await,
                );
                break;
            }
        }
    }
    let output = std::path::absolute(job.output).map_err(|error| error.to_string())?;
    // Assets live in the persistent cache or beside the export on a disk with
    // room for it. Native workers and renderers share their cleanup lifetime.
    let (directory, temporary) = match job.segment_cache {
        Some(cache) => {
            let cache = std::path::absolute(cache).map_err(|error| error.to_string())?;
            tokio::fs::create_dir_all(&cache)
                .await
                .map_err(|error| error.to_string())?;
            (cache, None)
        }
        None => {
            let temporary = tempfile::Builder::new()
                .prefix(".bili-project-")
                .tempdir_in(output.parent().ok_or("导出路径无效")?)
                .map_err(|error| error.to_string())?;
            (temporary.path().to_path_buf(), Some(temporary))
        }
    };
    let workspace = ffmpeg_utils::MediaResourceLease::new(RenderWorkspace {
        directory: directory.clone(),
        _temporary: temporary,
        _resources: resources,
    });
    let clips: Vec<PlanClip> = job
        .clips
        .iter()
        .map(|clip| PlanClip {
            id: &clip.id,
            duration: clip.planned_duration(fps),
        })
        .collect();
    let segments = plan_segments(&clips, fps, limits);

    let mut pictures = Vec::with_capacity(job.overlays.len());
    let mut files = HashMap::new();
    for clip in job.clips.iter().filter(|clip| !clip.is_blank()) {
        if !files.contains_key(&clip.path) {
            files.insert(clip.path.clone(), file_identity(&clip.path).await);
        }
    }
    for (index, overlay) in job.overlays.iter().enumerate() {
        match &overlay.layer {
            OverlayLayer::Motion { .. } => pictures.push(None),
            OverlayLayer::Effect { effect, .. } => {
                tokio::fs::write(directory.join(overlay_image_name(index)), effect.png()?)
                    .await
                    .map_err(|error| error.to_string())?;
                pictures.push(None);
            }
            OverlayLayer::Image { png, .. } => {
                tokio::fs::write(directory.join(overlay_image_name(index)), png)
                    .await
                    .map_err(|error| error.to_string())?;
                pictures.push(Some(digest(png)));
            }
            OverlayLayer::Video(layer) => {
                if !files.contains_key(&layer.path) {
                    files.insert(layer.path.clone(), file_identity(&layer.path).await);
                }
                pictures.push(None);
            }
        }
    }
    let subtitles = job.subtitle_ass.as_ref().map(|ass| Subtitles {
        document: AssDocument::parse(ass),
    });
    let danmaku = if !job.danmus.is_empty() {
        let images = danmu::prepare_danmu_layers(
            Some(reporter),
            &job.danmus,
            &job.danmu_options,
            &directory,
            crate::danmu2ass::DanmuCanvas::new(canvas),
        )
        .await?;
        let document = tokio::fs::read_to_string(directory.join("danmu.ass"))
            .await
            .map_err(|error| error.to_string())?;
        let mut pictures = HashMap::new();
        for image in &images {
            if !pictures.contains_key(&image.image.path) {
                let bytes = tokio::fs::read(&image.image.path)
                    .await
                    .map_err(|error| error.to_string())?;
                pictures.insert(image.image.path.clone(), digest(&bytes));
            }
        }
        Some(Danmaku {
            document: AssDocument::parse(&document),
            images,
            pictures,
        })
    } else {
        None
    };
    let native_fonts = if subtitles.is_some() {
        NativeFonts::load(job.fonts_directory).await?
    } else {
        NativeFonts::default()
    };
    let render = Render {
        job,
        directory: &directory,
        resource: Some(workspace.clone()),
        canvas,
        pipeline,
        files,
        pictures,
        subtitles,
        danmaku,
        native_fonts,
    };

    let keys: Vec<String> = segments
        .iter()
        .map(|segment| {
            let overlays = shown_in_segment(job, segment);
            render.key(segment, &overlays)
        })
        .collect();
    let total = segments.iter().map(|segment| segment.frames).sum::<u64>() as f64 / fps;
    let progress = SegmentProgress::new(reporter, segments.len(), total);
    // Each segment not rendered yet, once however often it is shown; every
    // key of this render is `seen`, the segments the cache keeps.
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    for (index, (segment, key)) in segments.iter().zip(&keys).enumerate() {
        let rendered = tokio::fs::try_exists(directory.join(segment_video_name(key)))
            .await
            .unwrap_or(false)
            && tokio::fs::try_exists(directory.join(segment_sound_name(key)))
                .await
                .unwrap_or(false);
        let first = seen.insert(key.as_str());
        if rendered || !first {
            progress
                .segment(index, segment.frames as f64 / fps)
                .finished()
                .await;
        } else {
            pending.push((index, segment, key));
        }
    }
    let stats = RenderStats {
        segments: segments.len(),
        reused: segments.len() - pending.len(),
    };
    log::info!(
        "Render project in {} segments, {} of them rendered before",
        stats.segments,
        stats.reused,
    );
    if job.segment_cache.is_some() {
        // Segments of other renders go before this one writes its own, so
        // that the cache never needs room for both.
        clean_cache(&directory, &seen, CacheKeep::BeforeRender).await;
    }
    stream::iter(pending.into_iter().map(Ok::<_, String>))
        .try_for_each_concurrent(PARALLEL_SEGMENTS, |(index, segment, key)| {
            let (render, progress) = (
                &render,
                progress.segment(index, segment.frames as f64 / fps),
            );
            async move {
                render.segment(index, segment, key, &progress).await?;
                progress.finished().await;
                Ok(())
            }
        })
        .await?;

    join_segments(
        reporter,
        &directory,
        (&segments, &keys),
        &job.sounds,
        fps,
        &output,
        workspace,
    )
    .await?;
    if job.segment_cache.is_some() {
        // The cache keeps what this render is made of: its segments, and the
        // danmaku images it would need to render them again.
        let images: HashSet<&std::ffi::OsStr> = render
            .danmaku
            .iter()
            .flat_map(|danmaku| &danmaku.images)
            .filter_map(|image| image.image.path.file_name())
            .collect();
        clean_cache(&directory, &seen, CacheKeep::AfterRender(&images)).await;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests;
