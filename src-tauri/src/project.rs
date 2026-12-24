//! Project (切片) timelines.
//!
//! A project plays its clips back to back on one main track. Each clip shows
//! `start..end` of a material. Subtitles are anchored to a clip in material
//! time, so they follow the picture when clips are moved or trimmed; the part
//! outside the clip's visible window is hidden rather than lost.
//!
//! Overlays sit on tracks above the main one, a higher track covering lower
//! ones: video tracks show other materials, sticker tracks texts and
//! stickers, in any order between the main track and the subtitles. Each is
//! anchored by where it starts, like a subtitle, and runs for its own length,
//! also over later clips.
//!
//! Audio items (music, voiceover, the sound of another material) sit on audio
//! tracks below the main one and are anchored the same way; all of them are
//! heard together with the clips' own sound.
//!
//! Overlays and audio items start over the main track but may run on past its
//! end: the project then lasts until the last of them ends, over black.

use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};

use native_overlay::cover::FrameEffect;
use recorder::danmu::DanmuEntry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod artwork;
mod dock;
pub use artwork::{ArtworkEasing, ArtworkKeyframe};
pub(crate) use dock::{subtitle_space, MotionDock};

pub const TIMELINE_VERSION: u32 = 1;
pub(crate) const MAX_FPS: f64 = 60.0;
/// Overlay spans this short, from rounding, are empty.
const EPSILON: f64 = 1e-6;
/// Loudest a clip, picture in picture or sound is turned up to.
pub const MAX_VOLUME: f64 = 1.5;
pub const MAX_DUCK_DB: f64 = 24.0;

/// Shared by the editor, material layout analysis and composition tools.
/// Only the resolved elements (not this catalog) are used at playback.
pub(crate) static GRAPHIC_TEMPLATES: std::sync::LazyLock<
    std::collections::BTreeMap<String, GraphicTemplate>,
> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../crates/native-overlay/src/graphic-templates.json"
    ))
    .expect("bundled graphic templates")
});

#[derive(Deserialize)]
pub(crate) struct GraphicTemplate {
    pub label: String,
    pub description: String,
    #[serde(flatten)]
    pub slots: std::collections::BTreeMap<String, GraphicSlot>,
}

#[derive(Deserialize)]
pub(crate) struct GraphicSlot {
    pub x: u32,
    pub y: u32,
    pub size: u32,
    pub animation: ArtworkAnimation,
    pub style: Option<String>,
    pub accent: Option<String>,
    pub limit: Option<usize>,
}

pub(crate) fn valid_duck_db(db: f64) -> bool {
    db == 0.0 || (1.0..=MAX_DUCK_DB).contains(&db)
}

/// First frame at or after a time on the editor's frame grid (midFrame).
pub(crate) fn timeline_frame(seconds: f64, fps: f64) -> u64 {
    motion_frame(seconds, fps).max(0) as u64
}

/// A frame index is only meaningful for this exact timeline and output rate.
pub(crate) fn timeline_revision(id: i64, saved: &str, fps: f64) -> String {
    let mut hash = Sha256::new();
    hash.update(id.to_le_bytes());
    hash.update(fps.to_le_bytes());
    hash.update(saved);
    format!("{:x}", hash.finalize())
}

fn timeline_version() -> u32 {
    TIMELINE_VERSION
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    Hevc,
    H264,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodingPriority {
    #[default]
    Speed,
    Quality,
}

/// Presets use fixed canvases; original preserves source dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderResolution {
    #[default]
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "4k")]
    Uhd4k,
    #[serde(rename = "2k")]
    Qhd2k,
    #[serde(rename = "1080p")]
    FullHd1080p,
    #[serde(rename = "portrait")]
    Portrait,
    #[serde(rename = "square")]
    Square,
}

impl RenderResolution {
    pub fn dimensions(self, source_width: u32, source_height: u32) -> (u32, u32) {
        match self {
            Self::Original => {
                // YUV 4:2:0 encoders require even dimensions. Round up instead
                // of cropping the last row/column of an odd-sized source.
                let even = |value: u32| value.max(2).saturating_add(1) & !1;
                (even(source_width), even(source_height))
            }
            Self::Uhd4k => (3840, 2160),
            Self::Qhd2k => (2560, 1440),
            Self::FullHd1080p => (1920, 1080),
            Self::Portrait => (1080, 1920),
            Self::Square => (1080, 1080),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredRenderSettings")]
pub struct RenderSettings {
    pub codec: VideoCodec,
    pub priority: EncodingPriority,
    pub bitrate_kbps: u32,
    pub resolution: RenderResolution,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            codec: VideoCodec::Hevc,
            priority: EncodingPriority::Speed,
            bitrate_kbps: 10_000,
            resolution: RenderResolution::default(),
        }
    }
}

/// Read old projects without writing their obsolete quality-mode fields back.
#[derive(Deserialize)]
struct StoredRenderSettings {
    codec: Option<VideoCodec>,
    priority: Option<EncodingPriority>,
    quality: Option<String>,
    #[serde(default = "default_bitrate_kbps")]
    bitrate_kbps: u32,
    #[serde(default)]
    resolution: RenderResolution,
}

fn default_bitrate_kbps() -> u32 {
    RenderSettings::default().bitrate_kbps
}

impl From<StoredRenderSettings> for RenderSettings {
    fn from(stored: StoredRenderSettings) -> Self {
        let legacy = stored.codec.is_none() && stored.priority.is_none();
        let defaults = Self::default();
        Self {
            codec: stored.codec.unwrap_or(defaults.codec),
            priority: stored.priority.unwrap_or_else(|| {
                if legacy && stored.quality.as_deref() == Some("high") {
                    EncodingPriority::Quality
                } else {
                    defaults.priority
                }
            }),
            bitrate_kbps: match stored.bitrate_kbps {
                0 if legacy => defaults.bitrate_kbps,
                bitrate => bitrate,
            },
            resolution: stored.resolution,
        }
    }
}

impl RenderSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(500..=100_000).contains(&self.bitrate_kbps) {
            return Err("视频码率须在 500–100000 Kbps 之间".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timeline {
    #[serde(default = "timeline_version")]
    pub version: u32,
    #[serde(default)]
    pub clips: Vec<TimelineClip>,
    #[serde(default, deserialize_with = "deserialize_subtitles")]
    pub subtitles: Vec<TimelineSubtitle>,
    /// Tracks drawn over the main track, the bottom one first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<OverlayTrack>,
    /// Authoring preset. Playback uses the resolved element fields, so saved
    /// projects render unchanged even if a preset is revised in a later build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphic_template: Option<String>,
    /// The editor's `SubtitleStyle`, opaque to the backend: subtitles are burned
    /// from the ASS document the editor previews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_style: Option<serde_json::Value>,
    /// Burn the materials' danmaku when exporting.
    #[serde(default)]
    pub danmu: bool,
    #[serde(default, skip_serializing_if = "RenderSettings::is_default")]
    pub render_settings: RenderSettings,
    /// Tracks of sound below the main track, the top one first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<AudioTrack>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            version: TIMELINE_VERSION,
            clips: Vec::new(),
            subtitles: Vec::new(),
            tracks: Vec::new(),
            graphic_template: None,
            subtitle_style: None,
            danmu: false,
            render_settings: RenderSettings::default(),
            audio_tracks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineClip {
    pub id: String,
    pub material_id: i64,
    /// In point within the material, in seconds.
    pub start: f64,
    /// Out point within the material, in seconds.
    pub end: f64,
    /// Of the material's own sound, 0 to [`MAX_VOLUME`].
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub volume: f64,
}

impl TimelineClip {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    /// A split with no change of source or time is not an editorial cut.
    pub(crate) fn continues_into(&self, next: &Self, fps: f64) -> bool {
        self.material_id == next.material_id && (self.end - next.start).abs() <= 0.5 / fps
    }
}

/// What the offline recognizer actually checked, not a claim that the
/// sentence makes sense. Splitting or replaying a clip keeps this evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAsr {
    Unscored,
    TokenFiltered,
}

/// Match only literal text, never a tag name or attribute. Shared with the
/// native SRT reader so an edit cannot split a formatting tag in two.
pub(crate) static SUBTITLE_TAGS: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)<\s*(/?)\s*(b|i|u|s|br|font)\b([^<>]*)>").unwrap()
    });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubtitleEmphasis {
    pub phrase: String,
    pub color: String,
}

