//! A zoom is saved as an ordinary video overlay. Use the same fitted source
//! geometry to constrain a new placement and to inspect an existing one.
use super::{Composition, Sources, EPSILON};
use crate::project::{
    motion_frame, PlacedOverlay, Timeline, TimelineClip, VideoOverlay, VideoPlacement,
};
use serde::{de::Error, Deserialize};
use serde_json::{json, Value};

#[cfg(test)]
mod tests;

pub(super) const MIN_SCALE: f64 = 1.05;
pub(super) const MAX_WIDTH: f64 = 7680.;

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeepVisible {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

// Only omission disables protection. Don't silently accept null or interpret
// an array as a positional struct when the caller supplied a malformed box.
pub(super) fn keep_visible<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<KeepVisible>, D::Error> {
    let object = serde_json::Map::deserialize(input)
        .map_err(|_| D::Error::custom("keep_visible must be a bounding box object"))?;
    KeepVisible::deserialize(Value::Object(object))
        .map(Some)
        .map_err(D::Error::custom)
}

pub(super) struct Picture {
    w: f64,
    h: f64,
    aspect: f64,
    fitted: f64,
    unit: f64,
}

impl Picture {
    pub(super) fn new(timeline: &Timeline, sources: &Sources, material_id: i64) -> Self {
        let (w, h) = sources.materials[&timeline.clips[0].material_id].dimensions;
        let (w, h) = timeline.render_settings.resolution.dimensions(w, h);
        let (w, h) = (f64::from(w), f64::from(h));
        let (sw, sh) = sources.materials[&material_id].dimensions;
        let aspect = f64::from(sw) / f64::from(sh);
        Self {
            w,
            h,
            aspect,
            fitted: w.min(h * aspect),
            // OverlayVideo uses independent center axes but a uniform size unit.
            unit: (w / 1920.).min(h / 1080.),
        }
    }

    pub(super) fn fitted_width(&self) -> f64 {
        self.fitted / self.unit
    }

    pub(super) fn fitted_crop_width(&self, crop: crate::project::VideoCrop) -> f64 {
        let (width, height) = crop.fractions();
        self.w.min(self.h * self.aspect * width / height) / self.unit
    }

    pub(super) fn target(
        &self,
        mut scale: f64,
        (x, y): (f64, f64),
        animated: bool,
        keep: Option<KeepVisible>,
    ) -> Result<VideoPlacement, String> {
        if let Some(k) = keep {
            let valid = |a: f64, b: f64| 0. <= a && a < b && b <= 1.;
            if !valid(k.left, k.right) || !valid(k.top, k.bottom) {
                return Err(
                    "keep_visible requires 0 <= left < right <= 1 and 0 <= top < bottom <= 1"
                        .into(),
                );
            }
            // Translation is free until the box spans a whole canvas axis.
            scale = scale
                .min(self.w / (self.fitted * (k.right - k.left)))
                .min(self.h / (self.fitted / self.aspect * (k.bottom - k.top)))
                .min(MAX_WIDTH / self.fitted_width());
            if scale < MIN_SCALE - 1e-12 {
                return Err(
                    "Cannot fit keep_visible at the minimum 1.05x zoom; skip zoom for this shot"
                        .into(),
                );
            }
            scale = scale.max(MIN_SCALE);
        }
        let width = self.fitted * scale;
        if width < self.w - EPSILON || width / self.aspect < self.h - EPSILON {
            return Err(if keep.is_some() {
                "Cannot cover the canvas while respecting keep_visible and the requested scale; skip zoom for this shot"
            } else {
                "Zoom too small to cover the canvas for this source aspect ratio"
            }.into());
        }
        let center = |focus: f64, ratio: f64, bounds: Option<(f64, f64)>| {
            let margin = ((ratio - 1.) / 2.).clamp(0., 0.5);
            let requested = if animated {
                // Fixed focus in the fitted picture, even with letterboxing.
                0.5 + (0.5 - focus) * (ratio - ratio / scale)
            } else {
                0.5 + ((0.5 - focus) * ratio).clamp(-margin, margin)
            };
            let Some((lo, hi)) = bounds else {
                return requested;
            };
            // Source u maps to center + (u - .5) * ratio. Intersect the
            // protected interval with canvas coverage. At an exact fit the
            // limits can cross by an ulp. Motion mixes center and size with
            // the same progress, so every source point stays between its
            // fitted and peak projections throughout both ramps.
            let min = (0.5 - margin).max((0.5 - lo) * ratio);
            let max = (0.5 + margin).min(1. + (0.5 - hi) * ratio);
            requested.clamp(min, max.max(min))
        };
        let rx = width / self.w;
        let ry = width / self.aspect / self.h;
        let editor_width = width / self.unit;
        Ok(VideoPlacement {
            x: 1920. * center(x, rx, keep.map(|k| (k.left, k.right))),
            y: 1080. * center(y, ry, keep.map(|k| (k.top, k.bottom))),
            width: if keep.is_some() {
                editor_width.min(MAX_WIDTH)
            } else {
                editor_width
            },
            rotation: 0.,
        })
    }
}

/// Find the strongest *visible* placement, including after a head trim.
fn peak(
    p: &PlacedOverlay<'_>,
    video: &VideoOverlay,
    fps: f64,
    first: u64,
    last: u64,
) -> (u64, VideoPlacement) {
    let Some(motion) = video.motion else {
        return (first, video.element);
    };
    let origin = p.start - p.skip;
    let start = motion_frame(origin, fps) as f64;
    let push = f64::from(motion.ease_in_frames);
    let release = f64::from(motion.ease_out_frames);
    // A shortened saved overlay can have overlapping ramps. In that case
    // the maximum is on either side of their intersection, not at +push.
    let at = if start + push <= last as f64 - release {
        start + push
    } else {
        start + (last as f64 - start) * push / (push + release)
    };
    let placement = |frame| motion.placement(&video.element, origin, p.end, frame, fps);
    let mut best = (first, placement(first));
    for frame in [at.floor() as u64, at.ceil() as u64, last] {
        let frame = frame.clamp(first, last);
        let e = placement(frame);
        if e.width > best.1.width {
            best = (frame, e);
        }
    }
    best
}

#[derive(Default)]
pub(super) struct Review {
    pub(super) count: usize,
    pub(super) crops: Vec<Value>,
    pub(super) long_punch_ins: Vec<Value>,
}

impl Review {
    pub(super) fn inspect(&mut self, c: &Composition, p: &PlacedOverlay<'_>, clip: &TimelineClip) {
        let Some(video) = p.overlay.video() else {
            return;
        };
        // No zoom tag survives a save. Both reports require a muted, synced
        // copy whose visible peak exceeds the source's aspect-fit placement.
        if video.opacity == 0.
            || video.playback_rate.is_some()
            || video.volume != 0.
            || video.element.rotation != 0.
            || video.material_id != clip.material_id
            || (video.source_start - p.overlay.start).abs() >= 1. / c.fps
        {
            return;
        }
        let first = c.frame(p.start);
        let end = c.frame(p.end);
        if first >= end {
            return;
        }
        let (frame, e) = peak(p, video, c.fps, first, end - 1);
        let picture = Picture::new(&c.timeline, &c.sources, video.material_id);
        let width = e.width * picture.unit;
        if width <= picture.fitted + EPSILON {
            return;
        }
        self.count += 1;
        if self.long_punch_ins.len() < 5 && p.end - p.start > 4. {
            self.long_punch_ins.push(json!({
                "id":p.overlay.id, "from_frame":first, "duration_frames":end-first,
                "animated":video.motion.is_some()
            }));
        }
        if self.crops.len() >= 20 {
            return;
        }
        let round = |n: f64| (n * 1e6).round() / 1e6;
        let edges = |center: f64, ratio: f64| {
            let cut = |distance: f64| round((0.5 - distance / ratio).clamp(0., 1.));
            (cut(center), cut(1. - center))
        };
        let (left, right) = edges(e.x / 1920., width / picture.w);
        let (top, bottom) = edges(e.y / 1080., width / picture.aspect / picture.h);
        self.crops.push(json!({
            "id":p.overlay.id, "peak_frame":frame, "scale":round(width / picture.fitted),
            "left":left, "top":top, "right":right, "bottom":bottom
        }));
    }
}
