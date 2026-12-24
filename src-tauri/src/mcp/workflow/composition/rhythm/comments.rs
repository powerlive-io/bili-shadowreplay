use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use recorder::danmu::DanmuEntry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::{Composition, Edit, Item, EPSILON};
use super::{Highlight, Material, Position, MAX_CLIPS, MAX_HIGHLIGHTS};
use crate::project::{OverlayContent, PlacedClip};

pub(super) const UNKNOWN: &str =
    "Unknown or changed comment_id; select comments from analyze_material_rhythm again";
const UNMAPPED: &str =
    "Aligned time is outside retained footage or across a replay/material change; recheck sync or omit the comment";
const MIN_SECONDS: f64 = 2.;
const CHARS_PER_SECOND: f64 = 8.;
const LINE_CHARS: usize = 14;
const FONT_SIZE: u32 = 56;
const LABEL: &str = "弹幕：";

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Evidence {
    VisibleChat,
    Response,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    clip_id: String,
    reference_comment_id: String,
    evidence: Evidence,
    observed_material_seconds: Option<f64>,
    observed_project_frame: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<Observation>")]
pub(super) struct Sync(Vec<Observation>);

impl Sync {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl TryFrom<Vec<Observation>> for Sync {
    type Error = String;

    fn try_from(value: Vec<Observation>) -> Result<Self, Self::Error> {
        if !(1..=MAX_CLIPS).contains(&value.len()) {
            return Err(format!(
                "Provide 1–{MAX_CLIPS} sync observations or omit sync"
            ));
        }
        Ok(Self(value))
    }
}

#[derive(Serialize)]
pub(super) struct Calibration<'a> {
    clip_id: &'a str,
    material_id: i64,
    reference_comment_id: &'a str,
    reference_material_seconds: f64,
    observed_material_seconds: f64,
    observed_project_frame: u64,
    offset_seconds: f64,
    evidence: Evidence,
    #[serde(skip)]
    row: usize,
}

pub(super) struct Clock<'a> {
    c: &'a Composition,
    placed: Vec<PlacedClip<'a>>,
    pub(super) sync: Vec<Calibration<'a>>,
}

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum TimingStatus {
    Unverified,
    ObservedChat,
    Estimated,
    Response,
}

#[derive(Serialize)]
struct Timing<'a> {
    material_id: i64,
    material_seconds: f64,
    aligned_material_seconds: f64,
    timing_status: TimingStatus,
    target_clip_id: &'a str,
    from_frame: u64,
    available_frames: u64,
    fits_min_duration: bool,
}

#[derive(Serialize)]
pub(super) struct Comment<'a> {
    comment_id: String,
    clip_id: &'a str,
    #[serde(flatten)]
    timing: Timing<'a>,
    probe_material_seconds: Vec<f64>,
    #[serde(rename = "type")]
    kind: &'a str,
    text: &'a str,
    nearby_comments: usize,
}

pub(super) fn rank(comments: &mut Vec<Comment<'_>>, limit: usize) {
    comments.sort_by_key(|row| (Reverse(row.nearby_comments), row.timing.from_frame));
    // Don't let a spam burst or replay fill the project-wide shortlist.
    // Keep independent recordings available for separate calibration.
    let mut seen = HashSet::new();
    comments.retain(|row| seen.insert((row.timing.material_id, quote_key(row.text))));
    comments.truncate(limit);
}

// Material sidecars have no native message IDs. Bind the row to the exact
// clip occurrence, saved revision, timestamp, event type and text. Reopening
// a replaced sidecar must never silently select a different message.
fn comment_id(revision: &str, index: usize, row: usize, entry: &DanmuEntry) -> String {
    let key = format!("{index}:{row}");
    let hash = Sha256::new()
        .chain_update(revision)
        .chain_update(&key)
        .chain_update(entry.ts.to_le_bytes())
        .chain_update(&entry.event_type)
        .chain_update(&entry.content)
        .finalize();
    format!("{key}:{}", &format!("{hash:x}")[..24])
}