impl SubtitleEmphasis {
    pub(crate) fn validate(&self, text: &str) -> Result<(), String> {
        if self.color.len() != 7
            || !self.color.starts_with('#')
            || !self.color[1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Use a #RRGGBB emphasis color".into());
        }
        if self.phrase.trim().is_empty()
            || self.phrase.chars().count() > 1000
            || self.phrase.chars().any(char::is_control)
            || self.phrase.contains(['\u{2028}', '\u{2029}'])
            || !SUBTITLE_TAGS.split(text).any(|s| s.contains(&self.phrase))
        {
            return Err("emphasis.phrase must match 1–1000 non-blank characters on one line of the subtitle, without crossing formatting tags".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineSubtitle {
    pub id: String,
    pub clip_id: String,
    /// Material time of the anchored clip, in seconds.
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis: Option<SubtitleEmphasis>,
    /// Absent for editor text, imported SRTs and legacy timelines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_asr: Option<LocalAsr>,
}

// Both persisted projects and editor commands deserialize timelines. Do not
// let stale metadata reappear if a later edit happens to restore the phrase.
fn deserialize_subtitles<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<TimelineSubtitle>, D::Error> {
    let mut cues = Vec::<TimelineSubtitle>::deserialize(input)?;
    for cue in &mut cues {
        cue.clear_stale_emphasis();
    }
    Ok(cues)
}

impl TimelineSubtitle {
    pub(crate) fn clear_stale_emphasis(&mut self) {
        if self
            .emphasis
            .as_ref()
            .is_some_and(|e| e.validate(&self.text).is_err())
        {
            self.emphasis = None;
        }
    }

    fn span_in(&self, placed: &PlacedClip<'_>) -> Option<(f64, f64)> {
        let start = self.start.max(placed.clip.start);
        let end = self.end.min(placed.clip.end);
        (end - start > 0.0).then_some((
            placed.offset + start - placed.clip.start,
            placed.offset + end - placed.clip.start,
        ))
    }

    /// A continuous-time cue may cross a frame-aligned boundary slightly.
    /// Do not count the rounding difference as a missing word.
    pub(crate) fn truncated_by(&self, clip: &TimelineClip, fps: f64) -> bool {
        (clip.start - self.start).max(self.end - clip.end) * fps >= 1.0 - EPSILON
    }

    /// Compare in the caller's clock (project frames, source frames or seconds).
    /// Either edge of a whole line is a legal cut, including for a removal.
    pub(crate) fn guard_boundary<T: PartialOrd + std::fmt::Display>(
        &self,
        start: T,
        end: T,
        edge: T,
        unit: &str,
    ) -> Result<(), String> {
        if start < edge && edge < end {
            return Err(format!(
                "{unit} {edge} cuts through cue {} [{start},{end}). Use {start} or {end}, or preview cut_project_ranges with snap_dialogue=true.",
                self.id
            ));
        }
        Ok(())
    }

    /// Allow existing losses on each edge independently. A previously hidden
    /// cue, like one on a new clip, must not be revealed in part.
    pub(crate) fn guard_trim(
        &self,
        previous: Option<&TimelineClip>,
        clip: &TimelineClip,
        fps: Option<f64>,
    ) -> Result<(), String> {
        if self.text.trim().is_empty() || self.end <= clip.start || self.start >= clip.end {
            return Ok(());
        }
        let visible = previous.filter(|old| self.start < old.end && self.end > old.start);
        let check = |start, end, edge| {
            if let Some(fps) = fps {
                self.guard_boundary(
                    timeline_frame(start, fps),
                    timeline_frame(end, fps),
                    timeline_frame(edge, fps),
                    "Source frame",
                )
            } else {
                // Replacement uses material seconds, not a probed frame grid.
                // Ignore only round-off from persisted floating-point edits.
                if (edge - start).abs() <= EPSILON || (end - edge).abs() <= EPSILON {
                    return Ok(());
                }
                self.guard_boundary(start, end, edge, "Source second")
            }
        };
        let start = visible.map_or(self.start, |old| self.start.max(old.start));
        let end = visible.map_or(self.end, |old| self.end.min(old.end));
        check(start, self.end, clip.start)?;
        check(self.start, end, clip.end)
    }
}

/// A track above the main one; its items do not overlap in time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayTrack {
    pub id: String,
    /// What the track holds; absent on tracks from before tracks had kinds,
    /// which may hold both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<TrackKind>,
    #[serde(default)]
    pub items: Vec<Overlay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    /// Video overlays.
    Video,
    /// Texts and stickers.
    Sticker,
}

/// Something drawn over the main track, anchored to the clip it starts over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overlay {
    pub id: String,
    pub clip_id: String,
    /// Where it starts, in the anchor clip's material time.
    pub start: f64,
    /// Length in project time.
    pub duration: f64,
    /// Text/sticker motion belongs to the timed item, not the cover artwork.
    #[serde(default, skip_serializing_if = "ArtworkAnimation::is_none")]
    pub animation: ArtworkAnimation,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<ArtworkKeyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphic_role: Option<String>,
    #[serde(flatten)]
    pub content: OverlayContent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtworkAnimation {
    #[default]
    None,
    Pop,
    Rise,
    Reveal,
}

#[derive(Clone, Copy)]
pub(crate) struct ArtworkMotion {
    pub kind: ArtworkAnimation,
    pub first: i64,
    pub last: i64,
    pub enter: i64,
    pub exit: i64,
}

#[derive(Clone, Copy)]
pub(crate) struct ArtworkPose {
    pub scale: f64,
    pub dx: f64,
    pub dy: f64,
    pub opacity: f64,
    pub reveal: f64,
}

impl ArtworkAnimation {
    fn is_none(&self) -> bool {
        *self == Self::None
    }

    /// Keep at least one full-strength frame. One- and two-frame accents
    /// stay static; head trims and render segments never restart the effect.
    pub(crate) fn motion(self, origin: f64, end: f64, fps: f64) -> Option<ArtworkMotion> {
        let first = motion_frame(origin, fps);
        let last = motion_frame(end, fps) - 1;
        let limit = last.saturating_sub(first) / 2;
        if self.is_none() || limit < 1 {
            return None;
        }
        let intervals = |seconds: f64| ((seconds * fps).round() as i64).clamp(1, limit);
        Some(ArtworkMotion {
            kind: self,
            first,
            last,
            enter: intervals(if self == Self::Reveal { 0.55 } else { 0.20 }),
            exit: intervals(0.13),
        })
    }
}

impl ArtworkPose {
    pub const STILL: Self = Self {
        scale: 1.,
        dx: 0.,
        dy: 0.,
        opacity: 1.,
        reveal: 1.,
    };
}

impl ArtworkMotion {
    /// Mirrors artworkPoseAt. The transparent endpoints lie just outside
    /// the visible span, so even the first and last frames are selectable.
    pub fn pose(self, frame: i64) -> ArtworkPose {
        let into = frame - self.first;
        let left = self.last - frame;
        let a = 1. - (into as f64 / self.enter as f64).clamp(0., 1.);
        let b = 1. - (left as f64 / self.exit as f64).clamp(0., 1.);
        let opacity = ((into + 1) as f64 / (self.enter + 1) as f64)
            .min((left + 1) as f64 / (self.exit + 1) as f64)
            .clamp(0., 1.);
        match self.kind {
            ArtworkAnimation::Reveal => ArtworkPose {
                reveal: ((into + 1) as f64 / (self.enter + 1) as f64).clamp(0., 1.),
                opacity: ((left + 1) as f64 / (self.exit + 1) as f64).clamp(0., 1.),
                ..ArtworkPose::STILL
            },
            ArtworkAnimation::Pop => ArtworkPose {
                scale: 1. + a * a * (0.5 - 0.7 * a) - 0.08 * b * b,
                dx: 0.,
                dy: 0.,
                opacity,
                reveal: 1.,
            },
            ArtworkAnimation::Rise => ArtworkPose {
                scale: 1.,
                dx: 0.,
                dy: 36. * a * a - 20. * b * b,
                opacity,
                reveal: 1.,
            },
            ArtworkAnimation::None => ArtworkPose::STILL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OverlayContent {
    /// Drawn by the editor, which sends the picture to burn with an export.
    Text {
        element: serde_json::Value,
    },
    /// Drawn by the editor, like a text.
    Sticker {
        element: serde_json::Value,
    },
    Video(VideoOverlay),
}

/// Normalized source edges, after autorotation and before overlay placement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoCrop {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl VideoCrop {
    pub(crate) fn fractions(self) -> (f64, f64) {
        (self.right - self.left, self.bottom - self.top)
    }

    pub(crate) fn validate(self) -> Result<(), String> {
        if !(0. <= self.left
            && self.left < self.right
            && self.right <= 1.
            && 0. <= self.top
            && self.top < self.bottom
            && self.bottom <= 1.)
        {
            return Err("crop requires 0 <= left < right <= 1 and 0 <= top < bottom <= 1".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoOverlay {
    pub material_id: i64,
    /// Material time shown at the overlay's start.
    pub source_start: f64,
    /// Present only for muted replays. Zero holds one source picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<VideoCrop>,
    /// 0 to [`MAX_VOLUME`].
    #[serde(default = "full_volume")]
    pub volume: f64,
    /// 0 to 1; opaque when absent.
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub opacity: f64,
    pub element: VideoPlacement,
    /// The editable element is the target. Old overlays are static.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<VideoMotion>,
}

impl VideoOverlay {
    /// `elapsed` includes any hidden head and is always in project seconds.
    pub(crate) fn source_at(&self, elapsed: f64) -> f64 {
        self.source_start + elapsed * self.playback_rate.unwrap_or(1.)
    }

    pub(crate) fn validate_replay(&self, length: f64, limit: f64) -> Result<(), String> {
        if let Some(crop) = self.crop {
            if self.playback_rate.is_none() {
                return Err("crop requires a muted replay with playback_rate".into());
            }
            crop.validate()?;
        }
        let Some(rate) = self.playback_rate else {
            return Ok(());
        };
        if !(rate == 0. || (0.25..=4.).contains(&rate))
            || self.volume != 0.
            || self.motion.is_some()
        {
            return Err("回放必须静音，不能叠加推拉镜头，倍率为 0 或 0.25–4".into());
        }
        // A hold consumes no interval but still needs a real frame before EOF.
        if !(self.source_start >= 0.
            && self.source_start < limit
            && length > 0.
            && self.source_at(length) <= limit + EPSILON)
        {
            return Err("回放超出视频素材范围".into());
        }
        Ok(())
    }

    pub(crate) fn validate_crop(&self, (width, height): (u32, u32)) -> Result<(), String> {
        if let Some(crop) = self.crop {
            let (fw, fh) = crop.fractions();
            let (w, h) = (fw * f64::from(width), fh * f64::from(height));
            if w < 2. || h < 2. || self.element.width * h / w > 8192. {
                return Err("回放裁剪需至少 2×2 像素，放大后高度不可超过 8192".into());
            }
        }
        Ok(())
    }
}

/// Interpolate center and width together, leaving rotation and opacity alone.
/// Frame counts are intervals: a four-frame push reaches its target at +4.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoMotion {
    pub from_x: f64,
    pub from_y: f64,
    pub from_width: f64,
    pub ease_in_frames: u32,
    pub ease_out_frames: u32,
}

/// First frame on or after a project boundary. The untrimmed start can be
/// negative: a head trim advances the animation as well as the video source.
pub(crate) fn motion_frame(seconds: f64, fps: f64) -> i64 {
    (seconds * fps - EPSILON).ceil() as i64
}

/// A linear dip to black/white: a full-strength frame at the cut, or
/// one on each side for an even duration. Transparent just outside [first,end).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TransitionFade {
    pub first: i64,
    pub end: i64,
    pub ramp: i64,
}

impl TransitionFade {
    pub fn new(origin: f64, end: f64, fps: f64) -> Self {
        let first = motion_frame(origin, fps);
        let end = motion_frame(end, fps);
        Self {
            first,
            end,
            ramp: ((end - first + 1) / 2).max(1),
        }
    }

    pub fn opacity(self, frame: i64) -> f32 {
        let distance = (frame - self.first + 1).min(self.end - frame);
        (distance as f32 / self.ramp as f32).clamp(0., 1.)
    }
}

impl VideoMotion {
    pub(crate) fn placement(
        self,
        target: &VideoPlacement,
        start: f64,
        end: f64,
        frame: u64,
        fps: f64,
    ) -> VideoPlacement {
        // See also videoPlacementAt and the per-frame FFmpeg expressions.
        let ramp = |elapsed: f64, frames: u32| {
            if frames == 0 {
                1.
            } else {
                (elapsed / f64::from(frames)).clamp(0., 1.)
            }
        };
        let into = frame as f64 - motion_frame(start, fps) as f64;
        let left = motion_frame(end, fps) as f64 - 1. - frame as f64;
        let t = ramp(into, self.ease_in_frames).min(ramp(left, self.ease_out_frames));
        let progress = t * t * (3. - 2. * t);
        let mix = |from: f64, to: f64| from + (to - from) * progress;
        VideoPlacement {
            x: mix(self.from_x, target.x),
            y: mix(self.from_y, target.y),
            width: mix(self.from_width, target.width),
            rotation: target.rotation,
        }
    }
}

fn full_volume() -> f64 {
    1.0
}

fn is_full_volume(volume: &f64) -> bool {
    *volume == 1.0
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// Where a video overlay sits on the 1920×1080 picture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoPlacement {
    /// Center.
    pub x: f64,
    pub y: f64,
    /// The height follows the material's aspect ratio.
    pub width: f64,
    /// Degrees, clockwise.
    #[serde(default)]
    pub rotation: f64,
}

impl Overlay {
    pub(crate) fn is_motion(&self) -> bool {
        matches!(&self.content, OverlayContent::Sticker { element }
            if element.get("motion").is_some()
                || element["src"].as_str().is_some_and(|s| s.starts_with("motion:")))
    }

    pub(crate) fn motion_element(
        &self,
    ) -> Result<Option<native_overlay::cover::MotionElement>, String> {
        let OverlayContent::Sticker { element } = &self.content else {
            return Ok(None);
        };
        if !self.is_motion() {
            return Ok(None);
        }
        if self.graphic_role.is_some()
            || !self.keyframes.is_empty()
            || self.animation != ArtworkAnimation::None
        {
            return Err("动态组件不能同时使用模板位置、入场预设或额外关键帧".into());
        }
        let component = native_overlay::cover::MotionElement::deserialize(element)
            .map_err(|e| e.to_string())?;
        component.validate()?;
        Ok(Some(component))
    }

    /// A permanent trim moves the animation's zero relative to the new item.
    /// A non-destructive main-track trim instead uses PlacedOverlay::skip.
    pub(crate) fn shift_motion(&mut self, frames: i64, fps: f64) -> Result<(), String> {
        if frames != 0 {
            if let Some(component) = self.motion_element()? {
                if let OverlayContent::Sticker { element } = &mut self.content {
                    element["motion"]["delay"] = serde_json::json!((component.motion.delay
                        - frames as f64 / fps)
                        .clamp(-86400., 60.));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn bounded_by_main(&self) -> bool {
        self.is_effect() || self.video().is_some_and(|v| v.playback_rate.is_some())
    }

    pub(crate) fn is_effect(&self) -> bool {
        matches!(&self.content, OverlayContent::Sticker { element }
            if element["src"].as_str().is_some_and(|s| s.starts_with("effect:")))
    }

    pub(crate) fn is_shape(&self) -> bool {
        matches!(&self.content, OverlayContent::Sticker { element }
            if element.get("shape").is_some()
                || element["src"].as_str().is_some_and(|s| s.starts_with("shape:")))
    }

    pub(crate) fn validate_shape(&self) -> Result<(), String> {
        if !self.is_shape() {
            return Ok(());
        }
        if self.graphic_role.is_some() {
            return Err("Shapes cannot occupy a template sticker slot".into());
        }
        if let OverlayContent::Sticker { element } = &self.content {
            native_overlay::cover::Element::deserialize(element)
                .map_err(|e| e.to_string())?
                .validate_shape()?;
        }
        Ok(())
    }

    /// Reserved project stickers never fall back to an imported asset or
    /// accept an ordinary sticker transform on top of the built-in effect.
    pub(crate) fn frame_effect(&self) -> Result<Option<FrameEffect>, String> {
        let OverlayContent::Sticker { element } = &self.content else {
            return Ok(None);
        };
        if !self.is_effect() {
            return Ok(None);
        }
        if element["kind"] != "sticker"
            || element["rotation"].as_f64() != Some(0.)
            || element["flip"] != false
            || self.is_motion()
            || self.is_shape()
            || self.graphic_role.is_some()
            || !self.keyframes.is_empty()
            || self.animation != ArtworkAnimation::None
        {
            return Err("Frame effects cannot use sticker transforms, roles or animation".into());
        }
        let effect = FrameEffect::deserialize(element).map_err(|e| e.to_string())?;
        effect.validate()?;
        // Backdrops have no editable transform. Keep their saved sticker
        // geometry in editor space, independent of the chosen output canvas.
        if matches!(effect, FrameEffect::Backdrop { .. })
            && (element["id"].as_u64().is_none_or(|id| id > u32::MAX as u64)
                || element["x"].as_f64() != Some(960.)
                || element["y"].as_f64() != Some(540.)
                || element["size"].as_f64() != Some(1920.)
                || element["aspect"]
                    .as_f64()
                    .is_none_or(|aspect| (aspect - 16. / 9.).abs() > EPSILON))
        {
            return Err("Backdrop needs a sticker id and full-frame 1920×1080 geometry".into());
        }
        if effect.is_transition() && !(0.0..=10. + EPSILON).contains(&self.duration) {
            return Err("Transition duration cannot exceed 10 seconds".into());
        }
        Ok(Some(effect))
    }

    pub fn video(&self) -> Option<&VideoOverlay> {
        match &self.content {
            OverlayContent::Video(video) => Some(video),
            _ => None,
        }
    }

    /// The kind of track it goes on.
    pub fn track_kind(&self) -> TrackKind {
        match self.content {
            OverlayContent::Video(_) => TrackKind::Video,
            OverlayContent::Text { .. } | OverlayContent::Sticker { .. } => TrackKind::Sticker,
        }
    }
}

/// A track below the main one; its items do not overlap in time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub id: String,
    #[serde(default)]
    pub items: Vec<AudioItem>,
}

/// Sound heard with the main track, anchored to the clip it starts over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioItem {
    pub id: String,
    pub clip_id: String,
    /// Where it starts, in the anchor clip's material time.
    pub start: f64,
    /// Length in project time.
    pub duration: f64,
    #[serde(flatten)]
    pub source: AudioSource,
    /// Time in the source heard at the item's start.
    #[serde(default)]
    pub source_start: f64,
    /// 0 to [`MAX_VOLUME`].
    #[serde(default = "full_volume")]
    pub volume: f64,
    /// Seconds the sound fades in over from where it is first heard, and out
    /// over until where it is last heard.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: f64,
    /// Positive attenuation during subtitled dialogue. Zero leaves the mix alone.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duck_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AudioSource {
    /// A file of the audio library.
    File { audio_id: i64 },
    /// The sound of a material, without its picture.
    Material { material_id: i64 },
}

impl AudioItem {
    pub fn material_id(&self) -> Option<i64> {
        match self.source {
            AudioSource::Material { material_id } => Some(material_id),
            AudioSource::File { .. } => None,
        }
    }

    pub fn audio_id(&self) -> Option<i64> {
        match self.source {
            AudioSource::File { audio_id } => Some(audio_id),
            AudioSource::Material { .. } => None,
        }
    }
}

/// A clip together with where it starts on the project timeline.
pub struct PlacedClip<'a> {
    pub clip: &'a TimelineClip,
    pub offset: f64,
}

/// The visible part of an overlay, in project time.
pub struct PlacedOverlay<'a> {
    pub overlay: &'a Overlay,
    pub start: f64,
    pub end: f64,
    /// How much is hidden before `start`, cut off with the head of its clip; a
    /// video overlay advances through its material at its own rate.
    pub skip: f64,
}

/// The part of an audio item that is heard, in project time.
pub struct PlacedAudio<'a> {
    pub item: &'a AudioItem,
    pub start: f64,
    pub end: f64,
    /// How much is cut off before `start` with the head of its clip, which
    /// its source skips.
    pub skip: f64,
}

// Keep these project-time ramps in sync with project-timeline.ts. Join pauses
// too short for a complete release and attack, rather than stacking ramps.
const DUCK_ATTACK: f64 = 0.15;
const DUCK_RELEASE: f64 = 0.45;

#[derive(Default)]
pub(crate) struct Dialogue(Vec<(f64, f64)>);

impl Dialogue {
    /// Linear gain knots in project seconds, clipped *after* adding the ramps.
    /// An item starting mid-sentence or ending mid-ramp keeps the gain there.
    pub(crate) fn envelope(&self, start: f64, end: f64, db: f64) -> Vec<(f64, f64)> {
        if db == 0.0 || !valid_duck_db(db) || end <= start {
            return Vec::new();
        }
        let low = 10_f64.powf(-db / 20.0);
        let first = self.0.partition_point(|&(_, b)| b + DUCK_RELEASE <= start);
        let mut points = Vec::new();
        for &(a, b) in &self.0[first..] {
            if a - DUCK_ATTACK >= end {
                break;
            }
            let gain = |t: f64| {
                let outside = ((a - t) / DUCK_ATTACK).max((t - b) / DUCK_RELEASE);
                low + (1.0 - low) * outside.clamp(0.0, 1.0)
            };
            if points.is_empty() {
                points.push((start, gain(start)));
            }
            for (t, g) in [
                (a - DUCK_ATTACK, 1.0),
                (a, low),
                (b, low),
                (b + DUCK_RELEASE, 1.0),
            ] {
                if start < t && t < end {
                    points.push((t, g));
                }
            }
            if b + DUCK_RELEASE >= end {
                points.push((end, gain(end)));
                return points;
            }
        }
        if !points.is_empty() {
            points.push((end, 1.0));
        }
        points
    }
}

/// The visible part of something anchored at `start` of a clip and
/// running `duration` on, maybe past the main track, as `(start, end, skip)`
/// in project time like a [`PlacedOverlay`]; `None` when none of it is.
fn anchored_span(clip: &PlacedClip<'_>, start: f64, duration: f64) -> Option<(f64, f64, f64)> {
    // Anchored past the out point, it was trimmed away with its clip.
    if start >= clip.clip.end {
        return None;
    }
    let from = clip.offset + start - clip.clip.start;
    let shown = from.max(clip.offset);
    let end = from + duration;
    (end - shown > EPSILON).then_some((shown, end, shown - from))
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

impl Timeline {
    pub fn parse(json: &str) -> Result<Self, String> {
        if json.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(json).map_err(|e| format!("时间轴数据无效: {e}"))
    }

    pub fn to_json(&self) -> String {
        // Serializing plain data cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    /// One full-length clip per material, in order.
    pub fn from_materials(materials: &[(i64, f64)]) -> Self {
        Self {
            clips: materials
                .iter()
                .map(|&(material_id, duration)| TimelineClip {
                    id: new_id(),
                    material_id,
                    start: 0.0,
                    end: duration,
                    volume: 1.0,
                })
                .collect(),
            ..Self::default()
        }
    }

    pub fn placed(&self) -> Vec<PlacedClip<'_>> {
        self.placements().collect()
    }

    /// Resolve the main image only. Use the same half-open frame grid for
    /// inspection and saved freezes without rounding fractional source cuts.
    pub(crate) fn main_picture(&self, fps: f64, frame: u64) -> Option<(&TimelineClip, f64)> {
        let placed = self.placements().find(|p| {
            let span =
                timeline_frame(p.offset, fps)..timeline_frame(p.offset + p.clip.duration(), fps);
            span.contains(&frame)
        })?;
        let at = placed.clip.start + (frame as f64 / fps - placed.offset).max(0.);
        Some((placed.clip, at))
    }

    fn placements(&self) -> impl Iterator<Item = PlacedClip<'_>> {
        let mut offset = 0.0;
        self.clips.iter().map(move |clip| {
            let placed = PlacedClip { clip, offset };
            offset += clip.duration();
            placed
        })
    }

    fn clip_anchors(&self) -> HashMap<&str, PlacedClip<'_>> {
        let mut anchors = HashMap::with_capacity(self.clips.len());
        for placed in self.placements() {
            // Preserve the first match even for timelines with duplicate clip IDs.
            anchors.entry(placed.clip.id.as_str()).or_insert(placed);
        }
        anchors
    }

    /// How long the clips of the main track last together.
    pub fn main_duration(&self) -> f64 {
        self.clips.iter().map(TimelineClip::duration).sum()
    }

    /// How long the project lasts: until the end of the main track, or of
    /// the overlays and audio items running on past it.
    pub fn duration(&self) -> f64 {
        let overlays = self.placed_overlays().into_iter().map(|placed| placed.end);
        let audio = self.placed_audio().into_iter().map(|placed| placed.end);
        overlays.chain(audio).fold(self.main_duration(), f64::max)
    }

    /// Project-time span of a subtitle, or `None` when it is hidden.
    pub fn subtitle_span(&self, subtitle: &TimelineSubtitle) -> Option<(f64, f64)> {
        let placed = self.placements().find(|p| p.clip.id == subtitle.clip_id)?;
        subtitle.span_in(&placed)
    }

    /// Nonblank cues in saved order, trimmed to their anchors in project time.
    pub(crate) fn visible_subtitles(&self) -> impl Iterator<Item = (f64, f64, &TimelineSubtitle)> {
        self.visible_subtitles_on(|_| true)
    }

    fn visible_subtitles_on<'a>(
        &'a self,
        include: impl Fn(&TimelineClip) -> bool + 'a,
    ) -> impl Iterator<Item = (f64, f64, &'a TimelineSubtitle)> {
        let anchors = LazyCell::new(|| self.clip_anchors());
        self.subtitles.iter().filter_map(move |cue| {
            let placed = anchors.get(cue.clip_id.as_str())?;
            let (start, end) = cue.span_in(placed)?;
            (!cue.text.trim().is_empty() && include(placed.clip)).then_some((start, end, cue))
        })
    }

    pub(crate) fn dialogue(&self, has_audio: impl Fn(i64) -> bool) -> Dialogue {
        let mut spans: Vec<_> = self
            .visible_subtitles_on(|clip| clip.volume > 0.0 && has_audio(clip.material_id))
            .map(|(a, b, _)| (a, b))
            .collect();
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged = Dialogue::default();
        for (start, end) in spans {
            if let Some((_, last)) = merged.0.last_mut() {
                if start - *last <= DUCK_RELEASE + DUCK_ATTACK + EPSILON {
                    *last = last.max(end);
                    continue;
                }
            }
            merged.0.push((start, end));
        }
        merged
    }

    pub fn has_visible_subtitles(&self) -> bool {
        self.visible_subtitles().next().is_some()
    }

    /// Visible overlays, the bottom track first and each track's items in
    /// order, which is the order they are drawn in.
    pub fn placed_overlays(&self) -> Vec<PlacedOverlay<'_>> {
        let anchors = LazyCell::new(|| self.clip_anchors());
        let main_end = LazyCell::new(|| self.main_duration());
        self.tracks
            .iter()
            .flat_map(|track| &track.items)
            .filter_map(|overlay| {
                let clip = anchors.get(overlay.clip_id.as_str())?;
                let (start, mut end, skip) = anchored_span(clip, overlay.start, overlay.duration)?;
                // Neither replays nor effects create a black tail after a main-track trim.
                if overlay.bounded_by_main() {
                    end = end.min(*main_end);
                    if end - start <= EPSILON {
                        return None;
                    }
                }
                Some(PlacedOverlay {
                    overlay,
                    start,
                    end,
                    skip,
                })
            })
            .collect()
    }

    /// The audio items heard, the top track first and each track's items in
    /// order.
    pub fn placed_audio(&self) -> Vec<PlacedAudio<'_>> {
        let anchors = LazyCell::new(|| self.clip_anchors());
        self.audio_items()
            .filter_map(|item| {
                let clip = anchors.get(item.clip_id.as_str())?;
                let (start, end, skip) = anchored_span(clip, item.start, item.duration)?;
                Some(PlacedAudio {
                    item,
                    start,
                    end,
                    skip,
                })
            })
            .collect()
    }

    fn same_structure(&self, other: &Timeline) -> bool {
        self.version == other.version
            && self.clips == other.clips
            && self.tracks == other.tracks
            && self.graphic_template == other.graphic_template
            && self.audio_tracks == other.audio_tracks
            && self.subtitle_style == other.subtitle_style
    }

    /// Bring the backend's own edits of a saved timeline into this one, which
    /// is being edited. Between `base`, the saved timeline the editor last
    /// knew, and `saved`, the saved one now, the backend may switch danmaku,
    /// remove the clips of a deleted material and fill clips that had none
    /// with recognized subtitles. Other editors can also update a clip's
    /// cues; conflicting cue lists must not replace one another. The
    /// editor merges the same way when it hears of a change.
    pub fn merge_saved_edits(&mut self, base: &Timeline, saved: &Timeline) -> Result<(), String> {
        self.danmu = saved.danmu;
        self.render_settings = saved.render_settings.clone();
        // Replay the same deletions on the base. Any other structural change
        // belongs to another editor, not to the snapshot we're about to save.
        let mut expected = base.clone();
        let remaining: HashSet<_> = saved.material_references().collect();
        for material_id in base.material_ids() {
            if !remaining.contains(&material_id) {
                expected.remove_material(material_id);
                self.remove_material(material_id);
            }
        }
        let remaining: HashSet<_> = saved.audio_references().collect();
        for audio_id in base.audio_ids() {
            if !remaining.contains(&audio_id) {
                expected.remove_audio(audio_id);
                self.remove_audio(audio_id);
            }
        }
        if !expected.same_structure(saved) && !self.same_structure(saved) {
            return Err("时间轴已在其他窗口修改。请先保留本地修改，再重新载入切片。".into());
        }
        // Compare each clip's whole cue list, just as the editor does on refresh.
        fn by_clip(timeline: &Timeline) -> std::collections::HashMap<&str, Vec<&TimelineSubtitle>> {
            let mut groups = std::collections::HashMap::<_, Vec<_>>::new();
            for cue in &timeline.subtitles {
                groups.entry(cue.clip_id.as_str()).or_default().push(cue);
            }
            groups
        }
        let before = by_clip(base);
        let ours = by_clip(self);
        let theirs = by_clip(saved);
        let mut replace = std::collections::HashSet::new();
        for clip in &self.clips {
            let id = clip.id.as_str();
            let (original, local, remote) = (before.get(id), ours.get(id), theirs.get(id));
            if original == remote || local == remote {
                continue;
            }
            if local != original {
                return Err("同一片段的字幕已在其他窗口修改。请先复制本地字幕，再撤销冲突编辑或重新载入切片。".into());
            }
            replace.insert(id);
        }
        self.subtitles
            .retain(|s| !replace.contains(s.clip_id.as_str()));
        self.subtitles.extend(
            saved
                .subtitles
                .iter()
                .filter(|s| replace.contains(s.clip_id.as_str()))
                .cloned(),
        );
        Ok(())
    }

    /// Distinct materials in timeline order: the main track's, then those of
    /// video overlays, then those heard on audio tracks.
    pub fn material_ids(&self) -> Vec<i64> {
        distinct(self.material_references())
    }

    fn material_references(&self) -> impl Iterator<Item = i64> + '_ {
        let overlays = self
            .tracks
            .iter()
            .flat_map(|track| &track.items)
            .filter_map(Overlay::video)
            .map(|video| video.material_id);
        let sounds = self.audio_items().filter_map(AudioItem::material_id);
        self.clips
            .iter()
            .map(|clip| clip.material_id)
            .chain(overlays)
            .chain(sounds)
    }

    /// Distinct files of the audio library heard, in timeline order.
    pub fn audio_ids(&self) -> Vec<i64> {
        distinct(self.audio_references())
    }

    fn audio_references(&self) -> impl Iterator<Item = i64> + '_ {
        self.audio_items().filter_map(AudioItem::audio_id)
    }

