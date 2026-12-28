use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;

use crate::danmu2ass::ImageDanmu;
use crate::progress::progress_reporter::{ProgressReporterTrait, StageProgress};
use crate::project::{motion_frame, ArtworkAnimation};

use super::super::{
    hwaccel,
    native_overlay::{image_events, run_overlay_plan_with_sources, OverlaySpec},
    project_plan::{Segment, SAMPLE_RATE},
    runner::{
        first_stream_graph_inputs, run_native_media_with_sources, ProgressMode, ProgressTotal,
        TempArtifact,
    },
};
use super::cache::{digest, overlay_image_name, segment_sound_name, segment_video_name};
use super::filter::{
    artwork_scale, concat_filter_for_canvas, mix_filter, native_overlay_filter,
    overlay_filter_for_canvas, part_input, segment_danmaku, shown_in_segment, volume_filter,
    SegmentOverlay,
};
use super::{OverlayLayer, ProjectRender, EPSILON, RENDER_STAGE, RENDER_VERSION};

// The command-based path formatted input times to six decimal places before
// FFmpeg parsed them. Retain the same microsecond boundaries in typed plans.
fn input_time(seconds: f64) -> Result<f64, String> {
    format!("{seconds:.6}")
        .parse()
        .map_err(|error| format!("Invalid project time: {error}"))
}

pub(super) fn seeked_input(
    path: &Path,
    seek: Option<f64>,
    duration: f64,
) -> Result<ffmpeg_utils::MediaInput, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let mut input = ffmpeg_utils::MediaInput::file(path);
    input.seek = seek
        .map(|seconds| {
            input_time(seconds).map(|seconds| ffmpeg_utils::InputSeek {
                seconds,
                accurate: true,
            })
        })
        .transpose()?;
    input.duration = Some(input_time(duration)?);
    Ok(input)
}

/// How far a segment has rendered, and how fast while it renders.
#[derive(Clone, Copy, Default)]
struct Rendered {
    seconds: f64,
    speed: Option<f64>,
}

/// Reports the segments rendering at once as one stage of the whole project.
#[derive(Clone)]
pub(super) struct SegmentProgress<'a, R> {
    reporter: &'a R,
    segments: Arc<Mutex<Vec<Rendered>>>,
    total: f64,
    /// The segment this reports, and its length.
    index: usize,
    length: f64,
}

impl<'a, R: ProgressReporterTrait> SegmentProgress<'a, R> {
    pub(super) fn new(reporter: &'a R, segments: usize, total: f64) -> Self {
        Self {
            reporter,
            segments: Arc::new(Mutex::new(vec![Rendered::default(); segments])),
            total,
            index: 0,
            length: 0.0,
        }
    }

    pub(super) fn segment(&self, index: usize, length: f64) -> Self {
        Self {
            index,
            length,
            ..self.clone()
        }
    }

    /// Note how far this segment is, and return how far all are together
    /// and how fast those rendering go.
    fn record(&self, seconds: f64, speed: Option<f64>) -> Rendered {
        let mut segments = self.segments.lock().unwrap_or_else(PoisonError::into_inner);
        segments[self.index] = Rendered {
            seconds: seconds.min(self.length),
            speed,
        };
        let speeds: Vec<f64> = segments
            .iter()
            .filter_map(|segment| segment.speed)
            .collect();
        Rendered {
            seconds: segments.iter().map(|segment| segment.seconds).sum(),
            speed: (!speeds.is_empty()).then(|| speeds.iter().sum()),
        }
    }

    pub(super) async fn finished(&self) {
        self.progress(StageProgress {
            stage: RENDER_STAGE.to_string(),
            processed: self.length,
            total: Some(self.length),
            speed: None,
        })
        .await;
    }
}

#[async_trait]
impl<R: ProgressReporterTrait> ProgressReporterTrait for SegmentProgress<'_, R> {
    async fn update(&self, content: &str) {
        self.reporter.update(content).await;
    }

    async fn progress(&self, progress: StageProgress) {
        let all = self.record(progress.processed, progress.speed);
        self.reporter
            .progress(StageProgress {
                stage: progress.stage,
                processed: all.seconds,
                total: Some(self.total),
                speed: all.speed,
            })
            .await;
    }

    // The export reports its end, not each segment.
    async fn finish(&self, _success: bool, _message: &str) {}
}

