use std::fmt::Write;

use ::native_overlay::cover::MotionElement;

use crate::danmu2ass::ImageDanmu;
use crate::image_signature::has_png_signature;
use crate::project::{
    motion_frame, ArtworkAnimation, ArtworkEasing, ArtworkKeyframe, ArtworkMotion, TransitionFade,
    VideoMotion, MAX_VOLUME,
};

use super::super::{
    hwaccel,
    project_plan::{Segment, SAMPLE_RATE},
};
use super::{
    OverlayLayer, ProjectRender, RenderClip, RenderOverlay, VideoLayer, EPSILON, LAST_FRAME_MARGIN,
    PREROLL,
};

/// Where the input of a part of `clip` starting `skip` seconds into it is
/// seeked to in its file, and how long before the part that is. Near the end
/// of the file that is read from its last frames, to hold the last one.
pub(super) fn part_input(clip: &RenderClip, skip: f64) -> (f64, f64) {
    // Generated from its start, with nothing to read before it.
    if clip.is_blank() {
        return (0.0, 0.0);
    }
    let start = clip.start + skip;
    let from = if clip.file_duration > 0.0 {
        start.min(clip.file_duration - LAST_FRAME_MARGIN)
    } else {
        start
    };
    let seek = (from - PREROLL).max(0.0);
    (seek, start - seek)
}

/// Filter graph joining the parts of `segment` into `[joined]` (video) and
/// `[{audio}]`.
///
/// Each part is padded and cut to its length in the plan, so a file a little
/// shorter than its clip cannot shift the subtitles and danmaku of the clips
/// after it. Frame `n` of a part shows its file `n / fps` past the part's in
/// point, however the part was cut from its clip, so the parts of one clip
/// play on without a seam. Pictures and sound are joined apart: one concat
/// would stretch every part to its longer stream, and those differences add up.
#[cfg(test)]
pub(super) fn concat_filter(
    clips: &[RenderClip],
    segment: &Segment,
    fps: f64,
    audio: &str,
) -> String {
    concat_filter_for_canvas(clips, segment, fps, audio, (1920, 1080))
}

pub(super) fn concat_filter_for_canvas(
    clips: &[RenderClip],
    segment: &Segment,
    fps: f64,
    audio: &str,
    (width, height): (u32, u32),
) -> String {
    let mut filter = String::new();
    let mut pictures = String::new();
    let mut sounds = String::new();
    for (index, part) in segment.parts.iter().enumerate() {
        let clip = &clips[part.clip];
        let (_, preroll) = part_input(clip, part.skip);
        let (frames, samples) = (part.frames, part.samples);
        // Moved `lead` later, the in point is frame `first` of the grid. The
        // frames before it are kept until it, so that a file ending before the
        // part still has its last frame to hold.
        let first = (preroll * fps).ceil() as u64;
        let lead = first as f64 / fps - preroll;
        let padding = (first + frames) as f64 / fps;
        filter.push_str(&format!(
            "[{index}:v]setpts=PTS+{lead:.6}/TB,fps={fps}:start_time=0,\
             tpad=stop_mode=clone:stop_duration={padding:.6},\
             trim=start_frame={first}:end_frame={},setpts=PTS-STARTPTS,{},\
             format=yuv420p[pv{index}];\n",
            first + frames,
            hwaccel::scale_pad_filter(width, height, false),
        ));
        if clip.has_audio && clip.volume > 0.0 {
            filter.push_str(&format!(
                "[{index}:a]aresample={SAMPLE_RATE}:async=1:first_pts=0,atrim=start_sample={},\
                 aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,\
                 {}apad,atrim=end_sample={samples}[pa{index}];\n",
                (preroll * SAMPLE_RATE).round() as u64,
                volume_filter(clip.volume),
            ));
        } else {
            filter.push_str(&format!(
                "anullsrc=r={SAMPLE_RATE}:cl=stereo,atrim=end_sample={samples},\
                 aformat=sample_fmts=fltp:channel_layouts=stereo[pa{index}];\n"
            ));
        }
        pictures.push_str(&format!("[pv{index}]"));
        sounds.push_str(&format!("[pa{index}]"));
    }
    // Numbered from the segment's first frame, the frames carry project time,
    // which the overlays, subtitles and danmaku are laid out in. Concat would
    // also time a part of one frame as lasting none.
    let (count, first) = (segment.parts.len(), segment.first_frame);
    filter.push_str(&format!(
        "{pictures}concat=n={count}:v=1:a=0,setpts=(N+{first})/{fps}/TB[joined];\n\
         {sounds}concat=n={count}:v=0:a=1[{audio}];\n"
    ));
    filter
}

