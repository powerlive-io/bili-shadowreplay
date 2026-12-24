//! Custom motion lives on the timed item, never in its static raster.
use super::{full_volume, is_full_volume, is_zero, motion_frame, ArtworkPose, Overlay, Timeline};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtworkEasing {
    #[default]
    Linear,
    Ease,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtworkKeyframe {
    /// Project frames since the original (possibly hidden) item start.
    pub frame: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dx: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dy: f64,
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub scale: f64,
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub opacity: f64,
    /// Interpolation from this point to the next one.
    #[serde(default)]
    pub easing: ArtworkEasing,
    /// Portion of the original smoothstep still traversed before the next
    /// key. The poses themselves are always the editable, visible endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease_range: Option<[f64; 2]>,
}

impl ArtworkKeyframe {
    /// Coefficients of (S(u + (v-u)t) - S(u)) / (S(v) - S(u)), where
    /// S(x) = x²(3-2x). Cancel the common factor v-u before evaluating:
    /// subtracting nearly equal endpoint values loses precision near 1.
    /// Used for both sampled previews and the FFmpeg expression.
    pub(crate) fn ease_coefficients(&self) -> [f64; 3] {
        let [u, v] = self.ease_range.unwrap_or([0., 1.]);
        let d = v - u;
        let norm = 3. * (u * (1. - u) + v * (1. - v)) + d * d;
        [
            6. * u * (1. - u) / norm,
            3. * d * (1. - 2. * u) / norm,
            -2. * d * d / norm,
        ]
    }

    fn sample(keys: &[Self], frame: i64) -> Self {
        let i = keys.partition_point(|k| i64::from(k.frame) <= frame);
        if i == 0 || i == keys.len() {
            return keys[i.saturating_sub(1)];
        }
        let (a, b) = (keys[i - 1], keys[i]);
        let t = (frame - i64::from(a.frame)) as f64 / f64::from(b.frame - a.frame);
        let t = match a.easing {
            ArtworkEasing::Linear => t,
            ArtworkEasing::Ease => {
                let [x, y, z] = a.ease_coefficients();
                (t * (x + t * (y + t * z))).clamp(0., 1.)
            }
        };
        let mix = |x: f64, y: f64| x + (y - x) * t;
        Self {
            frame: frame as u32,
            dx: mix(a.dx, b.dx),
            dy: mix(a.dy, b.dy),
            scale: mix(a.scale, b.scale),
            opacity: mix(a.opacity, b.opacity),
            easing: a.easing,
            ease_range: None,
        }
    }
}

impl Overlay {
    pub(crate) fn validate_keyframes(&self, fps: f64) -> Result<(), String> {
        let keys = &self.keyframes;
        if keys.is_empty() {
            return Ok(());
        }
        if self.video().is_some() || self.is_effect() || self.is_motion() {
            return Err("keyframes require text or static sticker artwork".into());
        }
        if !(2..=8).contains(&keys.len()) || keys.windows(2).any(|w| w[0].frame >= w[1].frame) {
            return Err("Use [] or 2–8 keyframes in strictly increasing frame order".into());
        }
        let frames = motion_frame(self.duration, fps);
        if !self.duration.is_finite() || i64::from(keys.last().unwrap().frame) >= frames {
            return Err(format!(
                "keyframes must be inside the original item span [0,{frames})"
            ));
        }
        for (i, key) in keys.iter().enumerate() {
            if let Some([u, v]) = key.ease_range {
                if key.easing != ArtworkEasing::Ease
                    || i + 1 == keys.len()
                    || !(0. <= u && u < v && v <= 1.)
                {
                    return Err(
                        "ease_range requires an outgoing ease segment with 0 <= start < end <= 1"
                            .into(),
                    );
                }
            }
            if !(-1920.0..=1920.).contains(&key.dx)
                || !(-1080.0..=1080.).contains(&key.dy)
                || !(0.25..=2.).contains(&key.scale)
                || !(0.0..=1.).contains(&key.opacity)
            {
                return Err(
                    "keyframes require dx ±1920, dy ±1080, scale 0.25–2 and opacity 0–1".into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) fn artwork_pose(&self, origin: f64, end: f64, frame: i64, fps: f64) -> ArtworkPose {
        if self.keyframes.is_empty() {
            return self
                .animation
                .motion(origin, end, fps)
                .map_or(ArtworkPose::STILL, |m| m.pose(frame));
        }
        let key = ArtworkKeyframe::sample(&self.keyframes, frame - motion_frame(origin, fps));
        ArtworkPose {
            dx: key.dx,
            dy: key.dy,
            scale: key.scale,
            opacity: key.opacity,
            reveal: 1.,
        }
    }

    /// Only for a permanent change to the item span. A clip trim alone
    /// hides the head without editing the curve. Keep interior keys and
    /// sample new boundary poses only when a cut removes an endpoint.
    pub(crate) fn trim_keyframes(&mut self, first: i64, fps: f64) -> Result<(), String> {
        let keys = &self.keyframes;
        if keys.is_empty() {
            return Ok(());
        }
        let length = motion_frame(self.duration, fps);
        if length < 2 {
            return Err("A keyframed item needs at least two frames after trimming".into());
        }
        let last = first + length - 1;
        let mut clipped = Vec::new();
        // A cut exactly on a key retains it. Sampling it as well would
        // produce duplicate frame numbers and invalidate the saved curve.
        let on_key = |frame| keys.iter().any(|k| i64::from(k.frame) == frame);
        if !on_key(first) && (first > i64::from(keys[0].frame) || last <= i64::from(keys[0].frame))
        {
            clipped.push(ArtworkKeyframe {
                frame: 0,
                ..ArtworkKeyframe::sample(keys, first)
            });
        }
        for &key in keys {
            if (first..=last).contains(&i64::from(key.frame)) {
                clipped.push(ArtworkKeyframe {
                    frame: (i64::from(key.frame) - first) as u32,
                    ..key
                });
            }
        }
        if !on_key(last) && (last < i64::from(keys.last().unwrap().frame) || clipped.len() == 1) {
            clipped.push(ArtworkKeyframe {
                frame: (length - 1) as u32,
                ..ArtworkKeyframe::sample(keys, last)
            });
        }
        // Rebase each surviving interval on its original curve, including
        // when both cuts fall inside the same eased segment.
        for i in 0..clipped.len() {
            clipped[i].ease_range = None;
            if clipped[i].easing != ArtworkEasing::Ease || i + 1 == clipped.len() {
                continue;
            }
            let from = first + i64::from(clipped[i].frame);
            let to = first + i64::from(clipped[i + 1].frame);
            let j = keys.partition_point(|k| i64::from(k.frame) <= from);
            if j == 0 || j == keys.len() {
                continue; // held pose outside the original curve
            }
            let (a, b) = (keys[j - 1], keys[j]);
            let [u, v] = a.ease_range.unwrap_or([0., 1.]);
            let phase = |f: i64| {
                if f == i64::from(b.frame) {
                    return v;
                }
                u + (v - u) * (f - i64::from(a.frame)) as f64 / f64::from(b.frame - a.frame)
            };
            let range = [phase(from), phase(to)];
            clipped[i].ease_range = (range != [0., 1.]).then_some(range);
        }
        self.keyframes = clipped;
        self.validate_keyframes(fps)
    }
}

impl Timeline {
    pub(crate) fn validate_keyframes(&self, fps: f64) -> Result<(), String> {
        for item in self.tracks.iter().flat_map(|t| &t.items) {
            item.validate_keyframes(fps)
                .map_err(|e| format!("Overlay {}: {e}", item.id))?;
        }
        Ok(())
    }
}