/// An ASS document: its events with their times, and the rest of it.
pub(super) struct AssDocument {
    /// Everything but the events, in order.
    header: String,
    pub(super) events: Vec<AssEvent>,
}

pub(super) struct AssEvent {
    pub(super) start: f64,
    pub(super) end: f64,
    /// The line as written.
    line: String,
    /// The line without its times: what it shows.
    pub(super) content: String,
}

/// Seconds of an ASS time, `H:MM:SS.CC`.
fn ass_time(value: &str) -> Option<f64> {
    let mut parts = value.trim().split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    let hours: f64 = hours.parse().ok()?;
    let minutes: f64 = minutes.parse().ok()?;
    let seconds: f64 = seconds.parse().ok()?;
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

impl AssDocument {
    pub(super) fn parse(text: &str) -> Self {
        let mut header = String::new();
        let mut events = Vec::new();
        let mut in_events = false;
        // Where Start and End are among an event's fields, and how many there are.
        let mut fields: Option<(usize, usize, usize)> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_events = trimmed.eq_ignore_ascii_case("[Events]");
            } else if in_events {
                if let Some(format) = trimmed.strip_prefix("Format:") {
                    let names: Vec<&str> = format.split(',').map(str::trim).collect();
                    let position = |name: &str| {
                        names
                            .iter()
                            .position(|field| field.eq_ignore_ascii_case(name))
                    };
                    fields = position("Start")
                        .zip(position("End"))
                        .map(|(start, end)| (start, end, names.len()));
                } else if let (Some(dialogue), Some((start, end, count))) =
                    (trimmed.strip_prefix("Dialogue:"), fields)
                {
                    let values: Vec<&str> = dialogue.trim_start().splitn(count, ',').collect();
                    let time = |index: usize| values.get(index).and_then(|value| ass_time(value));
                    if let (Some(from), Some(to)) = (time(start), time(end)) {
                        let content: Vec<&str> = values
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| *index != start && *index != end)
                            .map(|(_, value)| *value)
                            .collect();
                        events.push(AssEvent {
                            start: from,
                            end: to,
                            line: line.to_string(),
                            content: content.join(","),
                        });
                        continue;
                    }
                }
            }
            header.push_str(line);
            header.push('\n');
        }
        Self { header, events }
    }

    /// The events shown during project time `start..end`.
    pub(super) fn during(&self, start: f64, end: f64) -> impl Iterator<Item = &AssEvent> {
        self.events
            .iter()
            .filter(move |event| event.start < end && event.end > start)
    }

    /// The document with only the events shown during `start..end`.
    pub(super) fn excerpt(&self, start: f64, end: f64) -> String {
        let mut text = self.header.clone();
        for event in self.during(start, end) {
            text.push_str(&event.line);
            text.push('\n');
        }
        text
    }

    /// Note in `key` what the document shows on `frames` frames from project
    /// time `start`: for each event what it shows on which of them, and the
    /// header with the styles they use, if any is shown.
    pub(super) fn describe(&self, key: &mut String, start: f64, fps: f64, frames: u64) {
        // The first frame at or after `time`.
        let frame = |time: f64| {
            let frame = ((time - start) * fps - EPSILON).ceil().max(0.0) as u64;
            frame.min(frames)
        };
        let mut shown = String::new();
        for event in self.during(start, start + frames as f64 / fps) {
            let (first, last) = (frame(event.start), frame(event.end));
            if first < last {
                let _ = writeln!(shown, "{first} {last} {}", event.content);
            }
        }
        if !shown.is_empty() {
            key.push_str(&self.header);
            key.push_str(&shown);
        }
    }
}

pub(super) struct Subtitles {
    pub(super) document: AssDocument,
}

pub(super) struct Danmaku {
    pub(super) document: AssDocument,
    /// Image danmaku of the whole project.
    pub(super) images: Vec<ImageDanmu>,
    /// A digest of each image's file.
    pub(super) pictures: HashMap<PathBuf, String>,
}

/// What the system font files of the generated subtitles' family are now.
/// They are drawn through the system font manager, as the preview draws them;
/// the files only tell when an installed font changes, so that cached
/// segments are rendered again.
#[derive(Default)]
pub(super) struct NativeFonts {
    pub(super) identity: String,
}

