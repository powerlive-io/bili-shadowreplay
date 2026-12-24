//! A cutaway is a set of ordinary project layers, never an inserted clip.
//! The recording (including dialogue) keeps advancing beneath the cutaway.
use super::{changes, zoom, Sources, EPSILON};
use crate::handlers::project::graphic_story::Explainer;
use crate::project::{
    new_id, subtitle_space, timeline_frame, ArtworkAnimation, Overlay, OverlayContent,
    OverlayTrack, RenderResolution, Timeline, VideoOverlay, VideoPlacement,
};
use serde_json::{json, Value};

pub(super) fn backdrop(id: u32, fill: &str, opacity: f64) -> Value {
    json!({"id":id,"kind":"sticker","src":"effect:backdrop","x":960,"y":540,"size":1920,
        "aspect":1920./1080.,"rotation":0,"flip":false,"effect":{"fill":fill,"opacity":opacity}})
}

/// Fit the complete layout in the area left by the existing captions.
/// Centers are normalized on each axis; type and stickers scale uniformly.
struct Viewport {
    resolution: RenderResolution,
    dx: f64,
    dy: f64,
    center_y: f64,
    scale: f64,
}

impl Viewport {
    fn fit(size: (u32, u32), space: (f64, f64)) -> Result<Self, String> {
        let (sx, sy) = (f64::from(size.0) / 1920., f64::from(size.1) / 1080.);
        let (top, bottom) = space;
        let ratio = f64::from(size.0) / f64::from(size.1);
        let resolution = if ratio > 1.33 {
            RenderResolution::FullHd1080p
        } else if ratio < 0.75 {
            RenderResolution::Portrait
        } else {
            RenderResolution::Square
        };
        let (w, h) = resolution.dimensions(1920, 1080);
        let design_height = 1920. * f64::from(h) / f64::from(w);
        let unit = sx.min(sy * (bottom - top) / design_height);
        let scale = unit / sx.min(sy);
        if !(0.5..=1.000001).contains(&scale) {
            return Err("Not enough room for a legible explainer. Pick a gap in the captions or use a smaller docked component.".into());
        }
        Ok(Self {
            resolution,
            dx: unit / sx,
            dy: design_height * unit / (1080. * sy),
            center_y: (top + bottom) / 2.,
            scale,
        })
    }

    fn place(&self, layer: &mut Overlay, id: u32, fps: f64) -> Result<(), String> {
        let (element, field) = match &mut layer.content {
            OverlayContent::Text { element } => (element, "fontSize"),
            OverlayContent::Sticker { element } => (element, "size"),
            OverlayContent::Video(_) => return Err("Unexpected video in graphic story".into()),
        };
        let n = |key: &str| element[key].as_f64().expect("compiled artwork");
        let x = 960. + (n("x") - 960.) * self.dx;
        let y = self.center_y + (n("y") - 540.) * self.dy;
        let size = n(field) * self.scale;
        element["id"] = json!(id);
        element["x"] = json!(x);
        element["y"] = json!(y);
        element[field] = json!(if field == "fontSize" {
            size.floor()
        } else {
            size
        });

        // Keep the last pose if multiple authored frames collapse onto one
        // at a lower output rate. Motion components use seconds directly.
        let frames = timeline_frame(layer.duration, fps) as u32;
        for key in &mut layer.keyframes {
            key.frame = ((f64::from(key.frame) * fps
                / f64::from(crate::handlers::project::canvas::FPS))
            .round() as u32)
                .min(frames.saturating_sub(1));
            key.dx *= self.dx;
            key.dy *= self.dy;
        }
        layer.keyframes.reverse();
        layer.keyframes.dedup_by_key(|k| k.frame);
        layer.keyframes.reverse();
        if layer.keyframes.len() == 1 {
            layer.keyframes.clear();
        }
        Ok(())
    }
}

fn base_layer(
    timeline: &Timeline,
    fps: f64,
    start: u64,
    duration: f64,
    content: OverlayContent,
) -> Result<Overlay, String> {
    let (clip, at) = timeline
        .main_picture(fps, start)
        .ok_or("Explainer starts outside main track")?;
    Ok(Overlay {
        id: new_id(),
        clip_id: clip.id.clone(),
        start: at,
        duration,
        animation: ArtworkAnimation::None,
        keyframes: vec![],
        graphic_role: None,
        content,
    })
}

fn track(layer: Overlay) -> OverlayTrack {
    OverlayTrack {
        id: new_id(),
        kind: Some(layer.track_kind()),
        items: vec![layer],
    }
}

