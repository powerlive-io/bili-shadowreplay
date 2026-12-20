//! Plan every cut against one snapshot. Clips and subtitles split at each
//! boundary; an overlay or sound only needs splitting at a jump in playback.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    changes, finish_edit, project_frame_rate, revision, visible_spans, Composition, ProjectPreview,
    State, EPSILON, MAX_EDITS, STALE,
};
use crate::project::{new_id, AudioItem, OverlayContent, Timeline, TimelineClip};

// Repeating a range must not multiply an entire project's contents unchecked.
const MAX_CLIPS: usize = 500;
const MAX_ITEMS: usize = 20_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: i64,
    revision: String,
    dry_run: Option<bool>,
    mode: Mode,
    ranges: Vec<FrameRange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Keep,
    Remove,
    Split,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameRange {
    from_frame: u32,
    duration_frames: u32,
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let request = Self::deserialize(args).map_err(|e| e.to_string())?;
        if !(1..=MAX_EDITS).contains(&request.ranges.len()) {
            return Err(format!("Provide 1 to {MAX_EDITS} ranges"));
        }
        Ok(request)
    }

    /// Original frame intervals in output order, including explicit splits.
    fn windows(&self, frames: u64) -> Result<Vec<Range<u64>>, String> {
        let mut ranges = Vec::new();
        for (i, range) in self.ranges.iter().enumerate() {
            let from = u64::from(range.from_frame);
            let end = from + u64::from(range.duration_frames);
            if end <= from || end > frames {
                return Err(format!(
                    "ranges[{i}]: expected a nonempty range within main_duration_frames ({frames})"
                ));
            }
            ranges.push(from..end);
        }
        match self.mode {
            Mode::Keep => Ok(ranges),
            Mode::Remove => {
                ranges.sort_by_key(|r| r.start);
                let mut kept = Vec::new();
                let mut at = 0;
                for range in ranges {
                    if at < range.start {
                        kept.push(at..range.start);
                    }
                    at = at.max(range.end);
                }
                if at < frames {
                    kept.push(at..frames);
                }
                if kept.is_empty() {
                    return Err("Cannot remove the whole main track".into());
                }
                Ok(kept)
            }
            Mode::Split => {
                let mut edges = vec![0, frames];
                for range in ranges {
                    edges.extend([range.start, range.end]);
                }
                edges.sort_unstable();
                edges.dedup();
                Ok(edges.windows(2).map(|e| e[0]..e[1]).collect())
            }
        }
    }
}

struct Piece<'a> {
    original: &'a TimelineClip,
    clip: TimelineClip,
}

/// A continuous stretch of the original project, in original project seconds.
struct Run<'a> {
    start: f64,
    end: f64,
    pieces: Vec<Piece<'a>>,
}

struct Plan<'a> {
    runs: Vec<Run<'a>>,
    spans: HashMap<&'a String, (f64, f64, f64)>,
}

impl<'a> Plan<'a> {
    fn new(c: &'a Composition, request: &Request) -> Result<Self, String> {
        let timeline = &c.timeline;
        changes::check_ids(timeline)?;
        let placed = timeline.placed();
        let duration = timeline.main_duration();
        let frames = c.frame(duration);
        let windows = request.windows(frames)?;
        // Selecting a clip by its reported edges must retain its exact source
        // times, not trim its head or add a sliver of the next fractional clip.
        let mut edges = HashMap::from([(frames, duration)]);
        for p in &placed {
            if p.clip.start < 0.0 || edges.insert(c.frame(p.offset), p.offset).is_some() {
                return Err(format!("Invalid or sub-frame clip {}", p.clip.id));
            }
        }
        let time = |frame| edges.get(&frame).copied().unwrap_or(frame as f64 / c.fps);
        let mut runs: Vec<Run> = Vec::new();
        let mut used = HashSet::new();
        let mut count = 0;
        for window in windows {
            let start = time(window.start);
            let end = time(window.end);
            if runs.last().is_none_or(|run| run.end != start) {
                runs.push(Run {
                    start,
                    end,
                    pieces: Vec::new(),
                });
            }
            let run = runs.last_mut().unwrap();
            run.end = end;
            for p in &placed {
                let out = p.offset + p.clip.duration();
                if out <= start || p.offset >= end {
                    continue;
                }
                count += 1;
                if count > MAX_CLIPS {
                    return Err(format!("A cut can produce at most {MAX_CLIPS} clips"));
                }
                let mut clip = p.clip.clone();
                if !used.insert(&p.clip.id) {
                    clip.id = new_id();
                }
                if end < out {
                    clip.end = p.clip.start + (end - p.offset);
                }
                if start > p.offset {
                    clip.start = p.clip.start + (start - p.offset);
                }
                if clip.duration() + EPSILON < 0.1 {
                    return Err(format!(
                        "Cut leaves less than 0.1s of clip {}; adjust the range edges",
                        p.clip.id
                    ));
                }
                run.pieces.push(Piece {
                    original: p.clip,
                    clip,
                });
            }
        }
        let spans = visible_spans(timeline);
        // Sound and overlays can continue over black. Keep that tail once,
        // after the final frame, never over the next replay or a different shot.
        let last = runs.last_mut().ok_or("No main-track frames to keep")?;
        if last.end == duration {
            last.end = f64::INFINITY;
        } else if spans.values().any(|&(_, end, _)| end > duration + EPSILON) {
            return Err("Items extend past the main track; keep the original end last or trim those items first".into());
        }
        Ok(Self { runs, spans })
    }