impl NativeFonts {
    pub(super) async fn load(directory: Option<&Path>) -> Result<Self, String> {
        let Some(directory) = directory else {
            return Ok(Self::default());
        };
        let mut entries = tokio::fs::read_dir(directory)
            .await
            .map_err(|error| error.to_string())?;
        let mut paths = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| error.to_string())?
        {
            let path = entry.path();
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default();
            if matches!(
                extension.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            ) {
                paths.push(std::path::absolute(path).map_err(|error| error.to_string())?);
            }
        }
        paths.sort();
        let mut identity = String::new();
        for path in &paths {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|error| error.to_string())?;
            // Temporary font directories can change between otherwise identical renders.
            let _ = writeln!(identity, "{}", digest(&bytes));
        }
        Ok(Self { identity })
    }
}

/// What the segments of one render share.
pub(super) struct Render<'a> {
    pub(super) job: &'a ProjectRender<'a>,
    /// Absolute directory containing cached segments and graph resources.
    pub(super) directory: &'a Path,
    pub(super) resource: Option<ffmpeg_utils::MediaResourceLease>,
    pub(super) canvas: (u32, u32),
    pub(super) pipeline: hwaccel::RenderPipeline,
    /// What each input file is now, by path.
    pub(super) files: HashMap<PathBuf, String>,
    /// A digest of each overlay's picture, by its index.
    pub(super) pictures: Vec<Option<String>>,
    pub(super) subtitles: Option<Subtitles>,
    pub(super) danmaku: Option<Danmaku>,
    pub(super) native_fonts: NativeFonts,
}

