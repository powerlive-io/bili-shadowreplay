//! Apply edits to a private working copy. Clip edits precede sequences, so
//! every project frame in a batch addresses the same, final main track.

use std::collections::HashSet;

use native_overlay::cover::{ShapeKind, TextEmphasis};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{graphics, visible_spans, zoom, Sources, CALLOUTS, EPSILON};
use crate::project::{
    new_id, timeline_frame, ArtworkAnimation, ArtworkKeyframe, AudioItem, AudioSource, AudioTrack,
    MotionDock as Dock, Overlay, OverlayContent, OverlayTrack, SubtitleEmphasis, Timeline,
    TimelineSubtitle, TrackKind, VideoCrop, VideoMotion, VideoOverlay, VideoPlacement, MAX_VOLUME,
};

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Op {
    Add,
    Update,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    op: Op,
    id: Option<String>,
    from_frame: Option<u32>,
    from_subtitle: Option<DialogueBeat>,
    from_edit: Option<EditBeat>,
    duration_frames: Option<u32>,
    pub(super) item: Option<Item>,
}

impl Edit {
    pub(super) fn add(from_frame: u32, duration_frames: u32, item: Item) -> Self {
        Self {
            op: Op::Add,
            id: None,
            from_frame: Some(from_frame),
            from_subtitle: None,
            from_edit: None,
            duration_frames: Some(duration_frames),
            item: Some(item),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Edge {
    Start,
    End,
}

/// Resolve once on the final main track. Persist the ordinary editable
/// overlay, not a live reference that could break on a later split or replay.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DialogueBeat {
    id: String,
    edge: Edge,
    #[serde(default)]
    delay_frames: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditBeat {
    index: usize,
    edge: Edge,
    #[serde(default)]
    delay_frames: u32,
}

impl Edit {
    /// Resolve in request order, after clip updates. A backward reference
    /// can't form a cycle. No ephemeral preview ID is ever persisted.
    fn resolve_beat(
        &mut self,
        timeline: &Timeline,
        fps: f64,
        earlier: &[Option<(u32, u32)>],
    ) -> Result<(), String> {
        if self.from_edit.is_none() && self.from_subtitle.is_none() {
            return Ok(());
        }
        if self.from_frame.is_some()
            || self.op == Op::Remove
            || matches!(
                self.item,
                None | Some(Item::Clip { .. } | Item::Subtitle { .. })
            )
        {
            return Err("Use just one timing anchor on a graphic, video or audio item".into());
        }
        let duration = self
            .duration_frames
            .ok_or("A relative timing anchor needs duration_frames")?;
        let (start, end, edge, delay) = match (self.from_subtitle.take(), self.from_edit.take()) {
            (Some(beat), None) => {
                let (start, end, _) = timeline
                    .visible_subtitles()
                    .find(|(_, _, cue)| cue.id == beat.id)
                    .ok_or(
                        "from_subtitle needs a visible subtitle id from the current composition",
                    )?;
                let (start, end) = (timeline_frame(start, fps), timeline_frame(end, fps));
                if start >= end {
                    return Err("The selected subtitle has no visible project frame".into());
                }
                (start, end, beat.edge, beat.delay_frames)
            }
            (None, Some(beat)) => {
                let &(start, frames) = earlier.get(beat.index).and_then(Option::as_ref).ok_or(
                    "from_edit.index needs an earlier timed overlay or audio edit (zero-based)",
                )?;
                let start = u64::from(start);
                (
                    start,
                    start + u64::from(frames),
                    beat.edge,
                    beat.delay_frames,
                )
            }
            _ => return Err("Choose from_subtitle or from_edit, not both".into()),
        };
        let edge = match edge {
            Edge::Start => start,
            Edge::End => end,
        };
        let from = edge.saturating_add(u64::from(delay));
        let remaining = timeline_frame(timeline.main_duration(), fps).saturating_sub(from);
        if u64::from(duration) > remaining {
            return Err(format!("Only {remaining} main-track frames remain at this beat; shorten the item or choose another anchor"));
        }
        self.from_frame =
            Some(u32::try_from(from).map_err(|_| "Beat exceeds the project frame range")?);
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub(super) x: Option<f64>,
    pub(super) y: Option<f64>,
    pub(super) rotation: Option<f64>,
}

fn dock_patch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Dock>, D::Error> {
    use serde::de::IntoDeserializer;
    Dock::deserialize(String::deserialize(d)?.into_deserializer()).map(Some)
}

// Absent keeps the existing emphasis. Explicit null clears it. Require a
// JSON object for a replacement (serde structs also accept positional arrays).
fn deserialize_emphasis<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    input: D,
) -> Result<Option<Option<T>>, D::Error> {
    let object = Option::<serde_json::Map<String, Value>>::deserialize(input)?;
    let replacement = object
        .map(|fields| T::deserialize(Value::Object(fields)))
        .transpose()
        .map_err(serde::de::Error::custom)?;
    Ok(Some(replacement))
}

fn tracking_patch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    f64::deserialize(d).map(Some)
}

// Omission preserves the curve. An explicit null is not an empty array.
fn keyframe_patch<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<ArtworkKeyframe>>, D::Error> {
    Vec::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Center {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Transition {
    FadeToBlack,
    Flash,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Item {
    Clip {
        index: Option<usize>,
        source_start_frame: Option<u32>,
        volume: Option<f64>,
    },
    Subtitle {
        text: Option<String>,
        #[serde(default, deserialize_with = "deserialize_emphasis")]
        emphasis: Option<Option<SubtitleEmphasis>>,
    },
    Text {
        text: Option<String>,
        #[serde(default, deserialize_with = "tracking_patch")]
        tracking: Option<f64>,
        #[serde(default, deserialize_with = "deserialize_emphasis")]
        emphasis: Option<Option<TextEmphasis>>,
        card: Option<graphics::CardPatch>,
        graphic_role: Option<String>,
        animation: Option<ArtworkAnimation>,
        #[serde(default, deserialize_with = "keyframe_patch")]
        keyframes: Option<Vec<ArtworkKeyframe>>,
        position: Option<Position>,
        font_size: Option<u32>,
        bold: Option<bool>,
        style: Option<String>,
    },
    Sticker {
        sticker_id: Option<String>,
        graphic_role: Option<String>,
        animation: Option<ArtworkAnimation>,
        #[serde(default, deserialize_with = "keyframe_patch")]
        keyframes: Option<Vec<ArtworkKeyframe>>,
        position: Option<Position>,
        size: Option<u32>,
        flip: Option<bool>,
    },
    Motion {
        preset: Option<String>,
        position: Option<Position>,
        #[serde(default, deserialize_with = "dock_patch")]
        dock: Option<Dock>,
        size: Option<u32>,
        motion: Option<native_overlay::cover::MotionSpec>,
    },
    Shape {
        shape: Option<ShapeKind>,
        position: Option<Position>,
        width: Option<f64>,
        height: Option<f64>,
        fill: Option<String>,
        radius: Option<f64>,
        animation: Option<ArtworkAnimation>,
        #[serde(default, deserialize_with = "keyframe_patch")]
        keyframes: Option<Vec<ArtworkKeyframe>>,
    },
    Callout {
        preset: String,
        position: Position,
        size: Option<u32>,
        flip: Option<bool>,
        animation: Option<ArtworkAnimation>,
        #[serde(default, deserialize_with = "keyframe_patch")]
        keyframes: Option<Vec<ArtworkKeyframe>>,
    },
    Spotlight {
        position: Option<Center>,
        width: Option<f64>,
        height: Option<f64>,
        opacity: Option<f64>,
    },
    Transition {
        preset: Option<Transition>,
    },
    Backdrop {
        fill: Option<String>,
        opacity: Option<f64>,
    },
    Zoom {
        scale: f64,
        focus_x: Option<f64>,
        focus_y: Option<f64>,
        #[serde(default, deserialize_with = "zoom::keep_visible")]
        keep_visible: Option<zoom::KeepVisible>,
        #[serde(default)]
        ease_in_frames: u32,
        #[serde(default)]
        ease_out_frames: u32,
    },
    Video {
        #[serde(default, deserialize_with = "video_source_field")]
        frame_ref: Option<u32>,
        #[serde(default, deserialize_with = "video_source_field")]
        material_id: Option<i64>,
        #[serde(default, deserialize_with = "video_source_field")]
        source_start_frame: Option<u32>,
        #[serde(default, deserialize_with = "video_source_field")]
        playback_rate: Option<f64>,
        #[serde(default, deserialize_with = "video_crop")]
        crop: Option<VideoCrop>,
        position: Option<Position>,
        width: Option<f64>,
        volume: Option<f64>,
        opacity: Option<f64>,
    },
    Audio {
        audio_id: Option<i64>,
        material_id: Option<i64>,
        source_start_frame: Option<u32>,
        volume: Option<f64>,
        fade_in_frames: Option<u32>,
        fade_out_frames: Option<u32>,
        #[serde(default, deserialize_with = "duck_db")]
        duck_db: Option<f64>,
    },
}

// Only omission selects a default. Null must not bypass source exclusivity
// or silently add a normal video with its soundtrack.
fn video_source_field<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

fn video_crop<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<VideoCrop>, D::Error> {
    use serde::de::Error;
    let object = serde_json::Map::deserialize(input)?;
    let crop = VideoCrop::deserialize(Value::Object(object)).map_err(D::Error::custom)?;
    crop.validate().map_err(D::Error::custom)?;
    Ok(Some(crop))
}

// Only an omitted field means "keep". Reject explicit null just like other
// non-numeric values, before changing an existing audio item.
fn duck_db<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<f64>, D::Error> {
    let db = f64::deserialize(input)?;
    if !crate::project::valid_duck_db(db) {
        return Err(serde::de::Error::custom(
            "duck_db must be 0 (off) or 1–24 dB",
        ));
    }
    Ok(Some(db))
}

pub(super) fn check_ids(timeline: &Timeline) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut insert = |id: &str| {
        if id.trim().is_empty() || !ids.insert(id.to_owned()) {
            return Err("Timeline contains empty or duplicate ids".to_string());
        }
        Ok(())
    };
    for clip in &timeline.clips {
        insert(&clip.id)?;
    }
    for cue in &timeline.subtitles {
        insert(&cue.id)?;
    }
    for track in &timeline.tracks {
        insert(&track.id)?;
        for item in &track.items {
            insert(&item.id)?;
        }
    }
    for track in &timeline.audio_tracks {
        insert(&track.id)?;
        for item in &track.items {
            insert(&item.id)?;
        }
    }
    Ok(())
}

pub(super) fn check_tracks(timeline: &Timeline) -> Result<(), String> {
    let spans = visible_spans(timeline);
    let check = |mut times: Vec<(f64, f64, f64)>| {
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        if times.windows(2).any(|pair| pair[0].1 > pair[1].0 + EPSILON) {
            return Err(
                "Edit would overlap items on the same track; choose another time".to_string(),
            );
        }
        Ok(())
    };
    for track in &timeline.tracks {
        check(
            track
                .items
                .iter()
                .filter_map(|item| spans.get(&item.id).copied())
                .collect(),
        )?;
    }
    for track in &timeline.audio_tracks {
        check(
            track
                .items
                .iter()
                .filter_map(|item| spans.get(&item.id).copied())
                .collect(),
        )?;
    }
    Ok(())
}

pub(super) fn frame_reference(
    timeline: &Timeline,
    fps: f64,
    frame: u32,
    sources: &Sources,
) -> Result<(i64, f64), String> {
    let (clip, at) = timeline
        .main_picture(fps, frame.into())
        .ok_or("frame_ref must be within the edited main track")?;
    let source = sources
        .materials
        .get(&clip.material_id)
        .ok_or("Missing frame_ref material")?;
    // Legacy clips can extend past EOF, and audio can outlast the picture.
    if !(at >= 0. && at < source.duration && at < source.picture_end) {
        return Err("frame_ref must point to a real source picture".into());
    }
    Ok((clip.material_id, at))
}

/// A start in the anchor clip's material, and a duration in project time.
struct Span {
    clip_id: String,
    start: f64,
    duration: f64,
    frames: u32,
    from: f64,
}

impl Span {
    fn new(
        timeline: &Timeline,
        fps: f64,
        frame: u32,
        frames: u32,
        cue: bool,
    ) -> Result<Self, String> {
        let from = f64::from(frame) / fps;
        let duration = f64::from(frames) / fps;
        if duration + EPSILON < 0.1
            || duration > 86400.0
            || from + 0.1 > timeline.main_duration() + EPSILON
        {
            return Err(
                "Start over the main track with at least 0.1s left; duration must be 0.1s to 24h"
                    .into(),
            );
        }
        let (clip, start) = timeline
            .main_picture(fps, frame.into())
            .ok_or("Start outside the main track")?;
        if cue && start + duration > clip.end + EPSILON {
            return Err("A subtitle must fit in one clip; split it at the cut".into());
        }
        Ok(Self {
            clip_id: clip.id.clone(),
            start,
            duration,
            frames,
            from,
        })
    }

    fn overlaps(&self, start: f64, end: f64) -> bool {
        self.from < end - EPSILON && start < self.from + self.duration - EPSILON
    }
}

pub(super) fn next_element_id(timeline: &Timeline) -> Result<u32, String> {
    let last = timeline
        .tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter_map(|item| match &item.content {
            OverlayContent::Text { element } | OverlayContent::Sticker { element } => {
                element["id"].as_u64()
            }
            OverlayContent::Video(_) => None,
        })
        .max()
        .unwrap_or(0);
    u32::try_from(last)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| "No free element id".into())
}

// As in project-timeline.ts::lowestFree, keep text/stickers together and
// video on its own tracks, below the lettering by default.
fn add_overlay(timeline: &mut Timeline, span: &Span, overlay: Overlay) {
    let kind = overlay.track_kind();
    let busy: HashSet<_> = timeline
        .placed_overlays()
        .into_iter()
        .filter(|p| span.overlaps(p.start, p.end))
        .map(|p| &p.overlay.id)
        .collect();
    // Like the editor, keep new items above any active backing. A free
    // lane below it would accept the edit but hide its entire picture.
    let first = timeline.tracks.iter().rposition(|track|track.items.iter().any(|item| {
        busy.contains(&item.id) && matches!(&item.content, OverlayContent::Sticker {element} if element["src"]=="effect:backdrop")
    })).map_or(0,|index|index+1);
    let mut insert = if kind == TrackKind::Video {
        first
    } else {
        timeline.tracks.len()
    };
    for (index, track) in timeline.tracks.iter().enumerate().skip(first) {
        if track.kind != Some(kind) {
            continue;
        }
        if !track.items.iter().any(|i| busy.contains(&i.id)) {
            timeline.tracks[index].items.push(overlay);
            return;
        }
        insert = index + 1;
    }
    timeline.tracks.insert(
        insert,
        OverlayTrack {
            id: new_id(),
            kind: Some(kind),
            items: vec![overlay],
        },
    );
}

fn add_audio(timeline: &mut Timeline, span: &Span, item: AudioItem) {
    let busy: HashSet<_> = timeline
        .placed_audio()
        .into_iter()
        .filter(|p| span.overlaps(p.start, p.end))
        .map(|p| &p.item.id)
        .collect();
    if let Some(index) = timeline
        .audio_tracks
        .iter()
        .position(|t| !t.items.iter().any(|i| busy.contains(&i.id)))
    {
        timeline.audio_tracks[index].items.push(item);
    } else {
        timeline.audio_tracks.push(AudioTrack {
            id: new_id(),
            items: vec![item],
        });
    }
}

fn remove(timeline: &mut Timeline, id: &str) -> Result<(), String> {
    if let Some(i) = timeline.subtitles.iter().position(|item| item.id == id) {
        timeline.subtitles.remove(i);
        return Ok(());
    }
    for (index, track) in timeline.tracks.iter_mut().enumerate() {
        if let Some(i) = track.items.iter().position(|item| item.id == id) {
            track.items.remove(i);
            if track.items.is_empty() {
                timeline.tracks.remove(index);
            }
            return Ok(());
        }
    }
    for (index, track) in timeline.audio_tracks.iter_mut().enumerate() {
        if let Some(i) = track.items.iter().position(|item| item.id == id) {
            track.items.remove(i);
            if track.items.is_empty() {
                timeline.audio_tracks.remove(index);
            }
            return Ok(());
        }
    }
    Err("Unknown item id; remove cannot delete clips or entire tracks".into())
}

fn bounded(value: f64, min: f64, max: f64, name: &str) -> Result<f64, String> {
    if !(min..=max).contains(&value) {
        return Err(format!("{name} must be between {min} and {max}"));
    }
    Ok(value)
}

fn volume(value: f64) -> Result<f64, String> {
    bounded(value, 0.0, MAX_VOLUME, "volume")
}

fn plain(text: &str) -> Result<(), String> {
    if text.trim().is_empty()
        || text.chars().count() > 1000
        || text.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err("Use 1–1000 characters of non-blank plain text".into());
    }
    Ok(())
}

impl Position {
    fn validate(&self) -> Result<(), String> {
        if let Some(x) = self.x {
            bounded(x, 0.0, 1920.0, "x")?;
        }
        if let Some(y) = self.y {
            bounded(y, 0.0, 1080.0, "y")?;
        }
        if let Some(r) = self.rotation {
            bounded(r, -180.0, 180.0, "rotation")?;
        }
        Ok(())
    }

    fn place(&self, element: &mut Value) -> Result<(), String> {
        self.validate()?;
        for (key, value) in [("x", self.x), ("y", self.y), ("rotation", self.rotation)] {
            if let Some(n) = value {
                element[key] = json!(n);
            }
        }
        Ok(())
    }
}

// A punch-in is a muted duplicate of the playing picture, not a second
// soundtrack or a new timeline format. Keep exact fractional source times.
fn punch_in(
    timeline: &Timeline,
    span: &Span,
    sources: &Sources,
    scale: f64,
    (focus_x, focus_y): (Option<f64>, Option<f64>),
    keep_visible: Option<zoom::KeepVisible>,
    (ease_in_frames, ease_out_frames): (u32, u32),
) -> Result<VideoOverlay, String> {
    let scale = bounded(scale, zoom::MIN_SCALE, 2., "scale")?;
    let x = bounded(focus_x.unwrap_or(0.5), 0., 1., "focus_x")?;
    let y = bounded(focus_y.unwrap_or(0.5), 0., 1., "focus_y")?;
    if ease_in_frames.saturating_add(ease_out_frames) >= span.frames {
        return Err("Zoom eases must leave at least one frame at full scale".into());
    }
    let clip = timeline
        .clips
        .iter()
        .find(|clip| clip.id == span.clip_id)
        .ok_or("Missing zoom anchor")?;
    if span.start + span.duration > clip.end + EPSILON {
        return Err("Keep the zoom within a single main-track clip".into());
    }
    if timeline
        .placed_overlays()
        .iter()
        .any(|p| p.overlay.video().is_some() && span.overlaps(p.start, p.end))
    {
        return Err("A zoom would obscure an existing video overlay".into());
    }
    let picture = zoom::Picture::new(timeline, sources, clip.material_id);
    let motion = (ease_in_frames > 0 || ease_out_frames > 0).then_some(VideoMotion {
        from_x: 960.,
        from_y: 540.,
        from_width: picture.fitted_width(),
        ease_in_frames,
        ease_out_frames,
    });
    let element = picture.target(scale, (x, y), motion.is_some(), keep_visible)?;
    bounded(element.width, 16., zoom::MAX_WIDTH, "width")?;
    Ok(VideoOverlay {
        material_id: clip.material_id,
        source_start: span.start,
        playback_rate: None,
        crop: None,
        volume: 0.,
        opacity: 1.,
        motion,
        element,
    })
}

/// New items start with editor defaults. Updates patch just the requested
/// fields, including inside editor-owned elements (leave fonts, styles, etc.).
fn add(
    timeline: &mut Timeline,
    fps: f64,
    id: &str,
    span: &Span,
    item: &Item,
    sources: &Sources,
) -> Result<(), String> {
    let content = match item {
        Item::Clip { .. } => return Err("Use set_project_clips to add clips".into()),
        Item::Subtitle { text, .. } => {
            timeline.subtitles.push(TimelineSubtitle {
                id: id.into(),
                clip_id: span.clip_id.clone(),
                start: span.start,
                end: span.start + span.duration,
                text: text.clone().ok_or("A subtitle needs text")?,
                emphasis: None,
                local_asr: None,
            });
            return Ok(());
        }
        Item::Audio {
            audio_id,
            material_id,
            ..
        } => {
            let source = audio_source(*audio_id, *material_id)?
                .ok_or("Audio needs audio_id or material_id")?;
            add_audio(
                timeline,
                span,
                AudioItem {
                    id: id.into(),
                    clip_id: span.clip_id.clone(),
                    start: span.start,
                    duration: span.duration,
                    source,
                    source_start: 0.0,
                    volume: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    duck_db: 0.0,
                },
            );
            return Ok(());
        }
        Item::Zoom {
            scale,
            focus_x,
            focus_y,
            keep_visible,
            ease_in_frames,
            ease_out_frames,
        } => OverlayContent::Video(punch_in(
            timeline,
            span,
            sources,
            *scale,
            (*focus_x, *focus_y),
            *keep_visible,
            (*ease_in_frames, *ease_out_frames),
        )?),
        Item::Video {
            frame_ref,
            material_id,
            source_start_frame,
            playback_rate,
            crop,
            ..
        } => {
            let (material_id, source_start, playback_rate) = if let Some(frame) = frame_ref {
                if material_id.is_some() || source_start_frame.is_some() || playback_rate.is_some()
                {
                    return Err(
                        "Do not combine frame_ref with material_id, source_start_frame or playback_rate"
                            .into(),
                    );
                }
                let (id, at) = frame_reference(timeline, fps, *frame, sources)?;
                (id, at, Some(0.))
            } else {
                (
                    material_id.ok_or("Video needs material_id or frame_ref")?,
                    0.,
                    *playback_rate,
                )
            };
            let (x, y, width) = if playback_rate.is_some() {
                if !sources.materials.contains_key(&material_id) {
                    return Err(format!("Unknown replay material {material_id}"));
                }
                let picture = zoom::Picture::new(timeline, sources, material_id);
                let width =
                    crop.map_or_else(|| picture.fitted_width(), |c| picture.fitted_crop_width(c));
                (960., 540., width)
            } else {
                (1552., 852., 640.)
            };
            OverlayContent::Video(VideoOverlay {
                material_id,
                source_start,
                playback_rate,
                crop: None,
                volume: if playback_rate.is_some() { 0. } else { 1. },
                opacity: 1.,
                motion: None,
                element: VideoPlacement {
                    x,
                    y,
                    width,
                    rotation: 0.,
                },
            })
        }
        Item::Text { text, .. } => OverlayContent::Text {
            element: json!({
                "id":next_element_id(timeline)?, "kind":"text", "x":960, "y":540, "rotation":0,
                "font":"", "fontSize":120, "bold":true, "align":"center",
                "content":text.as_ref().ok_or("A text overlay needs text")?
            }),
        },
        Item::Sticker {
            sticker_id: None, ..
        } => return Err("A sticker needs sticker_id".into()),
        Item::Sticker { .. }
        | Item::Motion { .. }
        | Item::Shape { .. }
        | Item::Callout { .. }
        | Item::Spotlight { .. }
        | Item::Backdrop { .. }
        | Item::Transition { .. } => OverlayContent::Sticker {
            element: json!({
                "id":next_element_id(timeline)?, "kind":"sticker", "x":960, "y":540,
                "rotation":0, "size":280, "flip":false
            }),
        },
    };
    let overlay = Overlay {
        id: id.into(),
        clip_id: span.clip_id.clone(),
        start: span.start,
        duration: span.duration,
        animation: ArtworkAnimation::None,
        keyframes: vec![],
        graphic_role: None,
        content,
    };
    if matches!(item, Item::Backdrop { .. }) {
        let index = timeline
            .tracks
            .iter()
            .take_while(|t| t.kind == Some(TrackKind::Video))
            .count();
        timeline.tracks.insert(
            index,
            OverlayTrack {
                id: new_id(),
                kind: Some(TrackKind::Sticker),
                items: vec![overlay],
            },
        );
    } else {
        add_overlay(timeline, span, overlay);
    }
    Ok(())
}

fn audio_source(
    audio_id: Option<i64>,
    material_id: Option<i64>,
) -> Result<Option<AudioSource>, String> {
    match (audio_id, material_id) {
        (Some(audio_id), None) if audio_id > 0 => Ok(Some(AudioSource::File { audio_id })),
        (None, Some(material_id)) if material_id > 0 => {
            Ok(Some(AudioSource::Material { material_id }))
        }
        (None, None) => Ok(None),
        _ => Err("Specify exactly one positive audio_id or material_id".into()),
    }
}

fn patch_artwork_motion(
    overlay: &mut Overlay,
    patch: &Item,
    retime: Option<i64>,
    fps: f64,
) -> Result<(), String> {
    let (animation, keys) = match patch {
        Item::Text {
            animation,
            keyframes,
            ..
        }
        | Item::Sticker {
            animation,
            keyframes,
            ..
        }
        | Item::Shape {
            animation,
            keyframes,
            ..
        } => (*animation, keyframes),
        Item::Callout {
            animation,
            keyframes,
            ..
        } => (Some(animation.unwrap_or(ArtworkAnimation::Pop)), keyframes),
        _ => return Ok(()),
    };
    if let Some(keys) = keys {
        overlay.keyframes.clone_from(keys);
    } else if animation.is_some() {
        overlay.keyframes.clear();
    } else if let Some(advance) = retime {
        overlay.trim_keyframes(advance, fps)?;
    }
    if !overlay.keyframes.is_empty() {
        overlay.animation = ArtworkAnimation::None;
    } else if let Some(animation) = animation {
        overlay.animation = animation;
    }
    overlay.validate_keyframes(fps)
}

fn patch_typography(
    element: &mut Value,
    tracking: Option<f64>,
    emphasis: Option<Option<TextEmphasis>>,
) -> Result<(), String> {
    if element["card"].is_object() {
        if tracking.is_some() || emphasis.is_some() {
            return Err("tracking and emphasis are only available on plain text, not cards".into());
        }
        return Ok(());
    }
    let fields = element.as_object_mut().ok_or("Missing text layer")?;
    if let Some(value) = tracking {
        bounded(value, 0., 0.25, "tracking")?;
        if value == 0. {
            fields.remove("tracking");
        } else {
            fields.insert("tracking".into(), json!(value));
        }
    }
    let content = fields
        .get("content")
        .and_then(Value::as_str)
        .ok_or("Missing text")?;
    match emphasis {
        Some(Some(accent)) => {
            accent.validate(content)?;
            fields.insert("emphasis".into(), json!(accent));
        }
        None if fields.get("emphasis").is_none_or(|saved| {
            TextEmphasis::deserialize(saved).is_ok_and(|a| a.validate(content).is_ok())
        }) => {}
        // An explicit null or a phrase that disappeared in a copy edit.
        _ => {
            fields.remove("emphasis");
        }
    }
    Ok(())
}

fn patch_overlay(
    overlay: &mut Overlay,
    patch: Item,
    fps: f64,
    sources: &Sources,
    new: bool,
) -> Result<(), String> {
    if !new && overlay.is_effect() && matches!(patch, Item::Sticker { .. }) {
        return Err(
            "Update this built-in layer as backdrop, spotlight or transition, not sticker".into(),
        );
    }
    if !new && overlay.is_shape() != matches!(patch, Item::Shape { .. }) {
        return Err("Update shape: layers only as kind=shape".into());
    }
    if !new && overlay.is_motion() != matches!(patch, Item::Motion { .. }) {
        return Err("Update motion: components only as kind=motion".into());
    }
    match (&mut overlay.content, patch) {
        (
            OverlayContent::Sticker { element },
            Item::Motion {
                preset,
                position,
                dock,
                size,
                motion,
            },
        ) => {
            if new && (preset.is_none() || motion.is_none()) {
                return Err("A motion component requires preset and motion".into());
            }
            if let Some(preset) = preset {
                element["src"] = json!(format!("motion:{preset}"));
                element["aspect"] = json!(if preset == "counter" { 4 } else { 1 });
            }
            if let Some(spec) = motion {
                element["motion"] = json!(spec);
            }
            if let Some(p) = position {
                if dock.is_some() && (p.x.is_some() || p.y.is_some()) {
                    return Err("Use dock or position.x/y, not both".into());
                }
                p.place(element)?;
            }
            if new || size.is_some() {
                element["size"] = json!(size.unwrap_or(680));
            }
        }
        (
            OverlayContent::Sticker { element },
            Item::Shape {
                shape,
                position,
                width,
                height,
                fill,
                radius,
                ..
            },
        ) => {
            let (w, h) = if new {
                let kind = shape.ok_or("A shape needs shape: rect, ellipse or line")?;
                let (w, h, radius) = match kind {
                    ShapeKind::Rect => (360., 200., 0),
                    ShapeKind::Ellipse => (240., 240., 0),
                    ShapeKind::Line => (480., 8., 4),
                };
                element["shape"] = json!({"fill":"#85E3FF","radius":radius});
                (w, h)
            } else {
                let size = element["size"].as_f64().ok_or("Missing shape size")?;
                let aspect = element["aspect"].as_f64().ok_or("Missing shape aspect")?;
                if !element["shape"].is_object() || aspect <= 0. {
                    return Err("Invalid shape sticker".into());
                }
                (size * aspect.min(1.), size / aspect.max(1.))
            };
            if let Some(kind) = shape {
                element["src"] = json!(kind.src());
            }
            if let Some(position) = position {
                position.place(element)?;
            }
            // Preserve both stored numbers on a style-only or motion-only edit.
            if new || width.is_some() || height.is_some() {
                let w = width.map_or(Ok(w), |v| bounded(v, 2., 1600., "width"))?;
                let h = height.map_or(Ok(h), |v| bounded(v, 2., 1600., "height"))?;
                element["size"] = json!(w.max(h));
                element["aspect"] = json!(w / h);
            }
            if let Some(fill) = fill {
                element["shape"]["fill"] = json!(fill);
            }
            if let Some(radius) = radius {
                element["shape"]["radius"] = json!(bounded(radius, 0., 800., "radius")?);
            }
            overlay.validate_shape()?;
        }
        (
            OverlayContent::Sticker { element },
            Item::Spotlight {
                position,
                width,
                height,
                opacity,
            },
        ) if new || element["src"] == "effect:spotlight" => {
            if new {
                if position.is_none() {
                    return Err("A spotlight needs position.x and position.y".into());
                }
                element["src"] = json!("effect:spotlight");
                element["effect"] = json!({"width":480.0,"height":300.0,"opacity":0.6});
            }
            if let Some(center) = position {
                element["x"] = json!(center.x);
                element["y"] = json!(center.y);
            }
            if !element["effect"].is_object() {
                return Err("Missing spotlight aperture".into());
            }
            for (key, value) in [("width", width), ("height", height), ("opacity", opacity)] {
                if let Some(value) = value {
                    element["effect"][key] = json!(value);
                }
            }
            let w = element["effect"]["width"]
                .as_f64()
                .ok_or("Missing spotlight width")?;
            let h = element["effect"]["height"]
                .as_f64()
                .filter(|&h| h > 0.)
                .ok_or("Invalid spotlight height")?;
            element["size"] = json!(w.max(h));
            element["aspect"] = json!(w / h);
            overlay.frame_effect()?;
        }
        (OverlayContent::Sticker { element }, Item::Backdrop { fill, opacity })
            if new || element["src"] == "effect:backdrop" =>
        {
            if new {
                *element = super::explain::backdrop(
                    element["id"].as_u64().ok_or("Missing backdrop id")? as u32,
                    "#000000",
                    0.6,
                );
            }
            if !element["effect"].is_object() {
                return Err("Missing backdrop style".into());
            }
            if let Some(color) = fill {
                element["effect"]["fill"] = json!(color);
            }
            if let Some(alpha) = opacity {
                element["effect"]["opacity"] = json!(alpha);
            }
            overlay.frame_effect()?;
        }
        (OverlayContent::Sticker { element }, Item::Transition { preset })
            if new
                || matches!(
                    element["src"].as_str(),
                    Some("effect:fade-to-black" | "effect:flash")
                ) =>
        {
            if new && preset.is_none() {
                return Err("A transition needs preset".into());
            }
            if let Some(preset) = preset {
                element["src"] = json!(match preset {
                    Transition::FadeToBlack => "effect:fade-to-black",
                    Transition::Flash => "effect:flash",
                });
                element["size"] = json!(1920);
                element["aspect"] = json!(1920. / 1080.);
            }
            overlay.frame_effect()?;
        }
        (
            OverlayContent::Text { element },
            Item::Text {
                text,
                tracking,
                emphasis,
                card,
                position,
                font_size,
                bold,
                style,
                ..
            },
        ) if element.is_object() => {
            if let Some(position) = position {
                position.place(element)?;
            }
            if let Some(text) = text {
                plain(&text)?;
                element["content"] = json!(text);
            }
            if let Some(size) = font_size {
                bounded(f64::from(size), 12.0, 800.0, "font_size")?;
                element["fontSize"] = json!(size);
            }
            if let Some(bold) = bold {
                element["bold"] = json!(bold);
            }
            graphics::patch_card(element, overlay.graphic_role.as_deref(), card)?;
            patch_typography(element, tracking, emphasis)?;
            if overlay.graphic_role.is_some() {
                // The template pass checks text limits and sets the complete
                // appearance after all operations, including role changes.
                return Ok(());
            }
            if element["card"].is_object() {
                if style.is_some() {
                    return Err("Reapply a card template to change its palette, or choose a plain text role before setting style".into());
                }
                let content = element["content"].as_str().unwrap_or_default();
                if content.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
                    || content.chars().count() > 9
                    || element["fontSize"].as_f64().unwrap_or_default() > 240.
                {
                    return Err(
                        "Use one card title of at most 9 characters and font_size up to 240".into(),
                    );
                }
                return Ok(());
            }
            if new || style.is_some() {
                graphics::apply_text_style(element, style.as_deref().unwrap_or("white"))?;
            }
            // The CSS font is measured by the client. Bound the line box
            // conservatively here; export rejects images over 4096x4096.
            let text = element["content"].as_str().ok_or("Missing text")?;
            let size = element["fontSize"].as_f64().ok_or("Missing font size")?;
            let width = text
                .split('\n')
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0) as f64;
            let height = text.split('\n').count() as f64 * 1.25;
            let tracking = element["tracking"].as_f64().unwrap_or_default();
            if (width * (1. + tracking) + 0.7).hypot(height + 0.3) * size + size * 0.6 > 4096.0 {
                return Err(
                    "Text may exceed the editor's 4096px overlay; reduce font_size or wrap lines"
                        .into(),
                );
            }
        }
        (
            OverlayContent::Sticker { element },
            Item::Callout {
                preset,
                position,
                size,
                flip,
                ..
            },
        ) if new => {
            if !CALLOUTS.contains(&preset) {
                return Err("Unknown callout preset".into());
            }
            if position.x.is_none() || position.y.is_none() {
                return Err(
                    "A callout needs the target center in position.x and position.y".into(),
                );
            }
            position.place(element)?;
            if let Some(size) = size {
                // The central quarter-radius stays clear even with rise's 36px travel.
                bounded(f64::from(size), 160.0, 1600.0, "size")?;
                element["size"] = json!(size);
            }
            element["src"] = json!(format!("builtin:callout-{preset}"));
            element["aspect"] = json!(1.0);
            element["flip"] = json!(flip.unwrap_or(false));
        }
        (
            OverlayContent::Sticker { element },
            Item::Sticker {
                sticker_id,
                position,
                size,
                flip,
                ..
            },
        ) if element.is_object() => {
            if let Some(position) = position {
                position.place(element)?;
            }
            if let Some(id) = sticker_id {
                let (reference, aspect) = sources.stickers.get(&id).ok_or("Unknown sticker_id")?;
                element["src"] = json!(reference);
                element["aspect"] = json!(aspect);
            }
            if let Some(size) = size {
                bounded(f64::from(size), 24.0, 1600.0, "size")?;
                element["size"] = json!(size);
            }
            if let Some(flip) = flip {
                element["flip"] = json!(flip);
            }
        }
        (
            OverlayContent::Video(video),
            Item::Video {
                frame_ref,
                material_id,
                source_start_frame,
                playback_rate,
                crop,
                position,
                width,
                volume: gain,
                opacity,
            },
        ) => {
            if !new && frame_ref.is_some() {
                return Err("frame_ref is add-only. Update the resulting video by id.".into());
            }
            if let Some(id) = material_id {
                if id <= 0 {
                    return Err("Expected a positive material_id".into());
                }
                video.material_id = id;
            }
            if let Some(frame) = source_start_frame {
                video.source_start = f64::from(frame) / fps;
            }
            if let Some(rate) = playback_rate {
                video.playback_rate = Some(rate);
                video.volume = 0.;
            }
            if let Some(crop) = crop {
                if video.playback_rate.is_none() {
                    return Err("crop requires playback_rate".into());
                }
                video.crop = (crop.fractions() != (1., 1.)).then_some(crop);
            }
            if let Some(gain) = gain {
                video.volume = volume(gain)?;
            }
            video.validate_replay(overlay.duration, f64::INFINITY)?;
            if let Some(opacity) = opacity {
                video.opacity = bounded(opacity, 0.0, 1.0, "opacity")?;
            }
            let element = &mut video.element;
            if let Some(width) = width {
                element.width = bounded(width, 16.0, 7680.0, "width")?;
            }
            if video.playback_rate.is_some() {
                bounded(element.width, 16., zoom::MAX_WIDTH, "replay width")?;
            }
            if let Some(p) = position {
                p.validate()?;
                element.x = p.x.unwrap_or(element.x);
                element.y = p.y.unwrap_or(element.y);
                element.rotation = p.rotation.unwrap_or(element.rotation);
            }
        }
        _ => return Err("Overlay kind does not match the existing item".into()),
    }
    Ok(())
}

fn apply_one(
    timeline: &mut Timeline,
    fps: f64,
    sources: &Sources,
    edit: Edit,
    guard_dialogue: bool,
) -> Result<String, String> {
    let new = edit.op == Op::Add;
    let id = match (new, edit.id) {
        (true, None) => new_id(),
        (false, Some(id)) => id,
        _ => return Err("Supply an existing id only for update or remove".into()),
    };
    if edit.op == Op::Remove {
        if edit.item.is_some() || edit.from_frame.is_some() || edit.duration_frames.is_some() {
            return Err("Remove takes only op and id".into());
        }
        remove(timeline, &id)?;
        return Ok(id);
    }
    let item = edit.item.ok_or("Add and update require item")?;
    if !new && matches!(item, Item::Callout { .. }) {
        return Err("Callout is add-only. Update the resulting sticker item by id.".into());
    }
    if let Item::Clip {
        index,
        source_start_frame,
        volume: gain,
    } = item
    {
        if new || edit.from_frame.is_some() {
            return Err("Clips can only be updated; use index instead of from_frame".into());
        }
        let current = timeline
            .clips
            .iter()
            .position(|clip| clip.id == id)
            .ok_or("Unknown clip id")?;
        let index = index.unwrap_or(current);
        if index >= timeline.clips.len() {
            return Err("Invalid clip index".into());
        }
        let previous = &timeline.clips[current];
        let mut clip = previous.clone();
        if let Some(frame) = source_start_frame {
            clip.start = f64::from(frame) / fps;
        }
        if let Some(frames) = edit.duration_frames {
            clip.end = clip.start + f64::from(frames) / fps;
        }
        if clip.duration() + EPSILON < 0.1 {
            return Err("Clip must last at least 0.1s".into());
        }
        if let Some(gain) = gain {
            clip.volume = volume(gain)?;
        }
        // Clip edits precede timed edits. Check the saved cues even if this
        // same batch will remove or retime a subtitle.
        if guard_dialogue && (clip.start != previous.start || clip.end != previous.end) {
            for cue in timeline.subtitles.iter().filter(|cue| cue.clip_id == id) {
                cue.guard_trim(Some(previous), &clip, Some(fps))?;
            }
        }
        timeline.clips.remove(current);
        timeline.clips.insert(index, clip);
        return Ok(id);
    }
    let span = match (edit.from_frame, edit.duration_frames) {
        (Some(from), Some(duration)) => Some(Span::new(
            timeline,
            fps,
            from,
            duration,
            matches!(item, Item::Subtitle { .. }),
        )?),
        (None, None) if !new => None,
        _ => {
            return Err(
                "Supply from_frame, from_subtitle or from_edit with duration_frames for adds and retiming"
                    .into(),
            )
        }
    };
    if let Some(span) = &span {
        if matches!(
            item,
            Item::Spotlight { .. } | Item::Transition { .. } | Item::Backdrop { .. }
        ) && span.from + span.duration > timeline.main_duration() + EPSILON
        {
            return Err("A full-frame effect must fit inside the main track".into());
        }
        if matches!(item, Item::Transition { .. }) && span.frames < 3 {
            return Err("A transition needs at least three frames".into());
        }
    }
    if new {
        add(timeline, fps, &id, span.as_ref().unwrap(), &item, sources)?;
    }
    if matches!(item, Item::Zoom { .. }) {
        return if new {
            Ok(id)
        } else {
            Err("Zoom is add-only. Update the resulting video item by id.".into())
        };
    }
    // Moving a trimmed item in the editor moves the part currently playing,
    // not the source frames hidden by the clip's head trim. An explicit
    // source_start_frame below takes precedence.
    let previous = if !new && span.is_some() && !matches!(item, Item::Subtitle { .. }) {
        visible_spans(timeline).get(&id).copied()
    } else {
        None
    };
    let skip = previous.map_or(0., |p| p.2);
    match item {
        Item::Subtitle { text, emphasis } => {
            let cue = timeline
                .subtitles
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or("Unknown subtitle id")?;
            if let Some(text) = text {
                plain(&text)?;
                if cue.text != text {
                    cue.local_asr = None;
                    cue.text = text;
                }
            }
            if let Some(replacement) = emphasis {
                if let Some(value) = &replacement {
                    value.validate(&cue.text)?;
                }
                cue.emphasis = replacement;
            } else {
                cue.clear_stale_emphasis();
            }
            if let Some(span) = span {
                let end = span.start + span.duration;
                if cue.clip_id != span.clip_id || cue.start != span.start || cue.end != end {
                    cue.local_asr = None;
                }
                cue.clip_id = span.clip_id;
                cue.start = span.start;
                cue.end = end;
            }
        }
        Item::Audio {
            audio_id,
            material_id,
            source_start_frame,
            volume: gain,
            fade_in_frames,
            fade_out_frames,
            duck_db,
        } => {
            let sound = timeline
                .audio_tracks
                .iter_mut()
                .flat_map(|t| &mut t.items)
                .find(|i| i.id == id)
                .ok_or("Unknown audio item id")?;
            if let Some(span) = span {
                sound.clip_id = span.clip_id;
                sound.start = span.start;
                sound.duration = span.duration;
                sound.source_start += skip;
            }
            if let Some(source) = audio_source(audio_id, material_id)? {
                sound.source = source;
            }
            if let Some(frame) = source_start_frame {
                sound.source_start = f64::from(frame) / fps;
            }
            if let Some(gain) = gain {
                sound.volume = volume(gain)?;
            }
            if let Some(n) = fade_in_frames {
                sound.fade_in = f64::from(n) / fps;
            }
            if let Some(n) = fade_out_frames {
                sound.fade_out = f64::from(n) / fps;
            }
            if let Some(db) = duck_db {
                sound.duck_db = db;
            }
            if sound.fade_in + sound.fade_out > sound.duration + EPSILON {
                return Err("Combined audio fades exceed item duration".into());
            }
        }
        _ => {
            let past_end = span
                .as_ref()
                .is_some_and(|s| s.from + s.duration > timeline.main_duration() + EPSILON);
            let overlay = timeline
                .tracks
                .iter_mut()
                .flat_map(|t| &mut t.items)
                .find(|i| i.id == id)
                .ok_or("Unknown overlay id")?;
            let retime = span
                .as_ref()
                .filter(|_| !new && (!overlay.keyframes.is_empty() || overlay.is_motion()))
                .map(|span| {
                    // A stationary out point means a head trim. Otherwise move
                    // the visible curve, clipping only to the requested length.
                    let Some((start, end, skip)) = previous else {
                        return 0;
                    };
                    let first = if (span.from + span.duration - end).abs() <= EPSILON {
                        span.from
                    } else {
                        start
                    };
                    crate::project::motion_frame(first, fps)
                        - crate::project::motion_frame(start - skip, fps)
                });
            if let Some(span) = span {
                overlay.clip_id = span.clip_id;
                overlay.start = span.start;
                overlay.duration = span.duration;
                if let OverlayContent::Video(video) = &mut overlay.content {
                    video.source_start = video.source_at(skip);
                }
            }
            graphics::assign(overlay, &item, new, timeline.graphic_template.as_deref())?;
            if let Some(advance) = retime {
                overlay.shift_motion(advance, fps)?;
            }
            patch_artwork_motion(overlay, &item, retime, fps)?;
            let dock = match item {
                Item::Motion { dock, .. } => dock,
                _ => None,
            };
            patch_overlay(overlay, item, fps, sources, new)?;
            // Validate every motion patch. Only an explicit dock resolves a
            // new center, using the final preset, size and rotation.
            if let Some(component) = overlay.motion_element()? {
                if let Some(dock) = dock {
                    let (w, h) = sources.materials[&timeline.clips[0].material_id].dimensions;
                    let (x, y) = dock.resolve(
                        timeline.render_settings.resolution.dimensions(w, h),
                        component.dimensions(),
                        timeline.subtitle_style.as_ref(),
                    )?;
                    if let OverlayContent::Sticker { element } = &mut overlay.content {
                        element["x"] = json!(x);
                        element["y"] = json!(y);
                    }
                }
            }
            if past_end && overlay.video().is_some_and(|v| v.playback_rate.is_some()) {
                return Err("A replay must end within the main track".into());
            }
        }
    }
    Ok(id)
}

pub(super) fn apply(
    timeline: &mut Timeline,
    fps: f64,
    sources: &Sources,
    edits: Vec<Edit>,
    guard_dialogue: bool,
) -> Result<Vec<String>, String> {
    check_ids(timeline)?;
    // Do not make beat timing depend on whether a subtitle update comes
    // before or after its dependent graphic in the same request.
    let edited: HashSet<_> = edits.iter().filter_map(|e| e.id.as_deref()).collect();
    if edits
        .iter()
        .filter_map(|e| e.from_subtitle.as_ref())
        .any(|b| edited.contains(b.id.as_str()))
    {
        return Err(
            "Save changes to the referenced subtitle before using it as a dialogue beat".into(),
        );
    }
    let mut changed = Vec::with_capacity(edits.len());
    let mut anchors = Vec::with_capacity(edits.len());
    let mut sequences = false;
    for (index, mut edit) in edits.into_iter().enumerate() {
        let clip = matches!(edit.item, Some(Item::Clip { .. }));
        if sequences && clip {
            return Err("Put clip updates before all timed item edits".into());
        }
        sequences |= !clip;
        edit.resolve_beat(timeline, fps, &anchors)
            .map_err(|e| format!("edits[{index}]: {e}"))?;
        anchors.push(
            if clip || matches!(edit.item, Some(Item::Subtitle { .. })) {
                None
            } else {
                edit.from_frame.zip(edit.duration_frames)
            },
        );
        let id = apply_one(timeline, fps, sources, edit, guard_dialogue)
            .map_err(|e| format!("edits[{index}]: {e}"))?;
        if changed.contains(&id) {
            return Err("Edit each id once per request".into());
        }
        changed.push(id);
    }
    check_ids(timeline)?;
    check_tracks(timeline)?;
    Ok(changed)
}