    /// Only discontinuities can sever a sentence. Adjacent ranges and pure
    /// splits share a run so a cue may safely span their internal boundaries.
    fn guard_dialogue(&self, c: &Composition) -> Result<(), String> {
        let clips: HashMap<_, _> = c
            .timeline
            .placed()
            .into_iter()
            .map(|p| (&p.clip.id, p))
            .collect();
        for cue in &c.timeline.subtitles {
            let Some(p) = clips.get(&cue.clip_id) else {
                continue;
            };
            if cue.text.trim().is_empty() {
                continue;
            }
            let start = c.frame(p.offset + cue.start.max(p.clip.start) - p.clip.start);
            let end = c.frame(p.offset + cue.end.min(p.clip.end) - p.clip.start);
            if start >= end {
                continue;
            }
            for run in &self.runs {
                let (from, to) = (c.frame(run.start), c.frame(run.end));
                for frame in [from, to] {
                    if start < frame && frame < end {
                        return Err(format!("Frame {frame} cuts through cue {} [{start},{end}). Keep the whole line or remove it whole; preview again.",cue.id));
                    }
                }
            }
        }
        Ok(())
    }

    fn pieces(&self) -> impl Iterator<Item = &Piece<'a>> {
        self.runs.iter().flat_map(|run| &run.pieces)
    }

    // A previously hidden item cannot be assigned by project time. Leave it
    // hidden on the nearest surviving edge of the same original clip.
    fn hidden(&self, id: &str, clip_id: &str, at: f64) -> Result<&TimelineClip, String> {
        let distance = |clip: &TimelineClip| (at - at.clamp(clip.start, clip.end)).abs();
        self.pieces()
            .filter(|piece| piece.original.id == clip_id)
            .map(|piece| &piece.clip)
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .ok_or_else(|| format!("Cut would orphan hidden item {id}; keep part of clip {clip_id} or remove the item explicitly"))
    }

    fn parts(&self, id: &String, clip_id: &str, at: f64) -> Result<Vec<Part<'_>>, String> {
        let Some(&(start, end, skip)) = self.spans.get(id) else {
            return Ok(vec![Part {
                clip: self.hidden(id, clip_id, at)?,
                head: 0.0,
                tail: 0.0,
                skip: 0.0,
            }]);
        };
        let mut parts = Vec::new();
        for run in &self.runs {
            if end.min(run.end) - start.max(run.start) <= EPSILON {
                continue;
            }
            let head = (run.start - start).max(0.0);
            let tail = (end - run.end).max(0.0);
            let clip = if head > EPSILON {
                // A cut through a playing item: its anchor might not even be
                // retained. The visible remainder starts on this run's first clip.
                &run.pieces[0].clip
            } else {
                run.pieces
                    .iter()
                    .find(|p| p.original.id == clip_id && at < p.clip.end)
                    .map(|p| &p.clip)
                    .ok_or_else(|| format!("Cannot re-anchor item {id}"))?
            };
            parts.push(Part {
                clip,
                head,
                tail,
                skip,
            });
        }
        Ok(parts)
    }

    fn apply(self, original: &Timeline) -> Result<Timeline, String> {
        let mut next = original.clone();
        let mut count = 0;
        let mut reserve = || {
            count += 1;
            if count > MAX_ITEMS {
                return Err(format!("A cut can produce at most {MAX_ITEMS} timed items"));
            }
            Ok(())
        };
        let clips: HashMap<_, _> = original.clips.iter().map(|clip| (&clip.id, clip)).collect();
        next.subtitles.clear();
        for cue in &original.subtitles {
            let clip = clips.get(&cue.clip_id).ok_or("Missing subtitle anchor")?;
            if cue.end <= clip.start || cue.start >= clip.end {
                reserve()?;
                let mut hidden = cue.clone();
                hidden.clip_id = self.hidden(&cue.id, &cue.clip_id, cue.start)?.id.clone();
                next.subtitles.push(hidden);
                continue;
            }
            // Preserve full material timestamps like the editor's splitClip.
            // subtitle_span clips a crossing cue to each piece at playback.
            let anchors = self.pieces().filter(|p| {
                p.original.id == cue.clip_id && cue.start < p.clip.end && cue.end > p.clip.start
            });
            for (i, piece) in anchors.enumerate() {
                reserve()?;
                let mut copy = cue.clone();
                if i > 0 {
                    copy.id = new_id();
                }
                copy.clip_id.clone_from(&piece.clip.id);
                next.subtitles.push(copy);
            }
        }
        let mut element_id = changes::next_element_id(original).ok();
        for track in &mut next.tracks {
            for item in std::mem::take(&mut track.items) {
                let parts = self.parts(&item.id, &item.clip_id, item.start)?;
                for (i, part) in parts.iter().enumerate() {
                    reserve()?;
                    let mut copy = item.clone();
                    if i > 0 {
                        copy.id = new_id();
                        if let OverlayContent::Text { element }
                        | OverlayContent::Sticker { element } = &mut copy.content
                        {
                            let id = element_id.ok_or("No free element id")?;
                            let object = element.as_object_mut().ok_or("Invalid editor element")?;
                            object.insert("id".into(), json!(id));
                            element_id = id.checked_add(1);
                        }
                    }
                    let advance =
                        part.anchor(&mut copy.clip_id, &mut copy.start, &mut copy.duration);
                    if let OverlayContent::Video(video) = &mut copy.content {
                        video.source_start += advance;
                    }
                    track.items.push(copy);
                }
            }
        }
        for track in &mut next.audio_tracks {
            for item in std::mem::take(&mut track.items) {
                let parts = self.parts(&item.id, &item.clip_id, item.start)?;
                for (i, part) in parts.iter().enumerate() {
                    reserve()?;
                    let mut copy = item.clone();
                    part.trim_fades(&mut copy)?;
                    if i > 0 {
                        copy.id = new_id();
                    }
                    copy.source_start +=
                        part.anchor(&mut copy.clip_id, &mut copy.start, &mut copy.duration);
                    track.items.push(copy);
                }
            }
        }
        next.tracks.retain(|t| !t.items.is_empty());
        next.audio_tracks.retain(|t| !t.items.is_empty());
        next.clips = self
            .runs
            .into_iter()
            .flat_map(|run| run.pieces)
            .map(|p| p.clip)
            .collect();
        changes::check_ids(&next)?;
        changes::check_tracks(&next)?;
        Ok(next)
    }
}

