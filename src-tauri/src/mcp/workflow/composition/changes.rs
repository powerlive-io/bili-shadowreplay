//! Apply edits to a private working copy. Clip edits precede sequences, so
//! every project frame in a batch addresses the same, final main track.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{visible_spans, Sources, EPSILON, STYLES};
use crate::project::{
    new_id, AudioItem, AudioSource, AudioTrack, Overlay, OverlayContent, OverlayTrack, Timeline,
    TimelineSubtitle, TrackKind, VideoOverlay, VideoPlacement, MAX_VOLUME,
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
    duration_frames: Option<u32>,
    pub(super) item: Option<Item>,
}

impl Edit {
    pub(super) fn add(from_frame: u32, duration_frames: u32, item: Item) -> Self {
        Self {
            op: Op::Add,
            id: None,
            from_frame: Some(from_frame),
            duration_frames: Some(duration_frames),
            item: Some(item),
        }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub(super) x: Option<f64>,
    pub(super) y: Option<f64>,
    pub(super) rotation: Option<f64>,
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
    },
    Text {
        text: Option<String>,
        position: Option<Position>,
        font_size: Option<u32>,
        bold: Option<bool>,
        style: Option<String>,
    },
    Sticker {
        sticker_id: Option<String>,
        position: Option<Position>,
        size: Option<u32>,
        flip: Option<bool>,
    },
    Zoom {
        scale: f64,
        focus_x: Option<f64>,
        focus_y: Option<f64>,
    },
    Video {
        material_id: Option<i64>,
        source_start_frame: Option<u32>,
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
    },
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

/// A start in the anchor clip's material, and a duration in project time.
struct Span {
    clip_id: String,
    start: f64,
    duration: f64,
    from: f64,
}

impl Span {
    fn new(
        timeline: &Timeline,
        fps: f64,
        from: u32,
        frames: u32,
        cue: bool,
    ) -> Result<Self, String> {
        let from = f64::from(from) / fps;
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
        let placed = timeline
            .placed()
            .into_iter()
            .find(|p| from + EPSILON / fps < p.offset + p.clip.duration())
            .ok_or("Start outside the main track")?;
        let start = placed.clip.start + (from - placed.offset).max(0.0);
        if cue && start + duration > placed.clip.end + EPSILON {
            return Err("A subtitle must fit in one clip; split it at the cut".into());
        }
        Ok(Self {
            clip_id: placed.clip.id.clone(),
            start,
            duration,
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
    let mut insert = if kind == TrackKind::Video {
        0
    } else {
        timeline.tracks.len()
    };
    for (index, track) in timeline.tracks.iter().enumerate() {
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
    focus_x: Option<f64>,
    focus_y: Option<f64>,
) -> Result<VideoOverlay, String> {
    let scale = bounded(scale, 1.05, 2., "scale")?;
    let x = bounded(focus_x.unwrap_or(0.5), 0., 1., "focus_x")?;
    let y = bounded(focus_y.unwrap_or(0.5), 0., 1., "focus_y")?;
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
    let (w, h) = sources.materials[&timeline.clips[0].material_id].dimensions;
    let (w, h) = timeline.render_settings.resolution.dimensions(w, h);
    let (w, h) = (f64::from(w), f64::from(h));
    let (sw, sh) = sources.materials[&clip.material_id].dimensions;
    let aspect = f64::from(sw) / f64::from(sh);
    // Match OverlayVideo: independent center axes, a uniform size unit.
    let width = w.min(h * aspect) * scale;
    if width < w - EPSILON || width / aspect < h - EPSILON {
        return Err("Zoom too small to cover the canvas for this source aspect ratio".into());
    }
    let unit = (w / 1920.).min(h / 1080.);
    let center = |focus: f64, ratio: f64| {
        let margin = ((ratio - 1.) / 2.).clamp(0., 0.5);
        0.5 + ((0.5 - focus) * ratio).clamp(-margin, margin)
    };
    Ok(VideoOverlay {
        material_id: clip.material_id,
        source_start: span.start,
        volume: 0.,
        opacity: 1.,
        element: VideoPlacement {
            x: 1920. * center(x, width / w),
            y: 1080. * center(y, width / aspect / h),
            width: bounded(width / unit, 16., 7680., "width")?,
            rotation: 0.,
        },
    })
}

/// New items start with editor defaults. Updates patch just the requested
/// fields, including inside editor-owned elements (leave fonts, styles, etc.).
fn add(
    timeline: &mut Timeline,
    id: &str,
    span: &Span,
    item: &Item,
    sources: &Sources,
) -> Result<(), String> {
    let content = match item {
        Item::Clip { .. } => return Err("Use set_project_clips to add clips".into()),
        Item::Subtitle { text } => {
            timeline.subtitles.push(TimelineSubtitle {
                id: id.into(),
                clip_id: span.clip_id.clone(),
                start: span.start,
                end: span.start + span.duration,
                text: text.clone().ok_or("A subtitle needs text")?,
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
                },
            );
            return Ok(());
        }
        Item::Zoom {
            scale,
            focus_x,
            focus_y,
        } => OverlayContent::Video(punch_in(
            timeline, span, sources, *scale, *focus_x, *focus_y,
        )?),
        Item::Video { material_id, .. } => OverlayContent::Video(VideoOverlay {
            material_id: material_id.ok_or("Picture-in-picture needs material_id")?,
            source_start: 0.0,
            volume: 1.0,
            opacity: 1.0,
            element: VideoPlacement {
                x: 1552.0,
                y: 852.0,
                width: 640.0,
                rotation: 0.0,
            },
        }),
        Item::Text { text, .. } => OverlayContent::Text {
            element: json!({
                "id":next_element_id(timeline)?, "kind":"text", "x":960, "y":540, "rotation":0,
                "font":"", "fontSize":120, "bold":true, "align":"center",
                "content":text.as_ref().ok_or("A text overlay needs text")?
            }),
        },
        Item::Sticker { sticker_id, .. } => {
            sticker_id.as_ref().ok_or("A sticker needs sticker_id")?;
            OverlayContent::Sticker {
                element: json!({
                    "id":next_element_id(timeline)?, "kind":"sticker", "x":960, "y":540,
                    "rotation":0, "size":280, "flip":false
                }),
            }
        }
    };
    add_overlay(
        timeline,
        span,
        Overlay {
            id: id.into(),
            clip_id: span.clip_id.clone(),
            start: span.start,
            duration: span.duration,
            content,
        },
    );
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

fn patch_overlay(
    overlay: &mut Overlay,
    patch: Item,
    fps: f64,
    sources: &Sources,
    new: bool,
) -> Result<(), String> {
    match (&mut overlay.content, patch) {
        (
            OverlayContent::Text { element },
            Item::Text {
                text,
                position,
                font_size,
                bold,
                style,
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
            if new || style.is_some() {
                let preset = STYLES
                    .get(style.as_deref().unwrap_or("white"))
                    .ok_or("Unknown text style")?;
                for key in ["fill", "stroke", "strokeWidth", "background", "shadow"] {
                    element[key] = preset[key].clone();
                }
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
            if (width + 0.7).hypot(height + 0.3) * size + size * 0.6 > 4096.0 {
                return Err(
                    "Text may exceed the editor's 4096px overlay; reduce font_size or wrap lines"
                        .into(),
                );
            }
        }
        (
            OverlayContent::Sticker { element },
            Item::Sticker {
                sticker_id,
                position,
                size,
                flip,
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
                material_id,
                source_start_frame,
                position,
                width,
                volume: gain,
                opacity,
            },
        ) => {
            if let Some(id) = material_id {
                if id <= 0 {
                    return Err("Expected a positive material_id".into());
                }
                video.material_id = id;
            }
            if let Some(frame) = source_start_frame {
                video.source_start = f64::from(frame) / fps;
            }
            if let Some(gain) = gain {
                video.volume = volume(gain)?;
            }
            if let Some(opacity) = opacity {
                video.opacity = bounded(opacity, 0.0, 1.0, "opacity")?;
            }
            let element = &mut video.element;
            if let Some(width) = width {
                element.width = bounded(width, 16.0, 7680.0, "width")?;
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
        let mut clip = timeline.clips.remove(current);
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
                "Supply from_frame and duration_frames together for adds and retiming".into(),
            )
        }
    };
    if new {
        add(timeline, &id, span.as_ref().unwrap(), &item, sources)?;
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
    let skip = if !new && span.is_some() && matches!(item, Item::Audio { .. } | Item::Video { .. })
    {
        visible_spans(timeline).get(&id).map_or(0.0, |p| p.2)
    } else {
        0.0
    };
    match item {
        Item::Subtitle { text } => {
            let cue = timeline
                .subtitles
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or("Unknown subtitle id")?;
            if let Some(text) = text {
                plain(&text)?;
                cue.text = text;
            }
            if let Some(span) = span {
                cue.clip_id = span.clip_id;
                cue.start = span.start;
                cue.end = span.start + span.duration;
            }
        }
        Item::Audio {
            audio_id,
            material_id,
            source_start_frame,
            volume: gain,
            fade_in_frames,
            fade_out_frames,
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
            if sound.fade_in + sound.fade_out > sound.duration + EPSILON {
                return Err("Combined audio fades exceed item duration".into());
            }
        }
        _ => {
            let overlay = timeline
                .tracks
                .iter_mut()
                .flat_map(|t| &mut t.items)
                .find(|i| i.id == id)
                .ok_or("Unknown overlay id")?;
            if let Some(span) = span {
                overlay.clip_id = span.clip_id;
                overlay.start = span.start;
                overlay.duration = span.duration;
                if let OverlayContent::Video(video) = &mut overlay.content {
                    video.source_start += skip;
                }
            }
            patch_overlay(overlay, item, fps, sources, new)?;
        }
    }
    Ok(id)
}

pub(super) fn apply(
    timeline: &mut Timeline,
    fps: f64,
    sources: &Sources,
    edits: Vec<Edit>,
) -> Result<Vec<String>, String> {
    check_ids(timeline)?;
    let mut changed = Vec::with_capacity(edits.len());
    let mut sequences = false;
    for (index, edit) in edits.into_iter().enumerate() {
        let clip = matches!(edit.item, Some(Item::Clip { .. }));
        if sequences && clip {
            return Err("Put clip updates before all timed item edits".into());
        }
        sequences |= !clip;
        let id =
            apply_one(timeline, fps, sources, edit).map_err(|e| format!("edits[{index}]: {e}"))?;
        if changed.contains(&id) {
            return Err("Edit each id once per request".into());
        }
        changed.push(id);
    }
    check_ids(timeline)?;
    check_tracks(timeline)?;
    Ok(changed)
}