// Text overlays can normally extend across cuts. Use the last *complete*
// frame boundary here, not the ceil used for the next clip's first frame.
fn end_frame(c: &Composition, p: &PlacedClip<'_>) -> u64 {
    ((p.offset + p.clip.duration()) * c.fps + EPSILON).floor() as u64
}

fn eligible(p: &PlacedClip<'_>, entry: &DanmuEntry) -> bool {
    let seconds = entry.ts as f64 / 1000.0;
    let text = &entry.content;
    matches!(entry.event_type.as_str(), "danmu" | "super_chat")
        && (p.clip.start..p.clip.end).contains(&seconds)
        && text.len() <= 72 * 4
        && !text.trim().is_empty()
        && text.chars().count() <= 72
        && !text.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn parse_id(id: &str) -> Result<(usize, usize), String> {
    let mut fields = id.split(':');
    let index = fields.next().ok_or(UNKNOWN)?.parse().map_err(|_| UNKNOWN)?;
    let row = fields.next().ok_or(UNKNOWN)?.parse().map_err(|_| UNKNOWN)?;
    let digest = fields.next().ok_or(UNKNOWN)?;
    if id.len() > 64
        || digest.len() != 24
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        || fields.next().is_some()
    {
        return Err(UNKNOWN.into());
    }
    Ok((index, row))
}

pub(super) fn selection(ids: &[String]) -> Result<Vec<(usize, usize)>, String> {
    if !(1..=MAX_HIGHLIGHTS).contains(&ids.len()) {
        return Err(format!("Select 1 to {MAX_HIGHLIGHTS} comments"));
    }
    let mut seen = HashSet::new();
    ids.iter()
        .map(|id| {
            if !seen.insert(id) {
                return Err("Select unique comment_ids from analyze_material_rhythm".into());
            }
            parse_id(id)
        })
        .collect()
}

impl<'a> Clock<'a> {
    pub(super) fn new(
        c: &'a Composition,
        revision: &str,
        sync: &'a Sync,
        selected: &HashSet<usize>,
        sources: &HashMap<i64, Material>,
    ) -> Result<Self, String> {
        let mut clock = Self {
            c,
            placed: c.timeline.placed(),
            sync: Vec::new(),
        };
        for obs in &sync.0 {
            let (index, row) = parse_id(&obs.reference_comment_id)?;
            let entry = clock.check(sources, revision, &obs.reference_comment_id, index, row)?;
            let clip = clock.placed[index].clip;
            if !selected.contains(&index)
                || obs.clip_id != clip.id
                || clock.sync.iter().any(|s| s.clip_id == clip.id)
            {
                return Err(
                    "Cite one reference per selected source clip, with matching clip_id".into(),
                );
            }
            let observed = match (obs.observed_material_seconds, obs.observed_project_frame) {
                (Some(seconds), None) => seconds,
                (None, Some(frame)) => {
                    let frame = u64::from(frame);
                    let p = clock
                        .placed
                        .iter()
                        .find(|p| {
                            (c.frame(p.offset)..c.frame(p.offset + p.clip.duration()))
                                .contains(&frame)
                        })
                        .ok_or(UNMAPPED)?;
                    // Inverse of the main-track sample used by preview_project_frames.
                    p.clip.start + (frame as f64 / c.fps - p.offset).max(0.)
                }
                _ => {
                    return Err(
                        "Cite exactly one observed_material_seconds or observed_project_frame"
                            .into(),
                    )
                }
            };
            let reference = entry.ts as f64 / 1000.;
            let offset = observed - reference;
            if !offset.is_finite() || offset.abs() > 30. + EPSILON {
                return Err(
                    "Observed time must be within ±30s of the reference in material time".into(),
                );
            }
            let (target, frame) = clock.project(index, observed).ok_or(UNMAPPED)?;
            if obs
                .observed_project_frame
                .is_some_and(|f| u64::from(f) != frame)
            {
                return Err(UNMAPPED.into());
            }
            if obs.evidence == Evidence::Response
                && !c.timeline.subtitles.iter().any(|cue| {
                    cue.clip_id == target.clip.id
                        && !cue.text.trim().is_empty()
                        && c.timeline.subtitle_span(cue).is_some_and(|(start, end)| {
                            let time = frame as f64 / c.fps;
                            c.frame(start) < c.frame(end)
                                && (start - 0.3..=end + 0.3).contains(&time)
                        })
                })
            {
                return Err(
                    "A response needs a visible saved subtitle on the target clip within 0.3s"
                        .into(),
                );
            }
            clock.sync.push(Calibration {
                clip_id: &clip.id,
                material_id: clip.material_id,
                reference_comment_id: &obs.reference_comment_id,
                reference_material_seconds: reference,
                observed_material_seconds: observed,
                observed_project_frame: frame,
                offset_seconds: offset,
                evidence: obs.evidence,
                row,
            });
        }
        Ok(clock)
    }

    fn check<'s>(
        &self,
        sources: &'s HashMap<i64, Material>,
        revision: &str,
        id: &str,
        index: usize,
        row: usize,
    ) -> Result<&'s DanmuEntry, String> {
        let p = self.placed.get(index).ok_or(UNKNOWN)?;
        let entry = sources
            .get(&p.clip.material_id)
            .and_then(|source| source.rows.get(row))
            .filter(|entry| eligible(p, entry))
            .ok_or(UNKNOWN)?;
        if id != comment_id(revision, index, row, entry) {
            return Err(UNKNOWN.into());
        }
        Ok(entry)
    }

    // Follow only the same forward-running occurrence of this recording.
    // A jump can skip source time; it cannot make a timestamp in the removed
    // gap visible. A replay is a distinct occurrence even for the same file.
    fn project(&self, mut index: usize, seconds: f64) -> Option<(&PlacedClip<'a>, u64)> {
        let source = self.placed[index].clip.material_id;
        if !(0.0..self.c.sources.materials.get(&source)?.duration).contains(&seconds) {
            return None;
        }
        let backwards = seconds < self.placed[index].clip.start;
        loop {
            let p = &self.placed[index];
            if (p.clip.start..p.clip.end).contains(&seconds) {
                let at = self.c.frame(p.offset + (seconds - p.clip.start));
                return (at < self.c.frame(p.offset + p.clip.duration())).then_some((p, at));
            }
            index = if backwards {
                index.checked_sub(1)?
            } else {
                index + 1
            };
            let next = self.placed.get(index)?.clip;
            let (left, right) = if backwards {
                (next, p.clip)
            } else {
                (p.clip, next)
            };
            if next.material_id != source
                || left.end > right.start + EPSILON
                || (left.end..right.start).contains(&seconds)
            {
                return None;
            }
        }
    }

    fn timing(&self, index: usize, row: usize, entry: &DanmuEntry) -> Option<Timing<'a>> {
        let clip = self.placed[index].clip;
        let raw = entry.ts as f64 / 1000.;
        let (aligned, status) = match self.sync.iter().find(|s| s.clip_id == clip.id) {
            Some(s) if s.row == row => (
                s.observed_material_seconds,
                match s.evidence {
                    Evidence::VisibleChat => TimingStatus::ObservedChat,
                    Evidence::Response => TimingStatus::Response,
                },
            ),
            Some(s) if s.evidence == Evidence::VisibleChat => {
                (raw + s.offset_seconds, TimingStatus::Estimated)
            }
            _ => (raw, TimingStatus::Unverified),
        };
        let (target, from_frame) = self.project(index, aligned)?;
        let available_frames = end_frame(self.c, target).saturating_sub(from_frame);
        Some(Timing {
            material_id: clip.material_id,
            material_seconds: raw,
            aligned_material_seconds: aligned,
            timing_status: status,
            target_clip_id: &target.clip.id,
            from_frame,
            available_frames,
            fits_min_duration: available_frames >= self.c.frame(MIN_SECONDS),
        })
    }

    pub(super) fn suggest(
        &self,
        revision: &str,
        index: usize,
        rows: &'a [DanmuEntry],
        limit: usize,
    ) -> (Vec<Comment<'a>>, usize) {
        let p = &self.placed[index];
        let mut unmapped = 0;
        let mut timed = Vec::new();
        for (row, entry) in rows.iter().enumerate().filter(|(_, e)| eligible(p, e)) {
            if let Some(t) = self.timing(index, row, entry) {
                timed.push((t.target_clip_id, t.from_frame, row));
            } else {
                unmapped += 1;
            }
        }
        timed.sort_unstable();
        // Count all eligible reactions in the same shot before deduplicating
        // display candidates. Spam should not fill the entire shortlist.
        let radius = self.c.frame(2.);
        let mut ranked: Vec<_> = timed
            .iter()
            .map(|&(target, frame, row)| {
                let first = timed.partition_point(|&(id, f, _)| {
                    (id, f) < (target, frame.saturating_sub(radius))
                });
                let end = timed.partition_point(|&(id, f, _)| (id, f) <= (target, frame + radius));
                (Reverse(end - first - 1), frame, row)
            })
            .collect();
        ranked.sort_unstable();
        let mut seen = HashSet::new();
        let comments = ranked
            .into_iter()
            .filter(|&(_, _, row)| seen.insert(quote_key(&rows[row].content)))
            .take(limit)
            .map(|(Reverse(nearby_comments), _, row)| {
                let entry = &rows[row];
                let timing = self
                    .timing(index, row, entry)
                    .expect("ranked mapped comment");
                let duration = self.c.sources.materials[&timing.material_id].duration;
                let probe_material_seconds = [-4., 0., 4., 8., 12., 16.]
                    .into_iter()
                    .map(|delta| timing.material_seconds + delta)
                    .filter(|t| (0.0..duration).contains(t))
                    .collect();
                Comment {
                    comment_id: comment_id(revision, index, row, entry),
                    clip_id: &p.clip.id,
                    timing,
                    probe_material_seconds,
                    kind: &entry.event_type,
                    text: &entry.content,
                    nearby_comments,
                }
            })
            .collect();
        (comments, unmapped)
    }
}