    pub fn uses_audio(&self, audio_id: i64) -> bool {
        self.audio_references().any(|id| id == audio_id)
    }

    fn audio_items(&self) -> impl Iterator<Item = &AudioItem> {
        self.audio_tracks.iter().flat_map(|track| &track.items)
    }

    pub fn uses_material(&self, material_id: i64) -> bool {
        self.material_references().any(|id| id == material_id)
    }

    /// Drop the material's clips with the subtitles and overlays anchored to
    /// them, the video overlays showing it and the audio items playing its
    /// sound. Other audio items anchored to its clips move on to the clips
    /// that take their place.
    pub fn remove_material(&mut self, material_id: i64) -> bool {
        let removed: Vec<String> = self
            .clips
            .iter()
            .filter(|clip| clip.material_id == material_id)
            .map(|clip| clip.id.clone())
            .collect();
        let items = self.item_count();
        self.retain_audio(|item| item.material_id() != Some(material_id));
        self.reanchor_audio(&removed);
        self.clips.retain(|clip| clip.material_id != material_id);
        self.subtitles
            .retain(|subtitle| !removed.contains(&subtitle.clip_id));
        for track in &mut self.tracks {
            track.items.retain(|overlay| {
                !removed.contains(&overlay.clip_id)
                    && overlay
                        .video()
                        .is_none_or(|video| video.material_id != material_id)
            });
        }
        self.tracks.retain(|track| !track.items.is_empty());
        !removed.is_empty() || self.item_count() != items
    }