impl Render<'_> {
    fn file(&self, path: &Path) -> &str {
        self.files.get(path).map_or("", String::as_str)
    }

    /// The key of `segment`: everything its files are made of, with times
    /// from its first frame, so that it is the same for the segment moved by
    /// whole frames and its files are used again.
    pub(super) fn key(&self, segment: &Segment, overlays: &[SegmentOverlay]) -> String {
        let (job, fps) = (self.job, self.job.fps);
        let start = segment.start(fps);
        let mut key = format!(
            "{RENDER_VERSION} {fps} {} {}\n{} {}\n",
            self.pipeline.encoder,
            hwaccel::project_quality_args(self.pipeline.encoder, &job.render_settings).join(" "),
            segment.frames,
            segment.samples,
        );
        let _ = writeln!(
            key,
            "{}",
            serde_json::to_string(&job.render_settings).unwrap()
        );
        let _ = writeln!(key, "canvas {} {}", self.canvas.0, self.canvas.1);
        let _ = writeln!(
            key,
            "native {} {}",
            ::native_overlay::RENDERER_VERSION,
            self.pipeline.cache_identity(),
        );
        for part in &segment.parts {
            let clip = &job.clips[part.clip];
            let _ = write!(
                key,
                "clip {} {:.6} {:.6} {} {} {}",
                self.file(&clip.path),
                clip.start + part.skip,
                clip.file_duration,
                clip.has_audio,
                part.frames,
                part.samples,
            );
            // Only when turned down, so keys from before clips had a volume
            // stay the same.
            if clip.volume != 1.0 {
                let _ = write!(key, " {}", volume_filter(clip.volume));
            }
            key.push('\n');
        }
        for shown in overlays {
            let (from, to) = (shown.start - start, shown.end - start);
            let _ = match &shown.overlay.layer {
                OverlayLayer::Motion { element, skip } => {
                    let frames = shown.frames(fps);
                    let first = segment.first_frame as i64;
                    writeln!(
                        key,
                        "motion-bgra-v2 {} {} {} {}",
                        serde_json::to_string(element).unwrap(),
                        shown.motion_phase(*skip, fps),
                        frames.start - first,
                        frames.end - first,
                    )
                }
                OverlayLayer::Effect { effect, skip } => {
                    let first = motion_frame(start, fps);
                    writeln!(
                        key,
                        "effect-v1 {effect:?} {} {} {} {}",
                        motion_frame(shown.overlay.start - skip, fps) - first,
                        motion_frame(shown.overlay.end, fps) - first,
                        motion_frame(shown.start, fps) - first,
                        motion_frame(shown.end, fps) - first,
                    )
                }
                OverlayLayer::Image {
                    x,
                    y,
                    animation,
                    keyframes,
                    skip,
                    ..
                } => {
                    let _ = write!(
                        key,
                        "picture {from:.6} {to:.6} {} {x} {y}",
                        self.pictures[shown.index].as_deref().unwrap_or_default(),
                    );
                    if !keyframes.is_empty() {
                        let _ = write!(key, " keyframes-v2 {keyframes:?}");
                    }
                    if !keyframes.is_empty() || *animation != ArtworkAnimation::None {
                        let first = motion_frame(start, fps);
                        let _ = write!(
                            key,
                            " artwork-v1 {animation:?} {} {} {} {}",
                            motion_frame(shown.overlay.start - skip, fps) - first,
                            motion_frame(shown.overlay.end, fps) - first,
                            motion_frame(shown.start, fps) - first,
                            motion_frame(shown.end, fps) - first,
                        );
                    }
                    writeln!(key)
                }
                OverlayLayer::Video(layer) => {
                    let _ = write!(
                        key,
                        "video {from:.6} {to:.6} {} {:.6} {:.6} {} {} {} {} {} {}",
                        self.file(&layer.path),
                        shown.source_start(layer),
                        layer.duration,
                        layer.has_audio,
                        layer.x,
                        layer.y,
                        layer.width,
                        layer.rotation,
                        layer.volume,
                    );
                    if let Some(rate) = layer.playback_rate {
                        let _ = write!(
                            key,
                            " replay-v1 {rate} {:?} {} {}",
                            layer.crop,
                            motion_frame(from, fps),
                            motion_frame(to, fps)
                        );
                    }
                    // Only when see-through, so keys from before overlays had
                    // an opacity stay as they were.
                    if layer.opacity != 1.0 {
                        let _ = write!(key, " opacity {}", layer.opacity);
                    }
                    if let Some((motion, origin)) = layer.motion {
                        // Even a segment entirely inside the span needs its
                        // distance to both original edges, not the clipped ones.
                        let _ = write!(
                            key,
                            " motion {motion:?} {} {}",
                            motion_frame(origin - start, fps),
                            motion_frame(shown.overlay.end - start, fps),
                        );
                    }
                    writeln!(key)
                }
            };
        }
        // Only the generated subtitles' family is known; danmaku text is
        // drawn with the system fonts the same way and needs no files here.
        let native_text = self.subtitles.as_ref().is_some_and(|subtitles| {
            subtitles
                .document
                .during(start, segment.end(fps))
                .next()
                .is_some()
        });
        if native_text {
            key.push_str(&self.native_fonts.identity);
        }
        if let Some(subtitles) = &self.subtitles {
            key.push_str("subtitles\n");
            subtitles
                .document
                .describe(&mut key, start, fps, segment.frames);
        }
        if let Some(danmaku) = &self.danmaku {
            let options = &job.danmu_options;
            let _ = writeln!(key, "danmaku {} {}", options.font_size, options.opacity);
            danmaku
                .document
                .describe(&mut key, start, fps, segment.frames);
            for image in segment_danmaku(&danmaku.images, start, segment.end(fps)) {
                // By its first frame, like the text: its time is rounded to
                // the millisecond.
                let frame = ((image.start - start) * fps - EPSILON).ceil();
                let _ = writeln!(
                    key,
                    "{frame} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {}",
                    image.end - image.start,
                    image.from,
                    image.to,
                    image.top,
                    image.image.width,
                    image.image.height,
                    danmaku
                        .pictures
                        .get(&image.image.path)
                        .map_or("", String::as_str),
                );
            }
        }
        digest(key.as_bytes())
    }

    /// A single native stream for generated subtitles and all danmaku. Excerpts
    /// keep project timestamps, including movement already in progress at a cut.
    pub(super) fn native_overlay(&self, segment: &Segment) -> Option<OverlaySpec> {
        use ::native_overlay::{AssSource, RenderInput, SourceKind};

        let (start, end) = (segment.start(self.job.fps), segment.end(self.job.fps));
        let mut input = RenderInput::default();
        if let Some(subtitles) = &self.subtitles {
            if subtitles.document.during(start, end).next().is_some() {
                input.documents.push(AssSource {
                    text: subtitles.document.excerpt(start, end),
                    kind: SourceKind::Subtitle,
                });
            }
        }
        if let Some(danmaku) = &self.danmaku {
            if danmaku.document.during(start, end).next().is_some() {
                input.documents.push(AssSource {
                    text: danmaku.document.excerpt(start, end),
                    kind: SourceKind::Danmaku,
                });
            }
            input.images = image_events(
                &segment_danmaku(&danmaku.images, start, end),
                self.job.danmu_options.opacity,
                crate::danmu2ass::DanmuCanvas::new(self.canvas),
            );
        }
        if input.documents.is_empty() && input.images.is_empty() {
            return None;
        }
        Some(OverlaySpec {
            input,
            width: self.canvas.0,
            height: self.canvas.1,
            fps: self.job.fps,
            start,
            duration: end - start,
        })
    }

    /// Render segment `index` into the video and sound files named by `key`.
    pub(super) async fn segment<R: ProgressReporterTrait>(
        &self,
        index: usize,
        segment: &Segment,
        key: &str,
        reporter: &R,
    ) -> Result<(), String> {
        let (job, fps) = (self.job, self.job.fps);
        let (start, end) = (segment.start(fps), segment.end(fps));
        let overlays = shown_in_segment(job, segment);
        let graph = overlay_filter_for_canvas(
            &overlays,
            segment.parts.len(),
            fps,
            (start, segment.samples),
            "joined",
            self.canvas,
        );
        let joined_audio = if graph.audio.is_empty() {
            "outa"
        } else {
            "maina"
        };
        let mut filter =
            concat_filter_for_canvas(&job.clips, segment, fps, joined_audio, self.canvas);
        filter.push_str(&graph.filter);
        if !graph.audio.is_empty() {
            filter.push_str(&mix_filter(joined_audio, &graph.audio));
        }
        let mut current = graph.video;
        let native = self.native_overlay(segment);
        let gpu = self.pipeline.uses_gpu();
        if !gpu && native.is_some() {
            filter.push_str(&native_overlay_filter(
                &current,
                segment.parts.len() + overlays.len(),
                start,
            ));
            current = "native_overlaid".to_string();
        }
        let format = if gpu {
            "scale=out_color_matrix=bt709:out_range=tv,format=nv12"
        } else {
            hwaccel::output_format_filter(self.pipeline.encoder)
        };
        // Exactly as many frames as planned: `overlay` goes on as long as any
        // of its inputs does, and a file ending well before its clip has no
        // frames for the parts after its end. Then back to the segment's own
        // time.
        filter.push_str(&format!(
            "[{current}]tpad=stop_mode=clone:stop_duration={:.6},trim=end_frame={},\
             setpts=PTS-STARTPTS,{format}[outv]\n",
            end - start,
            segment.frames,
        ));
        let filter_name = format!("segment{index}.txt");
        tokio::fs::write(self.directory.join(&filter_name), &filter)
            .await
            .map_err(|error| error.to_string())?;

        let mut inputs = Vec::new();
        let (frame_rate_num, frame_rate_den) =
            ffmpeg_utils::parse_frame_rate(fps).map_err(|error| error.to_string())?;
        for part in &segment.parts {
            let clip = &job.clips[part.clip];
            let (seek, preroll) = part_input(clip, part.skip);
            let length = (part.frames as f64 / fps).max(part.samples as f64 / SAMPLE_RATE);
            if clip.is_blank() {
                let mut input =
                    ffmpeg_utils::MediaInput::generated_video(ffmpeg_utils::ColorSource {
                        color: "black".into(),
                        width: self.canvas.0,
                        height: self.canvas.1,
                        frame_rate_num,
                        frame_rate_den,
                    });
                input.duration = Some(input_time(length)?);
                inputs.push(input);
                continue;
            }
            inputs.push(seeked_input(&clip.path, Some(seek), preroll + length)?);
        }
        let mut raw_video = Vec::new();
        let mut motion_pixels = 0_u64;
        for shown in &overlays {
            match &shown.overlay.layer {
                OverlayLayer::Motion { element, skip } => {
                    let input = shown.motion_input(element, *skip, fps)?;
                    let spec = input.spec();
                    // Framesync may hold a lookahead even for a layer that
                    // starts late. Bound the aggregate, not just each raster.
                    let scale = artwork_scale(self.canvas).2.max(1.0);
                    let scaled = |side| (f64::from(side) * scale).ceil() as u64;
                    motion_pixels += scaled(spec.width) * scaled(spec.height);
                    if motion_pixels > 32 * 1024 * 1024 {
                        return Err("单段动态图形总像素过多，请缩小图形或减少图层".into());
                    }
                    raw_video.push((inputs.len(), input));
                    inputs.push(ffmpeg_utils::MediaInput::raw_video(spec));
                }
                OverlayLayer::Image { .. } | OverlayLayer::Effect { .. } => {
                    let mut input = ffmpeg_utils::MediaInput::file(
                        self.directory.join(overlay_image_name(shown.index)),
                    );
                    input.decoder_threads = Some(1);
                    inputs.push(input);
                }
                OverlayLayer::Video(layer) => {
                    let (seek, skip) = shown.seek(layer);
                    inputs.push(seeked_input(
                        &layer.path,
                        Some(seek),
                        shown.input_duration(layer, skip),
                    )?);
                }
            }
        }
        let native_input = inputs.len();
        let graph_inputs = first_stream_graph_inputs(
            &filter,
            inputs.len() + usize::from(!gpu && native.is_some()),
        );
        let mut video_options =
            self.pipeline
                .video_options(None, None, Some(&job.render_settings))?;
        // The composition already ends with the selected format/hardware upload.
        video_options.filter = None;
        video_options.frame_rate = ffmpeg_utils::FrameRatePolicy::Constant {
            num: frame_rate_num,
            den: frame_rate_den,
        };
        // Written under other names and renamed once complete, so that a
        // segment's files are there only when they are whole. One left
        // without the other, by a render stopped between the two renames,
        // goes first.
        let (video, sound) = (segment_video_name(key), segment_sound_name(key));
        for name in [&video, &sound] {
            let _ = tokio::fs::remove_file(self.directory.join(name)).await;
        }
        let (partial_video, partial_sound) = (format!("{key}.part.mp4"), format!("{key}.part.wav"));
        let guards = [
            TempArtifact::new(self.directory.join(&partial_video)),
            TempArtifact::new(self.directory.join(&partial_sound)),
        ];
        let plan = ffmpeg_utils::MediaPlan {
            inputs,
            normalize_graph_inputs: true,
            outputs: vec![
                ffmpeg_utils::MediaOutput::file(self.directory.join(&partial_video)),
                ffmpeg_utils::MediaOutput::file(self.directory.join(&partial_sound)),
            ],
            filter_graph: Some(ffmpeg_utils::FilterGraphPlan {
                spec: filter.clone(),
                inputs: graph_inputs,
                outputs: vec![
                    ffmpeg_utils::GraphOutput {
                        label: "outv".into(),
                        kind: ffmpeg_utils::MediaKind::Video,
                    },
                    ffmpeg_utils::GraphOutput {
                        label: "outa".into(),
                        kind: ffmpeg_utils::MediaKind::Audio,
                    },
                ],
            }),
            routes: vec![
                ffmpeg_utils::StreamRoute {
                    source: ffmpeg_utils::StreamSource::Filter {
                        label: "outv".into(),
                    },
                    output: 0,
                    required: true,
                    mode: ffmpeg_utils::StreamMode::Video(video_options),
                },
                ffmpeg_utils::StreamRoute {
                    source: ffmpeg_utils::StreamSource::Filter {
                        label: "outa".into(),
                    },
                    output: 1,
                    required: true,
                    mode: ffmpeg_utils::StreamMode::Audio(ffmpeg_utils::AudioEncodeOptions {
                        encoder: "pcm_s16le".into(),
                        ..Default::default()
                    }),
                },
            ],
            resources: self.resource.iter().cloned().collect(),
            ..Default::default()
        };
        log::info!("Render project segment {index}: {plan:?}");
        log::debug!("Project segment {index} filter graph:\n{filter}");
        let progress = ProgressMode::stage(RENDER_STAGE, ProgressTotal::Known(end - start));
        if let Some(spec) = native.or_else(|| {
            gpu.then(|| OverlaySpec {
                input: ::native_overlay::RenderInput::default(),
                width: self.canvas.0,
                height: self.canvas.1,
                fps,
                start,
                duration: end - start,
            })
        }) {
            run_overlay_plan_with_sources(
                plan,
                spec,
                native_input,
                raw_video,
                progress,
                "Render project segment",
                Some(reporter),
            )
            .await?;
        } else {
            run_native_media_with_sources(
                plan,
                ffmpeg_utils::MediaBindings {
                    raw_video,
                    ..Default::default()
                },
                progress,
                "Render project segment",
                Some(reporter),
            )
            .await?;
        }
        for (from, to) in [(partial_sound, sound), (partial_video, video)] {
            tokio::fs::rename(self.directory.join(from), self.directory.join(to))
                .await
                .map_err(|error| error.to_string())?;
        }
        for guard in guards {
            guard.keep();
        }
        Ok(())
    }
}