// Bilibili may cut off the last copy at the comment length limit. Count only
// complete copies and indicate any partial tail with an ellipsis.
fn unit(chars: &[char]) -> usize {
    (1..=chars.len() / 2)
        .find(|&n| {
            (chars.len().is_multiple_of(n) || chars.len() / n >= 3)
                && chars[n..] == chars[..chars.len() - n]
        })
        .unwrap_or(chars.len())
}

fn quote_key(text: &str) -> String {
    let chars: Vec<_> = text.chars().filter(|c| !c.is_whitespace()).collect();
    chars[..unit(&chars)].iter().collect()
}

fn display_key(text: &str) -> String {
    let quote = text.strip_prefix(LABEL).unwrap_or(text);
    let unit = quote
        .rsplit_once(" ×")
        .filter(|(_, count)| {
            count
                .trim_end_matches('…')
                .parse::<usize>()
                .is_ok_and(|n| n > 1)
        })
        .map_or(quote, |(prefix, _)| prefix);
    quote_key(unit)
}

fn quote(text: &str, seconds: f64) -> Result<String, String> {
    let budget = ((seconds * CHARS_PER_SECOND + EPSILON).floor() as usize).min(2 * LINE_CHARS)
        - LABEL.chars().count();
    let mut chars: Vec<_> = text.trim().chars().collect();
    let n = unit(&chars);
    if n < chars.len() {
        let compressed = format!(
            "{} ×{}{}",
            chars[..n].iter().collect::<String>(),
            chars.len() / n,
            if chars.len().is_multiple_of(n) {
                ""
            } else {
                "…"
            }
        );
        if compressed.chars().count() < chars.len() && compressed.chars().count() <= budget {
            chars = compressed.chars().collect();
        }
    }
    // Prefer a shorter excerpt over cutting inside a combining sequence,
    // variation selector or joined emoji. Never split the label itself.
    let boundary = |c: char| {
        c.is_ascii()
            || matches!(c, '\u{3000}'..='\u{303f}' | '\u{3400}'..='\u{9fff}' | '\u{ff01}'..='\u{ff60}')
    };
    if chars.len() > budget {
        let end = (1..budget)
            .rev()
            .find(|&i| boundary(chars[i]))
            .ok_or("Cannot safely excerpt this comment; omit it")?;
        chars.truncate(end);
        chars.push('…');
    }
    let mut lines: Vec<_> = LABEL.chars().chain(chars).collect();
    if lines.len() > LINE_CHARS {
        let split = ((lines.len() - LINE_CHARS).max(4)..=LINE_CHARS)
            .filter(|&i| boundary(lines[i]))
            .min_by_key(|&i| {
                (
                    lines[i - 1].is_ascii_alphanumeric() && lines[i].is_ascii_alphanumeric(),
                    i.abs_diff(lines.len() / 2),
                )
            })
            .ok_or("Cannot safely wrap this comment; omit it")?;
        lines.insert(split, '\n');
    }
    Ok(lines.into_iter().collect())
}