    /// Drop the audio items playing a file of the audio library.
    pub fn remove_audio(&mut self, audio_id: i64) -> bool {
        let items = self.item_count();
        self.retain_audio(|item| item.audio_id() != Some(audio_id));
        self.item_count() != items
    }

    fn retain_audio(&mut self, mut keep: impl FnMut(&AudioItem) -> bool) {
        for track in &mut self.audio_tracks {
            track.items.retain(&mut keep);
        }
        self.audio_tracks.retain(|track| !track.items.is_empty());
    }

    /// Move the audio items anchored to the clips of `removed`, which are
    /// about to go, onto the first clip after them that stays: where those
    /// clips were, playing on from where each was first heard. Those with no
    /// clip after them, or not heard at all, go.
    fn reanchor_audio(&mut self, removed: &[String]) {
        let placed = self.placed();
        let mut moves = Vec::new();
        for (track, items) in self.audio_tracks.iter().enumerate() {
            for (index, item) in items.items.iter().enumerate() {
                let Some(at) = placed.iter().position(|p| p.clip.id == item.clip_id) else {
                    continue;
                };
                if !removed.contains(&item.clip_id) {
                    continue;
                }
                let clip = &placed[at];
                let from = clip.offset + item.start - clip.clip.start;
                let skip = (clip.offset - from).max(0.0);
                let heard = item.start < clip.clip.end && item.duration - skip > EPSILON;
                let next = placed[at + 1..]
                    .iter()
                    .find(|p| !removed.contains(&p.clip.id))
                    .filter(|_| heard)
                    .map(|p| (p.clip.id.clone(), p.clip.start));
                moves.push((track, index, next, skip));
            }
        }
        let mut gone = Vec::new();
        for (track, index, next, skip) in moves {
            let item = &mut self.audio_tracks[track].items[index];
            match next {
                Some((clip_id, start)) => {
                    item.clip_id = clip_id;
                    item.start = start;
                    item.source_start += skip;
                    item.duration -= skip;
                }
                None => gone.push(item.id.clone()),
            }
        }
        self.retain_audio(|item| !gone.contains(&item.id));
    }

    fn item_count(&self) -> usize {
        let overlays: usize = self.tracks.iter().map(|track| track.items.len()).sum();
        overlays + self.audio_items().count()
    }

    /// Make `clips` the main track. Subtitles, overlays and sounds anchored to
    /// a clip whose id stays on it follow that clip; those of the others go
    /// with them.
    pub fn replace_clips(&mut self, clips: Vec<TimelineClip>) {
        self.clips = clips;
        let kept: Vec<String> = self.clips.iter().map(|clip| clip.id.clone()).collect();
        self.subtitles
            .retain(|subtitle| kept.contains(&subtitle.clip_id));
        for track in &mut self.tracks {
            track
                .items
                .retain(|overlay| kept.contains(&overlay.clip_id));
        }
        self.tracks.retain(|track| !track.items.is_empty());
        self.retain_audio(|item| kept.contains(&item.clip_id));
    }

    /// Anchor material-time cues to `clip_id`, replacing its existing subtitles.
    pub fn set_clip_subtitles(&mut self, clip_id: &str, cues: Vec<(f64, f64, String)>) {
        self.subtitles
            .retain(|subtitle| subtitle.clip_id != clip_id);
        self.subtitles
            .extend(cues.into_iter().map(|(start, end, text)| TimelineSubtitle {
                id: new_id(),
                clip_id: clip_id.to_string(),
                start,
                end,
                text,
                emphasis: None,
                local_asr: None,
            }));
    }