/// A volume filter followed by a comma, or nothing at full volume.
pub(super) fn volume_filter(volume: f64) -> String {
    if volume == 1.0 {
        String::new()
    } else {
        format!("volume={:.3},", volume.clamp(0.0, MAX_VOLUME))
    }
}

/// The part of an overlay within a segment.
pub(super) struct SegmentOverlay<'a> {
    /// Index among the project's overlays.
    pub(super) index: usize,
    pub(super) overlay: &'a RenderOverlay,
    /// Where it is shown within the segment, project time.
    pub(super) start: f64,
    pub(super) end: f64,
}

impl SegmentOverlay<'_> {
    pub(super) fn frames(&self, fps: f64) -> std::ops::Range<i64> {
        motion_frame(self.start, fps)..motion_frame(self.end, fps)
    }

    pub(super) fn motion_phase(&self, skip: f64, fps: f64) -> i64 {
        // Quantize the absolute boundaries separately: rounding the duration
        // since the original start would change phase at fractional cuts.
        motion_frame(self.start, fps) - motion_frame(self.overlay.start - skip, fps)
    }

    pub(super) fn motion_input(
        &self,
        element: &MotionElement,
        skip: f64,
        fps: f64,
    ) -> Result<ffmpeg_utils::RawVideoInput, String> {
        use ffmpeg_utils::{RawVideoAlpha, RawVideoInput, RawVideoSpec};

        let frames = self.frames(fps);
        let count = (frames.end - frames.start) as u64;
        let (width, height) = element.dimensions();
        let spec = RawVideoSpec::bgra(width, height, fps, count, RawVideoAlpha::Straight)?;
        let phase = self.motion_phase(skip, fps);
        let element = element.clone();
        RawVideoInput::pull(spec, move |index| {
            element.bgra((phase + index as i64) as f64 / fps)
        })
    }

    pub(super) fn source_start(&self, layer: &VideoLayer) -> f64 {
        layer.source_start + (self.start - self.overlay.start) * layer.playback_rate.unwrap_or(1.)
    }

    /// Where the input of a video overlay is seeked to in its file, and how
    /// much of the input comes before what is shown. Near the end of the file
    /// that is read from its last frames, to hold the last one.
    pub(super) fn seek(&self, layer: &VideoLayer) -> (f64, f64) {
        let offset = self.source_start(layer);
        if layer.playback_rate.is_some() {
            // Whole seconds avoid quantizing the fractional in-point to the
            // input stream time base when the seek is applied to packet PTS.
            let seek = (offset - PREROLL).floor().max(0.);
            return (seek, offset - seek);
        }
        let from = if layer.duration > 0.0 {
            offset.min(layer.duration - LAST_FRAME_MARGIN)
        } else {
            offset
        };
        let seek = (from - PREROLL).max(0.0);
        (seek, offset - seek)
    }

    pub(super) fn input_duration(&self, layer: &VideoLayer, skip: f64) -> f64 {
        let length = self.end - self.start;
        match layer.playback_rate {
            // Read a bounded lookahead even for a hold at the seek target.
            Some(rate) => skip + length * rate + 0.1,
            None => skip + length,
        }
    }
}