// Conservative editor-space boxes, including outline/background padding.
// Overlay centers scale independently; dimensions use the smaller axis.
struct Bounds {
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
}

impl Bounds {
    fn new(x: f64, y: f64, w: f64, h: f64, rotation: f64) -> Self {
        let (sin, cos) = rotation.to_radians().sin_cos();
        Self {
            x,
            y,
            dx: (cos.abs() * w + sin.abs() * h) / 2.,
            dy: (sin.abs() * w + cos.abs() * h) / 2.,
        }
    }

    fn text(x: f64, y: f64, text: &str, size: f64, rotation: f64) -> Self {
        let len = text
            .split('\n')
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0);
        let width = (len as f64 * 1.15 + 1.5) * size;
        let height = (text.split('\n').count() as f64 * 1.25 + 0.9) * size;
        Self::new(x, y, width, height, rotation)
    }

    fn safe(&self) -> bool {
        self.x - self.dx >= 72.
            && self.x + self.dx <= 1280.
            && self.y - self.dy >= 72.
            && self.y + self.dy <= 700.
    }

    fn overlaps(&self, other: &Self) -> bool {
        (self.x - other.x).abs() < self.dx + other.dx
            && (self.y - other.y).abs() < self.dy + other.dy
    }

    fn overlay(c: &Composition, content: &OverlayContent) -> Option<Self> {
        let canvas = || Self::new(960., 540., 1920., 1080., 0.);
        match content {
            OverlayContent::Text { element } | OverlayContent::Sticker { element } => {
                let (Some(x), Some(y)) = (element["x"].as_f64(), element["y"].as_f64()) else {
                    return Some(canvas());
                };
                let rotation = element["rotation"].as_f64().unwrap_or_default();
                Some(if element["card"].is_object() {
                    let size = element["fontSize"].as_f64().unwrap_or(64.);
                    Self::new(x, y, 14. * size, 3.2 * size, rotation)
                } else if let OverlayContent::Text { .. } = content {
                    Self::text(
                        x,
                        y,
                        element["content"].as_str().unwrap_or(""),
                        element["fontSize"].as_f64().unwrap_or(120.),
                        rotation,
                    )
                } else {
                    let size = element["size"].as_f64().unwrap_or(280.);
                    Self::new(x, y, size, size, rotation)
                })
            }
            OverlayContent::Video(video) => {
                if video.opacity == 0. {
                    return None;
                }
                let e = &video.element;
                // Non-main-track sources may not have been probed yet.
                let Some(media) = c.sources.materials.get(&video.material_id) else {
                    return Some(if e.rotation == 0. {
                        Self::new(e.x, 540., e.width, 1080., 0.)
                    } else {
                        canvas()
                    });
                };
                let (w, h) = media.dimensions;
                Some(Self::new(
                    e.x,
                    e.y,
                    e.width,
                    e.width * f64::from(h) / f64::from(w),
                    e.rotation,
                ))
            }
        }
    }
}

