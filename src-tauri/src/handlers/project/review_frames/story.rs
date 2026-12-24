//! Timeline hints, not observations from the supplied pictures. Stories
//! remain ordinary editable layers: use current placements, not a creation
//! receipt, track number, or the wording of a particular slide.
use super::{frame_at, json, Timeline, Value};
use crate::project::{OverlayContent, PlacedOverlay, TimelineClip};
use std::collections::HashMap;

const MAX_FLAGS: usize = 8;

type Zone = (u8, u8);

struct Card<'a> {
    clip: &'a TimelineClip,
    middle: u64,
    frames: u64,
    headline: Option<Zone>,
    illustration: Option<Zone>,
}

impl Card<'_> {
    // Compare broad positions. In particular, a left-aligned headline's
    // center moves with its length. The editor uses a 1920×1080 grid.
    fn layout(&mut self, layers: &[PlacedOverlay<'_>], fps: f64) {
        let mut largest = 0.;
        for p in layers {
            if !(frame_at(p.start, fps)..frame_at(p.end, fps)).contains(&self.middle) {
                continue;
            }
            let layer = p.overlay;
            let pose = layer.artwork_pose(p.start - p.skip, p.end, self.middle as i64, fps);
            if pose.opacity < 0.5 {
                continue;
            }
            let zone = |element: &Value| {
                let x = element["x"].as_f64()? + pose.dx;
                let y = element["y"].as_f64()? + pose.dy;
                let column = if x < 840. {
                    0
                } else if x > 1080. {
                    2
                } else {
                    1
                };
                Some((column, (y / 360.).clamp(0., 2.) as u8))
            };
            match &layer.content {
                OverlayContent::Text { element } => {
                    let size = element["fontSize"].as_f64().unwrap_or_default() * pose.scale;
                    // Ignore decorative quotation marks, even at display size.
                    if size > largest
                        && element["content"]
                            .as_str()
                            .is_some_and(|s| s.chars().any(char::is_alphanumeric))
                    {
                        largest = size;
                        self.headline = zone(element);
                    }
                }
                OverlayContent::Sticker { element } => {
                    let src = element["src"].as_str().unwrap_or_default();
                    if src.starts_with("builtin:art-")
                        || (layer.is_motion() && src != "motion:counter")
                    {
                        self.illustration = zone(element);
                    }
                }
                OverlayContent::Video(_) => (),
            }
        }
    }
}

fn reading_time(p: &PlacedOverlay<'_>, fps: f64) -> Option<Value> {
    let OverlayContent::Text { element } = &p.overlay.content else {
        return None;
    };
    // Same 10 non-space characters/s heuristic as editorial. Use the
    // visible item span, not the whole scene or the untrimmed duration.
    let text = element["content"].as_str().unwrap_or_default();
    let detail = element["card"]["detail"].as_str().unwrap_or_default();
    let chars = text
        .chars()
        .chain(detail.chars())
        .filter(|c| !c.is_whitespace())
        .count();
    let from = frame_at(p.start, fps);
    let until = frame_at(p.end, fps);
    if from >= until || chars as f64 * fps <= 10. * (until - from) as f64 {
        return None;
    }
    let middle = from + (until - from) / 2;
    let pose = p
        .overlay
        .artwork_pose(p.start - p.skip, p.end, middle as i64, fps);
    (pose.opacity >= 0.5).then(|| json!({
        "issue":"short_reading_time", "clip_ids":[p.overlay.clip_id], "item_ids":[p.overlay.id],
        "characters":chars, "duration_frames":until-from, "suggested_frames":[middle],
        "advice":"Check the hold (>10 nonspace chars/s). Shorten copy or allow more reading time without cutting narration."
    }))
}

pub(in crate::handlers::project) fn flags(
    timeline: &Timeline,
    fps: f64,
    canvas: impl Fn(i64) -> bool,
) -> Vec<Value> {
    if !timeline.clips.iter().any(|c| canvas(c.material_id)) {
        return vec![];
    }
    let mut by_clip = HashMap::<&str, Vec<_>>::new();
    let mut motion = Vec::new();
    for p in timeline.placed_overlays() {
        if p.overlay.is_motion() {
            motion.push((frame_at(p.start, fps), frame_at(p.end, fps)));
        }
        by_clip.entry(&p.overlay.clip_id).or_default().push(p);
    }
    let mut cards = Vec::new();
    let mut reading = Vec::new();
    for placed in timeline.placed() {
        let clip = placed.clip;
        let start = frame_at(placed.offset, fps);
        let end = frame_at(placed.offset + clip.duration(), fps);
        let mut card = Card {
            clip,
            middle: start + (end - start) / 2,
            frames: end - start,
            headline: None,
            illustration: None,
        };
        if canvas(clip.material_id) && start < end {
            let layers = by_clip.get(clip.id.as_str()).map_or(&[][..], Vec::as_slice);
            reading.extend(
                layers
                    .iter()
                    .filter_map(|p| reading_time(p, fps))
                    .take(MAX_FLAGS - reading.len()),
            );
            // A single illustration or readout continuing across cuts is
            // intentional continuity, not a run of independent slides.
            let linked = motion
                .iter()
                .any(|&(a, b)| a < end && b > start && (a < start || b > end));
            if !linked {
                card.layout(layers, fps);
            }
        }
        // Keep gaps (including recorded footage) so no run jumps over them.
        cards.push(card);
    }

    let mut flags = Vec::new();
    let mut runs = |issue: &str, advice: &str, same: fn(&Card, &Card) -> bool| {
        for run in cards
            .chunk_by(|a, b| {
                a.headline.is_some()
                    && b.headline.is_some()
                    && !a.clip.continues_into(b.clip, fps)
                    && same(a, b)
            })
            .filter(|run| run.len() >= 3)
        {
            if flags.len() == MAX_FLAGS {
                break;
            }
            // A generated story has at most twelve scenes. Bound examples
            // even after arbitrary edits to a saved project.
            let examples = &run[..run.len().min(12)];
            flags.push(json!({
                "issue":issue, "advice":advice, "run_length":run.len(),
                "clip_ids":examples.iter().map(|c| &c.clip.id).collect::<Vec<_>>(),
                "suggested_frames":examples.iter().map(|c| c.middle).collect::<Vec<_>>(),
            }));
        }
    };
    runs(
        "repeated_layout",
        "Compare headline and art positions. Vary the focal point only if it helps the story.",
        |a, b| a.headline == b.headline && a.illustration == b.illustration,
    );
    runs(
        "repeated_pacing",
        "Equal scene lengths. Check cut rhythm; vary the reveal or hold to suit the reading load.",
        |a, b| a.frames == b.frames,
    );
    flags.extend(reading.into_iter().take(MAX_FLAGS - flags.len()));
    flags
}