/// The overlays shown during project time `start..end`, in order.
pub(super) fn segment_overlays(
    overlays: &[RenderOverlay],
    start: f64,
    end: f64,
) -> Vec<SegmentOverlay<'_>> {
    overlays
        .iter()
        .enumerate()
        .filter_map(|(index, overlay)| {
            let (from, to) = (overlay.start.max(start), overlay.end.min(end));
            (to - from > EPSILON).then_some(SegmentOverlay {
                index,
                overlay,
                start: from,
                end: to,
            })
        })
        .collect()
}

/// A nonempty time interval can contain no frame on the project grid.
/// Omit it before numbering inputs, both for cache keys and graph execution.
pub(super) fn shown_in_segment<'a>(
    job: &'a ProjectRender,
    segment: &Segment,
) -> Vec<SegmentOverlay<'a>> {
    let fps = job.fps;
    let mut shown = segment_overlays(&job.overlays, segment.start(fps), segment.end(fps));
    shown.retain(|s| {
        !matches!(s.overlay.layer, OverlayLayer::Motion { .. }) || !s.frames(fps).is_empty()
    });
    shown
}

/// Image danmaku on screen during project time `start..end`.
pub(super) fn segment_danmaku(images: &[ImageDanmu], start: f64, end: f64) -> Vec<ImageDanmu> {
    images
        .iter()
        .filter(|image| image.start < end && image.end > start)
        .cloned()
        .collect()
}

/// An overlay graph laid over `[{video}]`, with the inputs of `overlays`
/// starting at `first_input`.
pub(super) struct OverlayGraph {
    pub(super) filter: String,
    /// The video with every overlay on it.
    pub(super) video: String,
    /// The sound of each video overlay, as long as the segment with silence
    /// around it.
    pub(super) audio: Vec<String>,
}

/// Both scale and overlay see the absolute project PTS. Filter-local frame
/// counters can differ by one and start over at every segment boundary.
fn motion_progress(motion: VideoMotion, first: i64, last: i64, fps: f64) -> String {
    let ramp = |elapsed: String, frames: u32| {
        if frames == 0 {
            "1".to_string()
        } else {
            format!("({elapsed})/{frames}")
        }
    };
    let into = ramp(format!("round(t*{fps})-({first})"), motion.ease_in_frames);
    let left = ramp(format!("{last}-round(t*{fps})"), motion.ease_out_frames);
    let t = format!("clip(min({into},{left}),0,1)");
    format!("{t}*{t}*(3-2*{t})")
}