struct Layout {
    busy: Vec<(u64, u64, Bounds)>,
    quotes: HashSet<String>,
}

impl Layout {
    fn new(c: &Composition) -> Self {
        let mut busy = Vec::new();
        let mut quotes = HashSet::new();
        for p in c.timeline.placed_overlays() {
            let (start, end) = (c.frame(p.start), c.frame(p.end));
            if start >= end {
                continue;
            }
            if let Some(mut bounds) = Bounds::overlay(c, &p.overlay.content) {
                // Reserve the entire entrance/exit envelope, not just the
                // resting box. A moving accent may otherwise cross the quote.
                if !p.overlay.keyframes.is_empty() {
                    let (dx, dy) = (bounds.dx, bounds.dy);
                    for key in &p.overlay.keyframes {
                        bounds.dx = bounds.dx.max(dx * key.scale + key.dx.abs());
                        bounds.dy = bounds.dy.max(dy * key.scale + key.dy.abs());
                    }
                } else if let Some(motion) =
                    p.overlay.animation.motion(p.start - p.skip, p.end, c.fps)
                {
                    let mut scale = 1.0_f64;
                    let mut travel = 0.0_f64;
                    for frame in motion.first..=motion.first + motion.enter {
                        let pose = motion.pose(frame);
                        scale = scale.max(pose.scale);
                        travel = travel.max(pose.dy.abs());
                    }
                    bounds.dx *= scale;
                    bounds.dy = bounds.dy * scale + travel;
                }
                busy.push((start, end, bounds));
            }
            if let OverlayContent::Text { element } = &p.overlay.content {
                if let Some(text) = element["content"].as_str().filter(|s| s.starts_with(LABEL)) {
                    quotes.insert(display_key(text));
                }
            }
        }
        let mut layout = Self { busy, quotes };
        layout.reserve_subtitles(c);
        layout
    }