    /// Check clip ranges against the materials' lengths, and what audio
    /// items play against those of their sources: materials, or files of the
    /// audio library.
    pub fn validate(
        &self,
        material_duration: impl Fn(i64) -> Option<f64>,
        audio_duration: impl Fn(i64) -> Option<f64>,
    ) -> Result<(), String> {
        self.render_settings.validate()?;
        self.validate_keyframes(MAX_FPS)?;
        if self.clips.is_empty() {
            return Err("时间轴上没有片段".to_string());
        }
        for (index, clip) in self.clips.iter().enumerate() {
            let Some(duration) = material_duration(clip.material_id) else {
                return Err(format!("第 {} 个片段的素材不存在", index + 1));
            };
            let valid = clip.start.is_finite()
                && clip.end.is_finite()
                && clip.start >= 0.0
                && clip.end > clip.start
                // Durations of legacy materials are probed lazily and may be 0.
                && (duration <= 0.0 || clip.end <= duration + 0.5)
                && is_volume(clip.volume);
            if !valid {
                return Err(format!("第 {} 个片段的范围无效", index + 1));
            }
        }
        if self.audio_items().any(|item| !valid_duck_db(item.duck_db)) {
            return Err("对白避让必须为 0 或 1–24 dB".into());
        }
        for placed in self.placed_audio() {
            let item = placed.item;
            let duration = match item.source {
                AudioSource::File { audio_id } => audio_duration(audio_id),
                AudioSource::Material { material_id } => material_duration(material_id),
            };
            let Some(duration) = duration else {
                return Err("音频轨上的声音文件不存在".to_string());
            };
            let start = item.source_start + placed.skip;
            let valid = start.is_finite()
                && start >= 0.0
                && (duration <= 0.0 || start + placed.end - placed.start <= duration + 0.5)
                && is_volume(item.volume)
                && [item.fade_in, item.fade_out]
                    .iter()
                    .all(|fade| fade.is_finite() && *fade >= 0.0);
            if !valid {
                return Err("音频轨上的声音范围无效".to_string());
            }
        }
        let misplaced = self.tracks.iter().any(|track| {
            track
                .kind
                .is_some_and(|kind| track.items.iter().any(|item| item.track_kind() != kind))
        });
        if misplaced {
            return Err("轨道上有不属于该轨道类型的内容".to_string());
        }
        for placed in self.placed_overlays() {
            placed.overlay.frame_effect()?;
            placed.overlay.motion_element()?;
            placed.overlay.validate_shape()?;
            let Some(video) = placed.overlay.video() else {
                continue;
            };
            let Some(duration) = material_duration(video.material_id) else {
                return Err("画中画的素材不存在".to_string());
            };
            // Review intentionally leaves unsampled materials unprobed.
            let limit = if duration == 0. {
                f64::INFINITY
            } else {
                duration
            };
            video.validate_replay(placed.overlay.duration, limit)?;
            let start = video.source_at(placed.skip);
            let placement = &video.element;
            let valid = start.is_finite()
                && start >= 0.0
                && (video.playback_rate.is_some()
                    || duration <= 0.0
                    || start + placed.end - placed.start <= duration + 0.5)
                && is_volume(video.volume)
                && [placement.x, placement.y, placement.rotation]
                    .iter()
                    .all(|value| value.is_finite())
                && placement.width.is_finite()
                && placement.width >= 1.0
                && video.motion.is_none_or(|motion| {
                    (0.0..=1920.).contains(&motion.from_x)
                        && (0.0..=1080.).contains(&motion.from_y)
                        && (1.0..=7680.).contains(&motion.from_width)
                        && placement.width <= 7680.
                })
                && (0.0..=1.0).contains(&video.opacity);
            if !valid {
                return Err("画中画的范围无效".to_string());
            }
        }
        Ok(())
    }

    /// Identifies an export: a different hash means the output is stale.
    pub fn render_hash(&self, extra: &str) -> String {
        let mut hasher = Sha256::new();
        // Invalidate complete upload renders made with source-oriented presets.
        // Segment keys already include the resolved canvas dimensions.
        hasher.update(b"project-render-v4\0");
        hasher.update(self.to_json().as_bytes());
        hasher.update([0]);
        hasher.update(extra.as_bytes());
        hasher
            .finalize()
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Map each clip's visible material danmaku (`ts` in ms from the material
    /// start) onto the project timeline at `fps`.
    ///
    /// Each lands in the middle of the frame before the first one showing it,
    /// counted from its clip's first frame on the project's frame grid. Moved
    /// by whole frames with its clip, a danmaku then moves by as many frames,
    /// however its time is rounded on the way to an ASS document.
    pub fn map_danmus<'a>(
        &self,
        fps: f64,
        material_danmus: impl Fn(i64) -> Option<&'a [DanmuEntry]>,
    ) -> Vec<DanmuEntry> {
        let mut mapped = Vec::new();
        for placed in self.placed() {
            let Some(danmus) = material_danmus(placed.clip.material_id) else {
                continue;
            };
            let start = (placed.clip.start * 1000.0).round() as i64;
            let end = (placed.clip.end * 1000.0).round() as i64;
            let first_frame = (placed.offset * fps).round();
            mapped.extend(
                danmus
                    .iter()
                    .filter(|danmu| danmu.ts >= start && danmu.ts < end)
                    .map(|danmu| {
                        let into = danmu.ts as f64 / 1000.0 - placed.clip.start;
                        let frame = first_frame + (into * fps - EPSILON).ceil();
                        DanmuEntry {
                            ts: ((frame - 0.5) / fps * 1000.0).round().max(0.0) as i64,
                            ..danmu.clone()
                        }
                    }),
            );
        }
        mapped.sort_by_key(|danmu| danmu.ts);
        mapped
    }
}

fn is_volume(volume: f64) -> bool {
    (0.0..=MAX_VOLUME).contains(&volume)
}

/// `ids` without repeats, in order.
fn distinct(mut ids: impl Iterator<Item = i64>) -> Vec<i64> {
    // Most edits reuse a handful of sources. Only pay for a hash table once
    // the distinct list grows, regardless of how many times a clip is split.
    let mut result = Vec::new();
    for id in ids.by_ref() {
        if result.contains(&id) {
            continue;
        }
        result.push(id);
        if result.len() == 32 {
            let mut seen: HashSet<_> = result.iter().copied().collect();
            result.extend(ids.filter(|&id| seen.insert(id)));
            break;
        }
    }
    result
}