pub(super) async fn insert(
    timeline: &mut Timeline,
    fps: f64,
    sources: &Sources,
    spec: Explainer,
) -> Result<(Vec<String>, Value), String> {
    let from = u64::from(spec.from_frame);
    let start = from as f64 / fps;
    let reference = spec.frame_ref;
    let seconds = spec.seconds()?;
    let end = start + f64::from(seconds);
    if end > timeline.main_duration() + EPSILON {
        return Err(
            "Explainer must fit entirely within the main track; it never extends the recording"
                .into(),
        );
    }
    let end_frame = timeline_frame(end, fps);
    if timeline
        .placed_overlays()
        .iter()
        .any(|p| timeline_frame(p.start, fps) < end_frame && timeline_frame(p.end, fps) > from)
    {
        return Err("Explainer would cover existing overlays. Choose a free span or retime the conflicting layers first.".into());
    }
    let (w, h) = sources.materials[&timeline.clips[0].material_id].dimensions;
    let size = timeline.render_settings.resolution.dimensions(w, h);
    let captions = timeline
        .visible_subtitles()
        .any(|(a, b, _)| a < end && b > start);
    let space = if captions {
        subtitle_space(size, timeline.subtitle_style.as_ref(), false)?
    } else {
        (0., 1080.)
    };
    let viewport = Viewport::fit(size, space)?;
    let resolution = viewport.resolution;
    let (story, fill) = tokio::task::spawn_blocking(move || spec.compile(resolution))
        .await
        .map_err(|e| e.to_string())??;
    let mut layers = Vec::new();
    let mut next = changes::next_element_id(timeline)?;
    let mut report = json!({"from_frame":from,"duration_frames":end_frame-from,"resume_frame":end_frame,
        "subtitle_space":space,"audio":"unchanged","scenes":[]});
    let duration = end.min(timeline.main_duration()) - start;
    if let Some(frame) = reference {
        let (material_id, source_start) = changes::frame_reference(timeline, fps, frame, sources)?;
        let picture = zoom::Picture::new(timeline, sources, material_id);
        let width = picture.fitted_width();
        if !(16.0..=zoom::MAX_WIDTH).contains(&width) {
            return Err("Frame does not fit the canvas".into());
        }
        let (sw, sh) = sources.materials[&material_id].dimensions;
        if u64::from(sw) * u64::from(size.1) != u64::from(sh) * u64::from(size.0) {
            // Letterbox the held picture instead of letting moving footage
            // show through the unused part of a different-aspect canvas.
            layers.push(track(base_layer(
                timeline,
                fps,
                from,
                duration,
                OverlayContent::Sticker {
                    element: backdrop(next, &fill, 1.),
                },
            )?));
            next = next.checked_add(1).ok_or("No free element id")?;
        }
        let video = VideoOverlay {
            material_id,
            source_start,
            playback_rate: Some(0.),
            volume: 0.,
            opacity: 1.,
            crop: None,
            motion: None,
            element: VideoPlacement {
                x: 960.,
                y: 540.,
                width,
                rotation: 0.,
            },
        };
        let freeze = base_layer(timeline, fps, from, duration, OverlayContent::Video(video))?;
        report["freeze"] = json!({"id":freeze.id,"frame_ref":frame,"material_id":material_id,"source_seconds":source_start});
        layers.push(track(freeze));
    }
    let base = base_layer(
        timeline,
        fps,
        from,
        duration,
        OverlayContent::Sticker {
            element: backdrop(next, &fill, if reference.is_some() { 0.78 } else { 1. }),
        },
    )?;
    report["backdrop_id"] = json!(base.id);
    layers.push(track(base));
    let offsets = story
        .placed()
        .into_iter()
        .map(|p| (p.clip.id.clone(), p.offset))
        .collect::<std::collections::HashMap<_, _>>();
    report["scenes"] = json!(story
        .placed()
        .iter()
        .map(|p| json!({
            "from_frame":from+timeline_frame(p.offset,fps),
            "sample_frame":from+timeline_frame(p.offset+p.clip.duration()/2.,fps)
        }))
        .collect::<Vec<_>>());
    for mut lane in story.tracks {
        for layer in &mut lane.items {
            let local = offsets[&layer.clip_id] + layer.start;
            let first = from + timeline_frame(local, fps);
            let until = from + timeline_frame(local + layer.duration, fps);
            let (clip, at) = timeline
                .main_picture(fps, first)
                .ok_or("Explainer item outside main track")?;
            layer.clip_id = clip.id.clone();
            layer.start = at;
            layer.duration = (until as f64 / fps).min(end) - first as f64 / fps;
            next = next.checked_add(1).ok_or("No free element id")?;
            viewport.place(layer, next, fps)?;
        }
        layers.push(lane);
    }
    let changed = layers
        .iter()
        .flat_map(|t| t.items.iter().map(|o| o.id.clone()))
        .collect();
    timeline.tracks.extend(layers);
    changes::check_ids(timeline)?;
    changes::check_tracks(timeline)?;
    Ok((changed, report))
}