struct Part<'a> {
    clip: &'a TimelineClip,
    head: f64,
    tail: f64,
    skip: f64,
}

impl Part<'_> {
    /// Only bake in a previous hidden head when changing the source in-point.
    fn anchor(&self, id: &mut String, start: &mut f64, duration: &mut f64) -> f64 {
        id.clone_from(&self.clip.id);
        let advance = if self.head > EPSILON {
            *start = self.clip.start;
            self.skip + self.head
        } else {
            0.0
        };
        *duration -= advance + self.tail;
        advance
    }

    /// Fades run over audible time. Keep a fade on its original edge; an
    /// interior cut through a ramp cannot be represented by a new full fade.
    fn trim_fades(&self, item: &mut AudioItem) -> Result<(), String> {
        if self.head <= EPSILON && self.tail <= EPSILON {
            return Ok(());
        }
        let remaining = item.duration - self.skip - self.head - self.tail;
        let inside_fade = (self.head > EPSILON && self.head + EPSILON < item.fade_in)
            || (self.tail > EPSILON && self.tail + EPSILON < item.fade_out);
        if self.head > EPSILON {
            item.fade_in = 0.0;
        }
        if self.tail > EPSILON {
            item.fade_out = 0.0;
        }
        if inside_fade || item.fade_in + item.fade_out > remaining + EPSILON {
            return Err(format!("Cut crosses an audio fade on item {}", item.id));
        }
        Ok(())
    }
}

fn apply(c: &mut Composition, request: &Request, guard_dialogue: bool) -> Result<(), String> {
    if request.revision != revision(c.id, &c.saved, c.fps) {
        return Err(STALE.into());
    }
    let plan = Plan::new(c, request)?;
    if guard_dialogue {
        plan.guard_dialogue(c)?;
    }
    let next = plan.apply(&c.timeline)?;
    if guard_dialogue && c.timeline.has_visible_subtitles() && !next.has_visible_subtitles() {
        return Err("The cut discards all visible subtitles. Recheck the selected ranges.".into());
    }
    // A removed clip could have set the render fps. Recompute only AFTER
    // applying all ranges, and never include overlay or audio materials.
    let fps = project_frame_rate(
        next.clips
            .iter()
            .map(|p| c.sources.materials[&p.material_id].fps),
        next.danmu,
    );
    if !fps.is_finite() || fps <= 0.0 {
        return Err("Invalid resulting project frame rate".into());
    }
    c.timeline = next;
    c.fps = fps;
    Ok(())
}

pub(in crate::mcp) async fn cut(
    state: &State,
    args: &Value,
    guard_dialogue: bool,
) -> Result<(Value, Option<ProjectPreview>), String> {
    let request = Request::parse(args)?;
    let dry_run = request.dry_run.unwrap_or(true);
    let _operation = crate::material::output_operation().await;
    let mut composition = Composition::load(state, request.id).await?;
    apply(&mut composition, &request, guard_dialogue)?;
    let (mut view, preview) = finish_edit(state, composition, dry_run, None).await?;
    if dry_run {
        // Preview shows the new fps, but approval must address the old snapshot.
        view["revision"] = json!(request.revision);
    }
    Ok((view, preview))
}