/// A PNG normally decodes to one frame. Clone only the portion needed here,
/// plus at most one ramp of preroll: fade counts frames from its input, and
/// trimming first would restart it at a segment boundary or a head trim.
fn artwork_filters(
    motion: ArtworkMotion,
    begin: i64,
    stop: i64,
    fps: f64,
    scale: f64,
) -> (String, String) {
    let mut fades = String::new();
    let exit = motion.last - motion.exit;
    let base = if begin < motion.first + motion.enter {
        if motion.kind != ArtworkAnimation::Reveal {
            let _ = write!(fades, "fade=in:s=0:n={}:alpha=1,", motion.enter + 1);
        }
        motion.first - 1
    } else {
        begin.min(exit)
    };
    // Framesync repeats the last secondary frame up to the next PTS. Keep
    // one full-strength frame and jump over the rest of the static hold,
    // so a long title doesn't keep rescaling the same large raster.
    let hold = begin.max(motion.first + motion.enter);
    let gap = (exit.min(stop - 1) - hold).max(0);
    if stop > exit {
        let _ = write!(
            fades,
            "fade=out:s={}:n={}:alpha=1,",
            exit - base - gap,
            motion.exit + 1,
        );
    }
    let mut filters = format!(
        "format=yuva420p,trim=end_frame=1,tpad=stop_mode=clone:stop={},{fades}\
         trim=start_frame={},settb=AVTB,setpts='(N+{begin}+{gap}*gt(N,{}))/{fps}/TB',",
        stop - base - 1 - gap,
        begin - base,
        hold - begin,
    );
    if motion.kind == ArtworkAnimation::Reveal {
        // Mask the already rotated picture in screen space, preserving
        // transparent pixels. The absolute PTS includes any skipped head.
        if begin < motion.first + motion.enter {
            let _ = write!(filters,
                "geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='alpha(X,Y)*lt(X,W*(round(T*{fps})-({})+1)/{})':i=nearest,",
                motion.first,motion.enter+1);
        }
        let _ = write!(
            filters,
            "scale=w='max(1,round(iw*{scale:.9}))':h='max(1,round(ih*{scale:.9}))',setsar=1"
        );
        return (filters, String::new());
    }
    // Sample just the moving edges (at most 20 frames at 60 fps) with the
    // same function as review. Nothing grows with the length of the hold.
    let pop = motion.kind == ArtworkAnimation::Pop;
    let mut expr = String::new();
    let mut count = 0;
    for frame in (begin..stop.min(motion.first + motion.enter)).chain((exit + 1).max(begin)..stop) {
        let pose = motion.pose(frame);
        let value = if pop { pose.scale } else { pose.dy };
        let _ = write!(expr, "if(eq(round(t*{fps}),{frame}),{value:.9},");
        count += 1;
    }
    expr.push(if pop { '1' } else { '0' });
    expr.push_str(&")".repeat(count));
    let factor = if pop {
        format!("{scale:.9}*{expr}")
    } else {
        format!("{scale:.9}")
    };
    let _ = write!(
        filters,
        "scale=w='max(1,round(iw*{factor}))':h='max(1,round(ih*{factor}))':eval=frame,setsar=1"
    );
    let dy = if pop {
        String::new()
    } else {
        format!("+{scale:.9}*{expr}")
    };
    (filters, dy)
}

/// Bounded by key count, not by item or segment length. Each filter sees
/// absolute project timestamps, including after a seek into a clipped head.
fn keyframe_filters(
    keys: &[ArtworkKeyframe],
    origin: i64,
    begin: i64,
    stop: i64,
    fps: f64,
    unit: f64,
) -> (String, String, String) {
    let at = |k: &ArtworkKeyframe| origin + i64::from(k.frame);
    let last = keys.last().unwrap();
    let curve = |clock: &str, value: fn(&ArtworkKeyframe) -> f64| {
        let frame = format!("round({clock}*{fps})");
        let mut expr = format!("{:.12}", value(last));
        for pair in keys.windows(2).rev() {
            let (a, b) = (&pair[0], &pair[1]);
            let (start, end) = (at(a), at(b));
            let t = format!("clip(({frame}-({start}))/{},0,1)", end - start);
            let t = match a.easing {
                ArtworkEasing::Linear => t,
                ArtworkEasing::Ease => {
                    let [x, y, z] = a.ease_coefficients();
                    format!("({t}*({x:.16}+{t}*(({y:.16})+{t}*({z:.16}))))")
                }
            };
            expr = format!(
                "if(lt({frame},{end}),{:.12}+({:.12})*{t},{expr})",
                value(a),
                value(b) - value(a)
            );
        }
        expr
    };
    // Framesync holds the first/last pose for free. Only clone the PNG
    // during active interpolation, at most one segment at a time.
    let gap = (at(&keys[0]).min(stop - 1) - begin).max(0);
    let clones = (at(last).min(stop - 1) - begin - gap).max(0);
    let mut filters = format!(
        "format=yuva420p,trim=end_frame=1,tpad=stop_mode=clone:stop={clones},\
         settb=AVTB,setpts='(N+{begin}+{gap}*gt(N,0))/{fps}/TB',"
    );
    if keys.iter().any(|k| k.opacity != 1.) {
        // Multiply the PNG's own alpha, not the flattened picture. geq
        // evaluates pixels left to right; cache the factor once per row.
        let opacity = curve("T", |k| k.opacity);
        let _ = write!(
            filters,
            "geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':\
             a='round(alpha(X,Y)*if(eq(X,0),st(0,{opacity}),ld(0)))':i=nearest,"
        );
    }
    let factor = format!("{unit:.9}*{}", curve("t", |k| k.scale));
    let _ = write!(
        filters,
        "scale=w='max(1,round(iw*{factor}))':h='max(1,round(ih*{factor}))':eval=frame,setsar=1"
    );
    let dx = format!("+{unit:.9}*{}", curve("t", |k| k.dx));
    let dy = format!("+{unit:.9}*{}", curve("t", |k| k.dy));
    (filters, dx, dy)
}