    // In addition to the bottom safe area, reserve the saved caption band,
    // including wrapped and simultaneously stacked cues. The editor stores
    // style metrics in legacy 384×288 units alongside the canonical ASS row.
    fn reserve_subtitles(&mut self, c: &Composition) {
        let style = c.timeline.subtitle_style.as_ref().unwrap_or(&Value::Null);
        let alignment = style["alignment"].as_u64().unwrap_or(2);
        let margin = style["marginV"].as_f64().unwrap_or(20.) * 3.75;
        let size = style["fontSize"].as_f64().unwrap_or(18.) * 3.75;
        let usable = 384.
            - style["marginL"].as_f64().unwrap_or(20.)
            - style["marginR"].as_f64().unwrap_or(20.);
        let columns = (usable * 5. / (size * 1.15)).max(1.) as usize;
        let mut edges = Vec::new();
        for (start, end, cue) in c.timeline.visible_subtitles() {
            let rows = cue
                .text
                .split('\n')
                .map(|s| s.chars().count().div_ceil(columns).max(1) as i64)
                .sum::<i64>();
            edges.extend([(c.frame(start), rows), (c.frame(end), -rows)]);
        }
        edges.sort_unstable();
        let mut rows = 0;
        for pair in edges.windows(2) {
            let (start, delta) = pair[0];
            let end = pair[1].0;
            rows += delta;
            if start == end || rows == 0 {
                continue;
            }
            let height = (rows as f64 * size * 1.5 + 48.).max(200.);
            let y = match alignment {
                1..=3 => 1080. - margin - height / 2.,
                5..=7 => margin + height / 2.,
                _ => 540.,
            };
            let bounds = if style.get("assStyle").is_some() && style.get("alignment").is_none() {
                // An opaque ASS-only style has no reliable editor coordinates.
                Bounds::new(960., 540., 1920., 1080., 0.)
            } else {
                Bounds::new(960., y, 1920., height, 0.)
            };
            self.busy.push((start, end, bounds));
        }
    }