/// Parse SRT into `(start, end, text)` cues in seconds.
pub fn srt_cues(content: &str) -> Vec<(f64, f64, String)> {
    let seconds = |time: &srtparse::Time| {
        time.hours as f64 * 3600.0
            + time.minutes as f64 * 60.0
            + time.seconds as f64
            + time.milliseconds as f64 / 1000.0
    };
    srtparse::from_str(content)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    (
                        seconds(&item.start_time),
                        seconds(&item.end_time),
                        item.text.clone(),
                    )
                })
                .filter(|(start, end, _)| end > start)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: &str, material_id: i64, start: f64, end: f64) -> TimelineClip {
        TimelineClip {
            id: id.into(),
            material_id,
            start,
            end,
            volume: 1.0,
        }
    }

    fn subtitle(clip_id: &str, start: f64, end: f64) -> TimelineSubtitle {
        TimelineSubtitle {
            id: new_id(),
            clip_id: clip_id.into(),
            start,
            end,
            text: "text".into(),
            emphasis: None,
            local_asr: None,
        }
    }

    fn danmu(ts: i64) -> DanmuEntry {
        DanmuEntry {
            ts,
            event_type: "danmu".into(),
            content: ts.to_string(),
            emoji_content: None,
            user_name: None,
            price: None,
            sc_duration: None,
        }
    }

    fn timeline() -> Timeline {
        Timeline {
            clips: vec![clip("a", 1, 10.0, 20.0), clip("b", 2, 0.0, 5.0)],
            ..Timeline::default()
        }
    }

    #[test]
    fn render_settings_defaults_and_legacy_migration() {
        use serde_json::json;

        let defaults = RenderSettings::default();
        assert_eq!(
            serde_json::to_value(&defaults).unwrap(),
            json!({ "codec": "hevc", "priority": "speed", "bitrate_kbps": 10000, "resolution": "original" })
        );
        assert_eq!(
            serde_json::from_str::<RenderSettings>("{}").unwrap(),
            defaults
        );
        for quality in ["high", "balanced", "compact", "unknown"] {
            for bitrate in [None, Some(0), Some(500), Some(12_000), Some(100_000)] {
                let mut legacy = json!({ "quality": quality });
                if let Some(bitrate) = bitrate {
                    legacy["bitrate_kbps"] = json!(bitrate);
                }
                let migrated: RenderSettings = serde_json::from_value(legacy).unwrap();
                assert_eq!(migrated.codec, VideoCodec::Hevc);
                assert_eq!(
                    migrated.priority,
                    if quality == "high" {
                        EncodingPriority::Quality
                    } else {
                        EncodingPriority::Speed
                    }
                );
                assert_eq!(
                    migrated.bitrate_kbps,
                    bitrate.filter(|value| *value > 0).unwrap_or(10_000)
                );
                assert!(migrated.validate().is_ok());
                let serialized = serde_json::to_value(&migrated).unwrap();
                assert!(serialized.get("quality").is_none());
                assert_eq!(
                    serde_json::from_value::<RenderSettings>(serialized).unwrap(),
                    migrated
                );
            }
        }
        let explicit: RenderSettings = serde_json::from_value(json!({
            "codec": "h264", "priority": "speed", "quality": "high"
        }))
        .unwrap();
        assert_eq!(explicit.codec, VideoCodec::H264);
        assert_eq!(explicit.priority, EncodingPriority::Speed);
        assert_eq!(explicit.bitrate_kbps, 10_000);
        assert_eq!(explicit.resolution, RenderResolution::Original);
    }

    #[test]
    fn output_resolution_presets_use_fixed_canvases_and_roundtrip() {
        for (resolution, name, dimensions) in [
            (RenderResolution::Uhd4k, "4k", (3840, 2160)),
            (RenderResolution::Qhd2k, "2k", (2560, 1440)),
            (RenderResolution::FullHd1080p, "1080p", (1920, 1080)),
            (RenderResolution::Portrait, "portrait", (1080, 1920)),
            (RenderResolution::Square, "square", (1080, 1080)),
        ] {
            for (width, height) in [(1280, 720), (720, 1280), (1080, 1080)] {
                assert_eq!(resolution.dimensions(width, height), dimensions);
            }
            let settings: RenderSettings =
                serde_json::from_value(serde_json::json!({ "resolution": name })).unwrap();
            assert_eq!(settings.resolution, resolution);
            assert_eq!(serde_json::to_value(settings).unwrap()["resolution"], name);
        }
        assert!(serde_json::from_str::<RenderSettings>(r#"{"resolution":"720p"}"#).is_err());
    }

    #[test]
    fn original_resolution_preserves_source_dimensions_and_rounds_up_to_even() {
        for (source, expected) in [
            ((1280, 720), (1280, 720)),
            ((720, 1280), (720, 1280)),
            ((1080, 1080), (1080, 1080)),
            ((853, 479), (854, 480)),
            ((479, 853), (480, 854)),
        ] {
            assert_eq!(
                RenderResolution::Original.dimensions(source.0, source.1),
                expected
            );
        }
        let settings: RenderSettings =
            serde_json::from_value(serde_json::json!({ "resolution": "original" })).unwrap();
        assert_eq!(settings.resolution, RenderResolution::Original);
        assert_eq!(
            serde_json::to_value(settings).unwrap()["resolution"],
            "original"
        );
    }

    #[test]
    fn source_oriented_preset_renders_are_not_reused() {
        let mut project = timeline();
        project.render_settings.resolution = RenderResolution::FullHd1080p;
        let mut previous = Sha256::new();
        previous.update(b"project-render-v3\0");
        previous.update(project.to_json().as_bytes());
        previous.update([0]);
        assert_ne!(
            project.render_hash(""),
            format!("{:x}", previous.finalize())
        );
    }

    #[test]
    fn changing_only_resolution_invalidates_render_cache() {
        let base = timeline();
        let mut hashes = HashSet::from([base.render_hash("")]);
        for resolution in [
            RenderResolution::FullHd1080p,
            RenderResolution::Uhd4k,
            RenderResolution::Qhd2k,
            RenderResolution::Portrait,
            RenderResolution::Square,
        ] {
            let mut changed = base.clone();
            changed.render_settings.resolution = resolution;
            assert!(hashes.insert(changed.render_hash("")), "{resolution:?}");
            assert_eq!(Timeline::parse(&changed.to_json()).unwrap(), changed);
        }
    }

    #[test]
    fn current_render_settings_reject_invalid_bitrates() {
        use serde_json::json;

        for bitrate in [0, 1, 499, 100_001] {
            let settings: RenderSettings = serde_json::from_value(json!({
                "codec": "hevc", "priority": "speed", "bitrate_kbps": bitrate
            }))
            .unwrap();
            assert_eq!(settings.bitrate_kbps, bitrate);
            assert!(settings.validate().is_err());
        }
        // Either new field marks current settings; zero must not migrate.
        for current in [
            json!({ "codec": "hevc", "bitrate_kbps": 0 }),
            json!({ "priority": "quality", "bitrate_kbps": 0 }),
        ] {
            assert!(serde_json::from_value::<RenderSettings>(current)
                .unwrap()
                .validate()
                .is_err());
        }
        for bitrate in [
            json!(-1),
            json!(1.5),
            json!(10000.0),
            json!(null),
            json!("10000"),
            json!(u64::MAX),
        ] {
            assert!(serde_json::from_value::<RenderSettings>(json!({
                "codec": "hevc", "priority": "speed", "bitrate_kbps": bitrate
            }))
            .is_err());
        }
        for value in ["NaN", "Infinity", "1e999"] {
            assert!(serde_json::from_str::<RenderSettings>(&format!(
                r#"{{"codec":"hevc","priority":"speed","bitrate_kbps":{value}}}"#
            ))
            .is_err());
        }
        for bitrate_kbps in [500, 10_000, 100_000] {
            assert!(RenderSettings {
                bitrate_kbps,
                ..RenderSettings::default()
            }
            .validate()
            .is_ok());
        }
    }

    #[test]
    fn output_settings_survive_old_projects_and_editor_merges() {
        let mut edited =
            Timeline::parse(r#"{"clips":[{"id":"a","material_id":1,"start":0,"end":30}]}"#)
                .unwrap();
        assert_eq!(edited.render_settings, RenderSettings::default());
        let base = edited.clone();
        let mut saved = base.clone();
        saved.render_settings = RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 12_000,
            resolution: RenderResolution::Qhd2k,
        };
        edited.clips[0].end = 20.0;
        edited.merge_saved_edits(&base, &saved).unwrap();
        assert_eq!(edited.clips[0].end, 20.0);
        assert_eq!(edited.render_settings, saved.render_settings);
        assert_ne!(base.render_hash(""), saved.render_hash(""));
        assert_eq!(Timeline::parse(&saved.to_json()).unwrap(), saved);
        saved.render_settings.bitrate_kbps = 100_001;
        assert!(saved.validate(|_| Some(30.0), |_| None).is_err());
    }

    #[test]
    fn only_library_deletions_can_be_replayed_over_a_different_cut() {
        let base = timeline();
        let mut local = base.clone();
        local.clips[0].end -= 1.0;
        let mut reordered = base.clone();
        reordered.clips.reverse();
        let mut styled = base.clone();
        styled.subtitle_style = Some(serde_json::json!({"fontSize": 48}));
        let mut templated = base.clone();
        templated.graphic_template = Some("story".into());
        for remote in [
            reordered,
            styled,
            templated,
            with_tracks(vec![vec![text_overlay("text", "a", 11.0, 2.0)]]),
            with_audio(vec![vec![music("music", "a", 11.0, 2.0)]]),
        ] {
            assert!(local.clone().merge_saved_edits(&base, &remote).is_err());
        }
        let mut deleted = base.clone();
        deleted.remove_material(2);
        let mut merged = local.clone();
        merged.merge_saved_edits(&base, &deleted).unwrap();
        assert_eq!(merged.clips, local.clips[..1]);
        deleted.clips[0].volume = 0.5;
        assert!(local.merge_saved_edits(&base, &deleted).is_err());
    }

    #[test]
    fn concurrent_subtitle_edits_survive_a_trim_but_not_a_conflicting_rewrite() {
        let mut base = timeline();
        base.set_clip_subtitles("a", vec![(1.0, 2.0, "old".into())]);
        let mut saved = base.clone();
        saved.subtitles[0].text = "corrected".into();
        let mut trimmed = base.clone();
        trimmed.clips[0].end -= 2.0;
        trimmed.merge_saved_edits(&base, &saved).unwrap();
        assert_eq!(trimmed.subtitles, saved.subtitles);
        assert_eq!(trimmed.clips[0].end, base.clips[0].end - 2.0);

        let mut conflicting = base.clone();
        conflicting.subtitles.clear();
        assert!(conflicting.merge_saved_edits(&base, &saved).is_err());
    }

    #[test]
    fn clips_play_back_to_back() {
        let timeline = timeline();
        let offsets: Vec<f64> = timeline.placed().iter().map(|p| p.offset).collect();
        assert_eq!(offsets, vec![0.0, 10.0]);
        assert_eq!(timeline.duration(), 15.0);
    }

    #[test]
    fn subtitles_follow_their_clip_and_hide_outside_it() {
        let timeline = timeline();
        assert_eq!(
            timeline.subtitle_span(&subtitle("a", 12.0, 13.0)),
            Some((2.0, 3.0))
        );
        assert_eq!(
            timeline.subtitle_span(&subtitle("b", 1.0, 2.0)),
            Some((11.0, 12.0))
        );
        // Clipped to the visible window of the clip.
        assert_eq!(
            timeline.subtitle_span(&subtitle("a", 18.0, 25.0)),
            Some((8.0, 10.0))
        );
        assert_eq!(timeline.subtitle_span(&subtitle("a", 1.0, 5.0)), None);
        assert_eq!(timeline.subtitle_span(&subtitle("missing", 1.0, 5.0)), None);
    }

    #[test]
    fn visible_subtitles_keep_saved_order_and_the_first_matching_anchor() {
        let mut timeline = timeline();
        timeline.clips.push(clip("a", 3, 0.0, 8.0));
        let mut blank = subtitle("b", 1.0, 2.0);
        blank.text = " \n".into();
        timeline.subtitles = vec![
            blank,
            subtitle("missing", 1.0, 2.0),
            subtitle("a", 0.0, 8.0),
            subtitle("a", 20.0, 21.0),
        ];
        assert!(!timeline.has_visible_subtitles());
        timeline.subtitles.extend([
            subtitle("b", 4.0, 6.0),
            subtitle("a", 9.0, 12.0),
            subtitle("a", 10.0, 11.0),
        ]);
        assert!(timeline.has_visible_subtitles());
        assert_eq!(
            timeline.visible_subtitles().collect::<Vec<_>>(),
            [
                (14.0, 15.0, &timeline.subtitles[4]),
                (0.0, 2.0, &timeline.subtitles[5]),
                (0.0, 1.0, &timeline.subtitles[6]),
            ]
        );
    }

    #[test]
    fn danmaku_outside_clips_is_dropped_and_the_rest_is_shifted() {
        let timeline = timeline();
        let first = [danmu(9_000), danmu(10_000), danmu(19_999), danmu(20_000)];
        let second = [danmu(1_000)];
        let mapped = timeline.map_danmus(30.0, |id| match id {
            1 => Some(&first[..]),
            2 => Some(&second[..]),
            _ => None,
        });
        // Each half a frame before the first frame showing it: frames 0,
        // 300 and 330.
        let times: Vec<i64> = mapped.iter().map(|d| d.ts).collect();
        assert_eq!(times, vec![0, 9_983, 10_983]);
    }

    #[test]
    fn danmaku_moved_by_whole_frames_move_by_as_many_frames() {
        let first = [danmu(0)];
        let second = [danmu(1_234), danmu(2_000)];
        let frames = |lead: f64| {
            let timeline = Timeline {
                clips: vec![clip("a", 1, 0.0, lead), clip("b", 2, 0.0, 5.0)],
                ..Timeline::default()
            };
            let mapped = timeline.map_danmus(60.0, |id| match id {
                1 => Some(&first[..]),
                2 => Some(&second[..]),
                _ => None,
            });
            // The frame showing each first, as an ASS document has it, to the
            // centisecond.
            mapped[1..]
                .iter()
                .map(|danmu| {
                    let centiseconds = (danmu.ts as f64 / 10.0).round();
                    (centiseconds / 100.0 * 60.0).ceil() as i64
                })
                .collect::<Vec<_>>()
        };
        let before = frames(1.0);
        for moved in 1..=12 {
            let after = frames(1.0 + f64::from(moved) / 60.0);
            let shifted: Vec<_> = before
                .iter()
                .map(|frame| frame + i64::from(moved))
                .collect();
            assert_eq!(after, shifted, "moved by {moved} frames");
        }
    }

    #[test]
    fn replacing_clips_keeps_what_is_anchored_to_kept_clips_only() {
        let mut timeline = timeline();
        timeline.subtitles = vec![subtitle("a", 11.0, 12.0), subtitle("b", 1.0, 2.0)];
        timeline.tracks = vec![OverlayTrack {
            id: "t".into(),
            kind: Some(TrackKind::Sticker),
            items: vec![Overlay {
                id: "o".into(),
                clip_id: "b".into(),
                start: 0.0,
                duration: 1.0,
                animation: ArtworkAnimation::None,
                keyframes: vec![],
                graphic_role: None,
                content: OverlayContent::Text {
                    element: serde_json::Value::Null,
                },
            }],
        }];
        timeline.audio_tracks = vec![AudioTrack {
            id: "s".into(),
            items: vec![AudioItem {
                id: "i".into(),
                clip_id: "a".into(),
                start: 10.0,
                duration: 1.0,
                source: AudioSource::File { audio_id: 3 },
                source_start: 0.0,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duck_db: 0.0,
            }],
        }];
        timeline.replace_clips(vec![clip("c", 3, 0.0, 4.0), clip("a", 1, 12.0, 15.0)]);
        let ids: Vec<&str> = timeline.clips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "a"]);
        assert_eq!(timeline.subtitles.len(), 1);
        assert_eq!(timeline.subtitles[0].clip_id, "a");
        assert!(timeline.tracks.is_empty());
        assert_eq!(timeline.audio_ids(), vec![3]);
    }

    #[test]
    fn removing_a_material_drops_its_clips_and_subtitles() {
        let mut timeline = timeline();
        timeline.subtitles = vec![subtitle("a", 11.0, 12.0), subtitle("b", 1.0, 2.0)];
        assert!(timeline.remove_material(1));
        assert_eq!(timeline.clips.len(), 1);
        assert_eq!(timeline.subtitles.len(), 1);
        assert_eq!(timeline.subtitles[0].clip_id, "b");
        assert!(!timeline.remove_material(1));
    }

    #[test]
    fn validation_rejects_missing_materials_and_bad_ranges() {
        let timeline = timeline();
        assert!(timeline.validate(|_| Some(30.0), |_| None).is_ok());
        assert!(timeline
            .validate(|id| (id == 1).then_some(30.0), |_| None)
            .is_err());
        assert!(timeline.validate(|_| Some(12.0), |_| None).is_err());
        assert!(Timeline::default()
            .validate(|_| Some(1.0), |_| None)
            .is_err());
    }

    #[test]
    fn hash_changes_with_the_timeline() {
        let timeline = timeline();
        let mut changed = timeline.clone();
        changed.clips[0].end = 19.0;
        assert_eq!(timeline.render_hash(""), timeline.render_hash(""));
        assert_ne!(timeline.render_hash(""), changed.render_hash(""));
        assert_ne!(timeline.render_hash(""), timeline.render_hash("danmu"));
    }

    fn text_overlay(id: &str, clip_id: &str, start: f64, duration: f64) -> Overlay {
        Overlay {
            id: id.into(),
            clip_id: clip_id.into(),
            start,
            duration,
            animation: ArtworkAnimation::None,
            keyframes: vec![],
            graphic_role: None,
            content: OverlayContent::Text {
                element: serde_json::json!({ "content": id }),
            },
        }
    }

    fn video_overlay(id: &str, clip_id: &str, start: f64, material_id: i64) -> Overlay {
        Overlay {
            id: id.into(),
            clip_id: clip_id.into(),
            start,
            duration: 3.0,
            animation: ArtworkAnimation::None,
            keyframes: vec![],
            graphic_role: None,
            content: OverlayContent::Video(VideoOverlay {
                material_id,
                source_start: 1.0,
                playback_rate: None,
                crop: None,
                volume: 1.0,
                opacity: 1.0,
                motion: None,
                element: VideoPlacement {
                    x: 1500.0,
                    y: 800.0,
                    width: 640.0,
                    rotation: 0.0,
                },
            }),
        }
    }

    #[test]
    fn long_backdrops_reopen_as_static_bounded_effects() {
        use serde_json::json;
        let mut item = text_overlay("backing", "a", 10., 30.);
        let element = json!({
            "id":1, "kind":"sticker", "src":"effect:backdrop", "rotation":0, "flip":false,
            "x":960, "y":540, "size":1920, "aspect":16. / 9.,
            "effect":{"fill":"#1234ab", "opacity":0.4}
        });
        item.content = OverlayContent::Sticker {
            element: element.clone(),
        };
        let timeline = with_tracks(vec![vec![item.clone()]]);
        let reopened: Timeline =
            serde_json::from_str(&serde_json::to_string(&timeline).unwrap()).unwrap();
        reopened.validate(|_| Some(30.), |_| None).unwrap();
        let placed = reopened.placed_overlays();
        assert_eq!((placed[0].start, placed[0].end), (0., 15.));
        let effect = placed[0].overlay.frame_effect().unwrap().unwrap();
        assert!(!effect.is_transition());

        for (key, value) in [
            ("effect", json!({"fill":"#fff", "opacity":0.5})),
            ("effect", json!({"fill":"#11223344", "opacity":0.5})),
            ("effect", json!({"fill":"#112233", "opacity":-0.1})),
            ("effect", json!({"fill":"#112233", "opacity":1.1})),
            ("effect", json!({"fill":"#112233", "opacity":1, "width":1})),
            ("effect", json!({"fill":"#112233"})),
            ("id", json!(1.5)),
            ("size", json!(100)),
            ("aspect", json!(1)),
            ("x", json!(-1)),
            ("rotation", json!(90)),
            ("flip", json!(true)),
            ("motion", json!({})),
            ("shape", json!({})),
            ("src", json!("effect:flash")),
        ] {
            let mut invalid = element.clone();
            invalid[key] = value;
            item.content = OverlayContent::Sticker { element: invalid };
            assert!(item.frame_effect().is_err(), "{key}");
        }
    }

    #[test]
    fn artwork_keys_are_not_accepted_on_video_or_special_effects() {
        let keys: Vec<ArtworkKeyframe> = serde_json::from_value(serde_json::json!([
            {"frame":0},{"frame":29}
        ]))
        .unwrap();
        let mut item = video_overlay("v", "a", 0., 1);
        item.keyframes = keys;
        assert!(item.validate_keyframes(30.).is_err());
        for src in ["effect:spotlight", "motion:counter"] {
            item.content = OverlayContent::Sticker {
                element: serde_json::json!({"src":src}),
            };
            assert!(item.validate_keyframes(30.).is_err());
        }
        item.content = OverlayContent::Sticker {
            element: serde_json::json!({"src":"builtin:callout-circle"}),
        };
        item.duration = 1.;
        assert!(item.validate_keyframes(30.).is_ok());
        assert!(item.validate_keyframes(24.).is_err());
        item.keyframes[0].scale = f64::NAN;
        assert!(item.validate_keyframes(30.).is_err());
    }

    fn with_tracks(tracks: Vec<Vec<Overlay>>) -> Timeline {
        Timeline {
            tracks: tracks
                .into_iter()
                .enumerate()
                .map(|(index, items)| OverlayTrack {
                    id: format!("t{index}"),
                    kind: None,
                    items,
                })
                .collect(),
            ..timeline()
        }
    }

    fn spans(timeline: &Timeline) -> Vec<(String, f64, f64, f64)> {
        timeline
            .placed_overlays()
            .iter()
            .map(|p| (p.overlay.id.clone(), p.start, p.end, p.skip))
            .collect()
    }

    #[test]
    fn overlays_keep_the_fields_only_the_editor_reads() {
        let json = r##"{"version":1,"clips":[],"subtitles":[],"tracks":[{"id":"t","items":[
            {"id":"a","clip_id":"c","start":1.5,"duration":2.0,"kind":"text",
             "element":{"kind":"text","id":0,"x":960,"y":540,"rotation":0,"content":"hi","fill":"#FFF","stroke":null}},
            {"id":"b","clip_id":"c","start":0.0,"duration":3.0,"kind":"video","material_id":4,
             "source_start":2.0,"volume":0.5,"element":{"x":10.0,"y":20.0,"width":640.0,"rotation":15.0}}]}],"danmu":false}"##;
        let timeline = Timeline::parse(json).unwrap();
        let items = &timeline.tracks[0].items;
        assert!(
            matches!(&items[0].content, OverlayContent::Text { element } if element["fill"] == "#FFF")
        );
        assert_eq!(
            items[1].video().map(|v| (v.material_id, v.volume)),
            Some((4, 0.5))
        );
        let reparsed: serde_json::Value = serde_json::from_str(&timeline.to_json()).unwrap();
        let original: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(reparsed, original);
        // Timelines without overlays are saved as before.
        assert!(!Timeline::default().to_json().contains("tracks"));
    }

    #[test]
    fn overlays_follow_their_clip_and_run_on_over_later_ones() {
        // a shows 10-20 at 0-10, b shows 0-5 at 10-15.
        let timeline = with_tracks(vec![
            vec![
                text_overlay("x", "a", 18.0, 4.0),
                text_overlay("tail", "a", 20.0, 1.0),
            ],
            vec![
                text_overlay("head", "a", 9.0, 3.0),
                text_overlay("end", "b", 4.0, 9.0),
            ],
        ]);
        assert_eq!(
            spans(&timeline),
            vec![
                ("x".to_string(), 8.0, 12.0, 0.0),
                // Its first second went with the trimmed head of clip a.
                ("head".to_string(), 0.0, 2.0, 1.0),
                // On past the end of the main track, which the project
                // lasts until.
                ("end".to_string(), 14.0, 23.0, 0.0),
            ]
        );
        assert_eq!(timeline.main_duration(), 15.0);
        assert_eq!(timeline.duration(), 23.0);
        assert!(spans(&with_tracks(vec![vec![text_overlay(
            "x", "missing", 0.0, 1.0
        )]]))
        .is_empty());
    }

    #[test]
    fn video_overlays_count_as_used_materials_and_leave_with_them() {
        let mut timeline = with_tracks(vec![
            vec![
                text_overlay("on-a", "a", 11.0, 1.0),
                video_overlay("v3", "b", 0.0, 3),
            ],
            vec![video_overlay("v1", "b", 1.0, 1)],
        ]);
        assert_eq!(timeline.material_ids(), vec![1, 2, 3]);
        assert!(timeline.uses_material(3));
        assert!(timeline.remove_material(3));
        assert_eq!(timeline.material_ids(), vec![1, 2]);
        // Clip a goes with the overlay anchored to it, and the video of
        // material 1, which empties the top track.
        assert!(timeline.remove_material(1));
        assert!(timeline.tracks.is_empty());
        assert!(!timeline.remove_material(1));
    }

    #[test]
    fn video_overlays_require_valid_ranges() {
        let mut video = with_tracks(vec![vec![video_overlay("v", "a", 10.0, 3)]]);
        assert!(video.validate(|_| Some(30.0), |_| None).is_ok());
        // Shows 1-4 of material 3, which is only 3.2 s long.
        assert!(video
            .validate(|id| Some(if id == 3 { 3.2 } else { 30.0 }), |_| None)
            .is_err());
        assert!(video
            .validate(|id| (id != 3).then_some(30.0), |_| None)
            .is_err());
        let set_volume = |timeline: &mut Timeline, volume: f64| {
            if let OverlayContent::Video(v) = &mut timeline.tracks[0].items[0].content {
                v.volume = volume;
            }
        };
        let mut loud = video.clone();
        set_volume(&mut loud, MAX_VOLUME);
        assert!(loud.validate(|_| Some(30.0), |_| None).is_ok());
        set_volume(&mut loud, MAX_VOLUME + 0.1);
        assert!(loud.validate(|_| Some(30.0), |_| None).is_err());
        if let OverlayContent::Video(v) = &mut video.tracks[0].items[0].content {
            v.element.width = 0.0;
        }
        assert!(video.validate(|_| Some(30.0), |_| None).is_err());
    }

    #[test]
    fn tracks_hold_only_what_their_kind_does() {
        let mut timeline = with_tracks(vec![vec![
            video_overlay("v", "a", 10.0, 3),
            text_overlay("x", "a", 15.0, 2.0),
        ]]);
        // Tracks from before kinds may hold both.
        assert!(timeline.validate(|_| Some(30.0), |_| None).is_ok());
        timeline.tracks[0].kind = Some(TrackKind::Video);
        assert!(timeline.validate(|_| Some(30.0), |_| None).is_err());
        timeline.tracks[0].items.pop();
        assert!(timeline.validate(|_| Some(30.0), |_| None).is_ok());
        let json = timeline.to_json();
        assert!(json.contains(r#""kind":"video","items""#));
        assert_eq!(Timeline::parse(&json).unwrap(), timeline);
    }

    fn sound(id: &str, clip_id: &str, start: f64, duration: f64, source: AudioSource) -> AudioItem {
        AudioItem {
            id: id.into(),
            clip_id: clip_id.into(),
            start,
            duration,
            source,
            source_start: 1.0,
            volume: 0.5,
            fade_in: 0.0,
            fade_out: 0.0,
            duck_db: 0.0,
        }
    }

    fn music(id: &str, clip_id: &str, start: f64, duration: f64) -> AudioItem {
        sound(
            id,
            clip_id,
            start,
            duration,
            AudioSource::File { audio_id: 9 },
        )
    }

    #[test]
    fn ducking_uses_only_visible_audible_dialogue_and_clips_ramps_last() {
        let mut timeline = Timeline {
            clips: vec![
                clip("a", 1, 10.0, 15.0),
                clip("b", 2, 0.0, 2.0),
                clip("c", 1, 0.0, 2.0),
            ],
            subtitles: vec![
                subtitle("a", 12.5, 13.0),
                subtitle("a", 11.5, 11.8),
                subtitle("a", 11.0, 12.0),
                subtitle("a", 14.0, 16.0),
                subtitle("a", 8.0, 10.0),
                subtitle("b", 0.0, 2.0),
                subtitle("c", 0.0, 2.0),
                subtitle("missing", 0.0, 99.0),
            ],
            ..Default::default()
        };
        timeline.clips[2].volume = 0.0;
        timeline.subtitles.push(TimelineSubtitle {
            text: "  \n".into(),
            ..subtitle("a", 10.0, 15.0)
        });
        let dialogue = timeline.dialogue(|id| id == 1);
        assert_eq!(dialogue.0, [(1.0, 3.0), (4.0, 5.0)]);
        let low = 10_f64.powf(-12.0 / 20.0);
        let points = dialogue.envelope(0.925, 3.225, 12.0);
        assert_eq!(points.len(), 4);
        assert_eq!(points[1..3], [(1.0, low), (3.0, low)]);
        for i in [0, 3] {
            assert!((points[i].1 - (1.0 + low) / 2.0).abs() < 1e-10);
        }
        assert_eq!(dialogue.envelope(1.5, 2.8, 12.0), [(1.5, low), (2.8, low)]);
        assert!(dialogue.envelope(0.0, 0.85, 12.0).is_empty());
        assert!(dialogue.envelope(5.45, 9.0, 12.0).is_empty());
        assert!(dialogue.envelope(2.0, 2.0, 12.0).is_empty());
        assert!(timeline
            .dialogue(|_| false)
            .envelope(0.0, 9.0, 12.0)
            .is_empty());
        for db in [0.0, -1.0, 0.5, 25.0, f64::NAN] {
            assert!(dialogue.envelope(0.0, 9.0, db).is_empty());
        }
        timeline.subtitles.clear();
        assert!(timeline
            .dialogue(|_| true)
            .envelope(0.0, 9.0, 12.0)
            .is_empty());
    }

    #[test]
    fn ducking_validation_includes_hidden_audio_and_zero_is_backward_compatible() {
        let mut t = with_audio(vec![vec![music("m", "a", 99.0, 2.0)]]);
        assert!(!t.to_json().contains("duck_db"));
        for db in [0.0, 1.0, 12.5, 24.0, -1.0, 0.5, 24.1, f64::NAN] {
            t.audio_tracks[0].items[0].duck_db = db;
            assert_eq!(
                t.validate(|_| Some(100.0), |_| Some(10.0)).is_ok(),
                valid_duck_db(db)
            );
        }
    }

    fn with_audio(tracks: Vec<Vec<AudioItem>>) -> Timeline {
        Timeline {
            audio_tracks: tracks
                .into_iter()
                .enumerate()
                .map(|(index, items)| AudioTrack {
                    id: format!("a{index}"),
                    items,
                })
                .collect(),
            ..timeline()
        }
    }

    fn heard(timeline: &Timeline) -> Vec<(String, f64, f64, f64)> {
        timeline
            .placed_audio()
            .iter()
            .map(|p| (p.item.id.clone(), p.start, p.end, p.skip))
            .collect()
    }

    #[test]
    fn audio_and_clip_volumes_are_saved_and_timelines_without_them_as_before() {
        let json = r#"{"version":1,"clips":[{"id":"c","material_id":1,"start":0.0,"end":9.0,"volume":0.25}],
            "subtitles":[],"danmu":false,"audio_tracks":[{"id":"t","items":[
            {"id":"m","clip_id":"c","start":1.0,"duration":4.0,"kind":"file","audio_id":3,
             "source_start":2.0,"volume":0.5,"fade_in":1.5,"fade_out":0.5},
            {"id":"v","clip_id":"c","start":6.0,"duration":2.0,"kind":"material","material_id":4,
             "source_start":0.0,"volume":1.0}]}]}"#;
        let timeline = Timeline::parse(json).unwrap();
        assert_eq!(timeline.clips[0].volume, 0.25);
        let items = &timeline.audio_tracks[0].items;
        assert_eq!(items[0].source, AudioSource::File { audio_id: 3 });
        assert_eq!((items[0].fade_in, items[0].fade_out), (1.5, 0.5));
        assert_eq!(items[1].material_id(), Some(4));
        let reparsed: serde_json::Value = serde_json::from_str(&timeline.to_json()).unwrap();
        let original: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(reparsed, original);
        // Clips at full volume and timelines without audio tracks are saved
        // as before, so their render hashes stay the same.
        let plain = Timeline::from_materials(&[(1, 9.0)]).to_json();
        assert!(!plain.contains("volume") && !plain.contains("audio_tracks"));
        let clip = r#"{"id":"c","material_id":1,"start":0.0,"end":9.0}"#;
        let clip: TimelineClip = serde_json::from_str(clip).unwrap();
        assert_eq!(clip.volume, 1.0);
    }

    #[test]
    fn audio_follows_its_clip_like_an_overlay() {
        // a shows 10-20 at 0-10, b shows 0-5 at 10-15.
        let timeline = with_audio(vec![
            vec![music("x", "a", 18.0, 4.0)],
            vec![music("head", "a", 9.0, 3.0), music("end", "b", 4.0, 9.0)],
            vec![music("gone", "a", 20.0, 1.0)],
        ]);
        assert_eq!(
            heard(&timeline),
            vec![
                ("x".to_string(), 8.0, 12.0, 0.0),
                ("head".to_string(), 0.0, 2.0, 1.0),
                ("end".to_string(), 14.0, 23.0, 0.0),
            ]
        );
        assert_eq!(timeline.duration(), 23.0);
    }

    #[test]
    fn audio_and_overlays_use_the_first_anchor_and_follow_timeline_edits() {
        let mut timeline = with_audio(vec![vec![
            music("missing", "gone", 0.0, 1.0),
            music("sound", "a", 9.0, 3.0),
        ]]);
        timeline.tracks = with_tracks(vec![vec![text_overlay("title", "a", 9.0, 3.0)]]).tracks;
        timeline.clips.push(clip("a", 3, 0.0, 5.0));

        assert_eq!(heard(&timeline), [("sound".into(), 0.0, 2.0, 1.0)]);
        assert_eq!(spans(&timeline), [("title".into(), 0.0, 2.0, 1.0)]);
        timeline.clips.swap(0, 1);
        assert_eq!(heard(&timeline), [("sound".into(), 5.0, 7.0, 1.0)]);
        assert_eq!(spans(&timeline), [("title".into(), 5.0, 7.0, 1.0)]);
    }

    #[test]
    fn audio_of_a_removed_clip_plays_on_over_the_clip_after_it() {
        // a shows 10-20 at 0-10, b shows 0-5 at 10-15.
        let mut timeline = with_audio(vec![
            vec![
                // Heard from 5 s into clip a.
                music("inside", "a", 15.0, 8.0),
                // Its first 2 s are cut off with the head of clip a.
                music("head", "a", 8.0, 5.0),
                music("on-b", "b", 1.0, 2.0),
            ],
            vec![sound(
                "of-a",
                "b",
                0.0,
                3.0,
                AudioSource::Material { material_id: 1 },
            )],
        ]);
        assert!(timeline.remove_material(1));
        let items = &timeline.audio_tracks[0].items;
        let placed: Vec<_> = items
            .iter()
            .map(|item| {
                (
                    item.id.as_str(),
                    item.clip_id.as_str(),
                    item.start,
                    item.source_start,
                    item.duration,
                )
            })
            .collect();
        assert_eq!(
            placed,
            vec![
                ("inside", "b", 0.0, 1.0, 8.0),
                ("head", "b", 0.0, 3.0, 3.0),
                ("on-b", "b", 1.0, 1.0, 2.0),
            ]
        );
        // The sound of material 1 went with it, and its track too.
        assert_eq!(timeline.audio_tracks.len(), 1);

        // With no clip after it, the sound goes with its clip.
        let mut last = with_audio(vec![vec![music("x", "b", 1.0, 2.0)]]);
        assert!(last.remove_material(2));
        assert!(last.audio_tracks.is_empty());
    }

    #[test]
    fn long_reference_lists_keep_first_occurrences_across_the_index_boundary() {
        let ids = (0..64).rev().flat_map(|id| [id, 63, id]).chain(0..64);
        assert_eq!(distinct(ids), (0..64).rev().collect::<Vec<_>>());
    }

    #[test]
    fn references_keep_first_use_order_across_tracks_and_separate_audio_ids() {
        let mut timeline = with_tracks(vec![vec![
            video_overlay("repeat", "a", 11.0, 2),
            video_overlay("video", "b", 0.0, 7),
        ]]);
        timeline.clips.push(clip("c", 1, 0.0, 1.0));
        timeline.audio_tracks = with_audio(vec![
            vec![
                music("first", "a", 11.0, 1.0),
                sound("v", "b", 0.0, 1.0, AudioSource::Material { material_id: 7 }),
            ],
            vec![
                sound("file", "a", 10.0, 1.0, AudioSource::File { audio_id: 2 }),
                music("repeat-file", "a", 12.0, 1.0),
                sound("s", "b", 2.0, 1.0, AudioSource::Material { material_id: 3 }),
            ],
        ])
        .audio_tracks;

        assert_eq!(timeline.material_ids(), [1, 2, 7, 3]);
        assert_eq!(timeline.audio_ids(), [9, 2]);
        assert!(timeline.uses_material(3) && !timeline.uses_audio(3));
        assert!(timeline.uses_audio(9) && !timeline.uses_material(9));
        assert!(timeline.uses_material(2) && timeline.uses_audio(2));
    }

    #[test]
    fn audio_files_and_materials_heard_are_used_and_leave_with_them() {
        let mut timeline = with_audio(vec![vec![
            music("x", "a", 11.0, 1.0),
            sound("y", "b", 0.0, 1.0, AudioSource::Material { material_id: 5 }),
        ]]);
        assert_eq!(timeline.material_ids(), vec![1, 2, 5]);
        assert_eq!(timeline.audio_ids(), vec![9]);
        assert!(timeline.uses_audio(9) && !timeline.uses_audio(5));
        assert!(timeline.remove_audio(9));
        assert!(!timeline.remove_audio(9));
        assert!(timeline.remove_material(5));
        assert!(timeline.audio_tracks.is_empty());
    }

    #[test]
    fn audio_files_deleted_by_the_backend_leave_the_edited_timeline() {
        let base = with_audio(vec![vec![music("x", "a", 11.0, 1.0)]]);
        let saved = timeline();
        let mut edited = base.clone();
        edited.audio_tracks[0].items[0].volume = 1.0;
        edited.merge_saved_edits(&base, &saved).unwrap();
        assert!(edited.audio_tracks.is_empty());
    }

    #[test]
    fn audio_requires_valid_ranges_and_volumes() {
        let materials = |_| Some(30.0);
        let audio = with_audio(vec![vec![music("x", "a", 10.0, 3.0)]]);
        assert!(audio.validate(materials, |_| Some(4.0)).is_ok());
        // Plays 1-4 of a file 3.2 s long.
        assert!(audio.validate(materials, |_| Some(3.2)).is_err());
        assert!(audio.validate(materials, |_| None).is_err());
        let mut loud = audio.clone();
        loud.audio_tracks[0].items[0].volume = MAX_VOLUME;
        assert!(loud.validate(materials, |_| Some(4.0)).is_ok());
        loud.audio_tracks[0].items[0].volume = MAX_VOLUME + 0.1;
        assert!(loud.validate(materials, |_| Some(4.0)).is_err());
        let mut fade = audio.clone();
        fade.audio_tracks[0].items[0].fade_in = f64::NAN;
        assert!(fade.validate(materials, |_| Some(4.0)).is_err());
        let mut clip = audio.clone();
        clip.clips[1].volume = -0.1;
        assert!(clip.validate(materials, |_| Some(4.0)).is_err());
        // The sound of a material is checked against the material.
        let of_material = with_audio(vec![vec![sound(
            "y",
            "a",
            10.0,
            3.0,
            AudioSource::Material { material_id: 3 },
        )]]);
        assert!(of_material
            .validate(|id| Some(if id == 3 { 3.2 } else { 30.0 }), |_| None)
            .is_err());
    }

    #[test]
    fn srt_is_parsed_into_seconds() {
        let cues = srt_cues(
            "1\n00:00:01,500 --> 00:00:02,000\nHello\n\n2\n00:01:00,000 --> 00:01:01,000\nWorld\n",
        );
        assert_eq!(
            cues,
            vec![
                (1.5, 2.0, "Hello".to_string()),
                (60.0, 61.0, "World".to_string())
            ]
        );
    }
}