/// Lay `overlays` over a segment starting at project time `start` and
/// `samples` long.
#[cfg(test)]
pub(super) fn overlay_filter(
    overlays: &[SegmentOverlay],
    first_input: usize,
    fps: f64,
    (start, samples): (f64, u64),
    video: &str,
) -> OverlayGraph {
    overlay_filter_for_canvas(
        overlays,
        first_input,
        fps,
        (start, samples),
        video,
        (1920, 1080),
    )
}

pub(super) fn artwork_scale((width, height): (u32, u32)) -> (f64, f64, f64) {
    // Positions remain normalized to the 1920×1080 editor canvas, while
    // dimensions scale uniformly so portrait output never stretches artwork.
    let (sx, sy) = (f64::from(width) / 1920.0, f64::from(height) / 1080.0);
    (sx, sy, sx.min(sy))
}

pub(super) fn overlay_filter_for_canvas(
    overlays: &[SegmentOverlay],
    first_input: usize,
    fps: f64,
    (start, samples): (f64, u64),
    video: &str,
    (width, height): (u32, u32),
) -> OverlayGraph {
    let (sx, sy, scale) = artwork_scale((width, height));
    let centered = |x: f64, y: f64| {
        (
            format!("{:.9}-overlay_w/2", x * sx),
            format!("{:.9}-overlay_h/2", y * sy),
        )
    };
    let image_scale = if (width, height) == (1920, 1080) {
        String::new()
    } else {
        format!("scale='max(1,round(iw*{scale:.9}))':'max(1,round(ih*{scale:.9}))',")
    };
    let video_scale = if (width, height) == (1920, 1080) {
        String::new()
    } else {
        format!(",scale=ceil(iw*{scale:.9}/2)*2:ceil(ih*{scale:.9}/2)*2,setsar=1")
    };
    let mut filter = String::new();
    let mut current = video.to_string();
    let mut audio = Vec::new();
    for (index, shown) in overlays.iter().enumerate() {
        let input = first_input + index;
        let (from, to) = (shown.start, shown.end);
        let enable = format!("enable='gte(t,{from:.6})*lt(t,{to:.6})'");
        match &shown.overlay.layer {
            OverlayLayer::Motion { element, .. } => {
                let frames = shown.frames(fps);
                let (begin, stop) = (frames.start, frames.end);
                let (left, top) = centered(element.x, element.y);
                // At native size the PNG path rounds the raster's top-left.
                let (left, top) = if image_scale.is_empty() {
                    (format!("round({left})"), format!("round({top})"))
                } else {
                    (left, top)
                };
                // Match [joined]'s AVTB expression exactly, including at
                // fractional rates. Neither the lead-in nor the tail is drawn.
                let _ = writeln!(
                    filter,
                    "[{input}:v]settb=AVTB,setpts=(N+{begin})/{fps}/TB,\
                     {image_scale}format=yuva420p,setsar=1[ov{index}];\n\
                     [{current}][ov{index}]overlay=x={left}:y={top}:\
                     alpha=straight:eof_action=pass:repeatlast=0:\
                     enable='gte(round(t*{fps}),{begin})*lt(round(t*{fps}),{stop})'[layer{index}];",
                );
            }
            OverlayLayer::Effect { effect, skip } => {
                let begin = motion_frame(from, fps);
                let stop = motion_frame(to, fps);
                let _ = write!(filter, "[{input}:v]format=yuva420p,");
                if effect.is_transition() && begin < stop {
                    // Run both ramps on a 2×2 swatch before scaling. Frame 0
                    // is the transparent sample *before* the original span.
                    // Trim only after fading to keep phase across segment cuts.
                    let fade =
                        TransitionFade::new(shown.overlay.start - skip, shown.overlay.end, fps);
                    let base = fade.first - 1;
                    let _ = write!(
                        filter,
                        "trim=end_frame=1,tpad=stop_mode=clone:stop={},\
                         fade=in:s=0:n={}:alpha=1,fade=out:s={}:n={}:alpha=1,\
                         trim=start_frame={},settb=AVTB,setpts='(N+{begin})/{fps}/TB',",
                        stop - base - 1,
                        fade.ramp,
                        fade.end - fade.ramp - base,
                        fade.ramp,
                        begin - base,
                    );
                }
                let _ = writeln!(
                    filter,
                    "scale={width}:{height},setsar=1[ov{index}];\n\
                     [{current}][ov{index}]overlay=x=0:y=0:\
                     enable='gte(round(t*{fps}),{begin})*lt(round(t*{fps}),{stop})'[layer{index}];"
                );
            }
            OverlayLayer::Image {
                x,
                y,
                png,
                animation,
                keyframes,
                skip,
            } => {
                let origin = shown.overlay.start - skip;
                let motion = animation.motion(origin, shown.overlay.end, fps);
                let custom = !keyframes.is_empty();
                let (left, top) = if !custom && motion.is_none() && (width, height) == (1920, 1080)
                {
                    (
                        format!("{}", x.round() as i64),
                        format!("{}", y.round() as i64),
                    )
                } else if let Some((image_width, image_height)) = overlay_png_dimensions(png) {
                    // Raster overlays arrive cropped. Map their original center,
                    // then subtract half the scaled raster (including rounding).
                    centered(
                        x + f64::from(image_width) / 2.0,
                        y + f64::from(image_height) / 2.0,
                    )
                } else {
                    // Invalid images still fail decoding; this also supports
                    // graph-only callers that do not supply raster bytes.
                    (
                        format!("{:.9}+overlay_w*{:.9}/2", x * sx, sx / scale - 1.0),
                        format!("{:.9}+overlay_h*{:.9}/2", y * sy, sy / scale - 1.0),
                    )
                };
                if !custom && *animation == ArtworkAnimation::None {
                    filter.push_str(&format!(
                        "[{input}:v]{image_scale}format=rgba[ov{index}];\n\
                         [{current}][ov{index}]overlay=x={left}:y={top}:{enable}[layer{index}];\n",
                    ));
                } else {
                    let begin = motion_frame(from, fps);
                    let stop = motion_frame(to, fps);
                    let (prepare, dx, dy) = if custom && begin < stop {
                        keyframe_filters(
                            keyframes,
                            motion_frame(origin, fps),
                            begin,
                            stop,
                            fps,
                            scale,
                        )
                    } else {
                        let (prepare, dy) = match motion {
                            Some(m) if begin < stop => artwork_filters(m, begin, stop, fps, scale),
                            _ => (format!("{image_scale}format=rgba"), String::new()),
                        };
                        (prepare, String::new(), dy)
                    };
                    filter.push_str(&format!(
                        "[{input}:v]{prepare}[ov{index}];\n\
                         [{current}][ov{index}]overlay=x='round({left}{dx})':y='round({top}{dy})':\
                         enable='gte(round(t*{fps}),{begin})*lt(round(t*{fps}),{stop})'[layer{index}];\n",
                    ));
                }
            }
            OverlayLayer::Video(layer) => {
                let (_, skip) = shown.seek(layer);
                let length = to - from;
                // Even, as the encoder's chroma planes need.
                let width = ((layer.width / 2.0).round() * 2.0).max(2.0) as i64;
                let rotate = if layer.rotation.abs() > 0.01 {
                    let angle = layer.rotation.to_radians();
                    // Transparent corners: `none` would leave them unpainted.
                    format!(",rotate={angle:.6}:c=black@0:ow=rotw({angle:.6}):oh=roth({angle:.6})")
                } else {
                    String::new()
                };
                // After rotating, so the corners stay clear.
                let fade = if layer.opacity < 1.0 {
                    format!(",lutyuv=a=val*{:.3}", layer.opacity.clamp(0.0, 1.0))
                } else {
                    String::new()
                };
                if let Some(rate) = layer.playback_rate {
                    let begin = motion_frame(from, fps);
                    let stop = motion_frame(to, fps);
                    let offset = skip + (begin as f64 / fps - from).max(0.) * rate;
                    let speed = if rate == 0. { 1. } else { rate };
                    let frames = if rate == 0. { 1 } else { (stop - begin).max(1) };
                    // Put source PTS on the segment's output grid before
                    // sampling. Round up so a picture never appears before
                    // its presentation interval (allow 2 us of rescaling
                    // noise). Supply one lookahead at EOF, then hold the
                    // first picture alone for a freeze via overlay framesync.
                    let origin = (offset * 1e6).round() as i64 + 2;
                    let crop = layer.crop.map_or_else(String::new, |c| {
                        let (w, h) = c.fractions();
                        format!("crop=w=round(iw*{w}):h=round(ih*{h}):x=round(iw*{}):y=round(ih*{}):exact=1,", c.left, c.top)
                    });
                    filter.push_str(&format!(
                        "[{input}:v]tpad=stop_mode=clone:stop=1,settb=AVTB,\
                         setpts=floor((PTS-{origin})/{speed}),fps={fps}:start_time=0:round=up,\
                         trim=end_frame={frames},settb=AVTB,setpts=(N+{begin})/{fps}/TB,\
                         {crop}scale={width}:-2,setsar=1,format=yuva420p{rotate}{fade}{video_scale}[ov{index}];\n\
                         [{current}][ov{index}]overlay=x={:.3}-overlay_w/2:y={:.3}-overlay_h/2:\
                         eof_action=repeat:enable='gte(round(t*{fps}),{begin})*lt(round(t*{fps}),{stop})'[layer{index}];\n",
                        layer.x * sx, layer.y * sy,
                    ));
                } else if let Some((motion, origin)) = layer.motion {
                    let first = motion_frame(origin, fps);
                    let last = motion_frame(shown.overlay.end, fps) - 1;
                    let progress = motion_progress(motion, first, last, fps);
                    let mix = |a: f64, b: f64| format!("lerp({a},{b},{progress})");
                    let x = mix(motion.from_x * sx, layer.x * sx);
                    let y = mix(motion.from_y * sy, layer.y * sy);
                    let size = mix(motion.from_width * scale, layer.width * scale);
                    // Rotate on a constant-size surface before scaling; the
                    // rotated bounding box grows along with the picture.
                    let (prepare, size) = if rotate.is_empty() {
                        ("format=yuva420p".to_string(), size)
                    } else {
                        (
                            format!("scale={width}:-2,setsar=1,format=yuva420p{rotate}"),
                            format!("iw/{width}*{size}"),
                        )
                    };
                    // Use the same grid and time base as [joined], including
                    // fractional rates. Trim source frames before evaluating
                    // motion; tpad holds the picture, not the animation.
                    let begin = motion_frame(from, fps);
                    let stop = motion_frame(to, fps);
                    let preroll = skip + begin as f64 / fps - from;
                    let head = (preroll * fps).ceil() as i64;
                    let lead = head as f64 / fps - preroll;
                    let tail = head + (stop - begin).max(1);
                    filter.push_str(&format!(
                        "[{input}:v]setpts=PTS+{lead:.6}/TB,fps={fps}:start_time=0,\
                         tpad=stop_mode=clone:stop_duration={:.6},trim=start_frame={head}:end_frame={tail},\
                         settb=AVTB,setpts=(N+{begin})/{fps}/TB,{prepare}{fade},\
                         scale=w='max(2,2*round({size}/2))':h=-2:eval=frame,setsar=1[ov{index}];\n\
                         [{current}][ov{index}]overlay=x='2*round(({x}-overlay_w/2)/2)':\
                         y='2*round(({y}-overlay_h/2)/2)':eof_action=repeat:\
                         enable='gte(round(t*{fps}),{begin})*lt(round(t*{fps}),{stop})'[layer{index}];\n",
                        tail as f64 / fps,
                    ));
                } else {
                    // A file ending early holds its last frame until the overlay ends.
                    filter.push_str(&format!(
                        "[{input}:v]fps={fps}:start_time=0,\
                         tpad=stop_mode=clone:stop_duration={:.6},trim=start={skip:.6}:duration={length:.6},\
                         setpts=PTS-STARTPTS,scale={width}:-2,setsar=1,\
                         format=yuva420p{rotate}{fade}{video_scale},setpts=PTS+{from:.6}/TB[ov{index}];\n\
                         [{current}][ov{index}]overlay=x={:.3}-overlay_w/2:y={:.3}-overlay_h/2:\
                         eof_action=repeat:{enable}[layer{index}];\n",
                        skip + length,
                        layer.x * sx,
                        layer.y * sy,
                    ));
                }
                if layer.playback_rate.is_none() && layer.has_audio && layer.volume > 0.0 {
                    let delay = ((from - start) * 1000.0).round() as i64;
                    filter.push_str(&format!(
                        "[{input}:a]aresample={SAMPLE_RATE}:async=1:first_pts=0,atrim=start_sample={},\
                         aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,\
                         atrim=duration={length:.6},volume={:.3},adelay={delay}|{delay},\
                         apad,atrim=end_sample={samples}[oa{index}];\n",
                        (skip * SAMPLE_RATE).round() as u64,
                        layer.volume.clamp(0.0, MAX_VOLUME),
                    ));
                    audio.push(format!("oa{index}"));
                }
            }
        }
        current = format!("layer{index}");
    }
    OverlayGraph {
        filter,
        video: current,
        audio,
    }
}

/// PNG's mandatory IHDR stores its unscaled raster size before image data.
pub(crate) fn overlay_png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if !has_png_signature(png) || png.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// Mix `[main]` with the overlays' sound into `[outa]`. Every input lasts the
/// whole segment, so amix scales each by as much and the volume filter
/// restores them: overlays add to the clips' sound instead of lowering it.
pub(super) fn mix_filter(main: &str, overlays: &[String]) -> String {
    let inputs: String = std::iter::once(main)
        .chain(overlays.iter().map(String::as_str))
        .map(|label| format!("[{label}]"))
        .collect();
    let count = overlays.len() + 1;
    format!(
        "{inputs}amix=inputs={count}:duration=first:dropout_transition=0,volume={count}[outa];\n"
    )
}

/// Put the streamed overlay on the same project clock as the joined clips.
pub(super) fn native_overlay_filter(video: &str, input: usize, start: f64) -> String {
    format!(
        "[{video}]format=bgra[native_base];\n\
         [{input}:v]setpts=PTS+{start:.6}/TB[native];\n\
         [native_base][native]overlay=x=0:y=0:eof_action=pass:repeatlast=0:format=rgb:alpha=premultiplied[native_overlaid];\n"
    )
}