    fn place(
        &mut self,
        from: u64,
        until: u64,
        text: &str,
        mut position: Position,
    ) -> Result<Position, String> {
        for y in [180., 390., 600.] {
            for x in [670., 400., 940.] {
                let (x, y) = (position.x.unwrap_or(x), position.y.unwrap_or(y));
                let bounds = Bounds::text(
                    x,
                    y,
                    text,
                    f64::from(FONT_SIZE),
                    position.rotation.unwrap_or_default(),
                );
                if bounds.safe()
                    && !self.busy.iter().any(|(start, end, other)| {
                        from < *end && *start < until && bounds.overlaps(other)
                    })
                {
                    self.busy.push((from, until, bounds));
                    position.x = Some(x);
                    position.y = Some(y);
                    return Ok(position);
                }
            }
        }
        Err("No safe highlight space away from captions, side chat and overlays; omit position or select fewer comments".into())
    }
}

pub(super) struct Plan {
    pub(super) edits: Vec<Edit>,
    pub(super) highlights: Vec<Value>,
    pub(super) sync: Value,
}

pub(super) fn plan(
    c: &Composition,
    args: &Highlight,
    selected: &[(usize, usize)],
    sources: &HashMap<i64, Material>,
) -> Result<Plan, String> {
    let indices = selected.iter().map(|&(index, _)| index).collect();
    let clock = Clock::new(c, &args.revision, &args.sync, &indices, sources)?;
    let minimum = c.frame(MIN_SECONDS);
    let maximum = (10. * c.fps + EPSILON).floor() as u64;
    if args
        .duration_frames
        .is_some_and(|n| !(minimum..=maximum).contains(&u64::from(n)))
    {
        return Err("duration_frames must represent 2–10s at project fps".into());
    }
    let mut layout = Layout::new(c);
    let mut selected_quotes = HashSet::new();
    let mut edits = Vec::new();
    let mut highlights = Vec::new();
    for (&(index, row), id) in selected.iter().zip(&args.comment_ids) {
        let entry = clock.check(sources, &args.revision, id, index, row)?;
        let timing = clock.timing(index, row, entry).ok_or(UNMAPPED)?;
        if !clock.sync.is_empty() && timing.timing_status == TimingStatus::Unverified {
            return Err("Provide sync for every selected clip; a response can position only its reference_comment_id".into());
        }
        let from = timing.from_frame;
        let duration = args
            .duration_frames
            .map_or(c.frame(3.).min(timing.available_frames), u64::from);
        if !timing.fits_min_duration || duration > timing.available_frames {
            return Err(format!("Comment {id} needs at least 2s and must fit before the cut; omit it or revise duration_frames"));
        }
        let text = quote(&entry.content, duration as f64 / c.fps)?;
        if !selected_quotes.insert(quote_key(&entry.content))
            || !layout.quotes.insert(display_key(&text))
        {
            return Err("Duplicate viewer quote; choose distinct comments".into());
        }
        let position = layout.place(
            from,
            from + duration,
            &text,
            args.position.clone().unwrap_or_default(),
        )?;
        let mut highlight = json!(timing);
        highlight["comment_id"] = json!(id);
        highlight["clip_id"] = json!(clock.placed[index].clip.id);
        highlight["duration_frames"] = json!(duration);
        highlight["text"] = json!(text);
        highlights.push(highlight);
        let item = Item::Text {
            // Viewer quotes have their own measured placement and styling.
            card: None,
            tracking: None,
            emphasis: None,
            graphic_role: Some("free".into()),
            font_size: Some(FONT_SIZE),
            text: Some(text),
            animation: None,
            keyframes: None,
            bold: None,
            position: Some(position),
            style: args.style.clone(),
        };
        // load() rejects projects whose main track exceeds the edit grid.
        edits.push(Edit::add(from as u32, duration as u32, item));
    }
    Ok(Plan {
        edits,
        highlights,
        sync: json!(clock.sync),
    })
}
