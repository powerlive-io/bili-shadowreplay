//! Select on the absolute output grid, not in source seconds. The plan is
//! rebuilt from the saved revision on each request; only one page is rendered.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

pub(super) const EDGE: u32 = 320;
pub(super) const TILES: usize = 24;
const PAGE_SIZE: usize = TILES * 4;

#[derive(Default)]
struct Onset {
    cut: bool,
    overlays: usize,
    overlay_until: u64,
    subtitle_until: u64,
    overlap: bool,
}

#[derive(Default)]
struct Page {
    frames: BTreeSet<u64>,
    reactions: BTreeSet<u64>,
    cuts: Vec<u64>,
    overlays: usize,
    overlay_starts: Vec<u64>,
    overlap_starts: Vec<u64>,
}

pub(super) struct Selection {
    pub frames: Vec<u64>,
    pub metadata: Value,
    pub warnings: Vec<&'static str>,
}

pub(super) fn select(
    timeline: &Timeline,
    fps: f64,
    duration: u64,
    page: usize,
) -> Result<Selection, String> {
    let last = duration
        .checked_sub(1)
        .ok_or("Project has no video frames")?;
    let mut events = BTreeMap::<u64, Onset>::new();
    let mut cuts = 0;
    let mut unsampled_cuts = 0;
    for pair in timeline.placed().windows(2) {
        let (left, right) = (pair[0].clip, pair[1].clip);
        // As in composition's editorial checks, a continuous split isn't a cut.
        if left.material_id == right.material_id && (left.end - right.start).abs() <= 0.5 / fps {
            continue;
        }
        cuts += 1;
        let at = frame_at(pair[1].offset, fps);
        if at == frame_at(pair[0].offset, fps)
            || at == frame_at(pair[1].offset + right.duration(), fps)
        {
            unsampled_cuts += 1;
        } else {
            events.entry(at).or_default().cut = true;
        }
    }
    let mut overlays = 0;
    let mut subframe_overlays = 0;
    for p in timeline.placed_overlays() {
        if p.overlay.video().is_some_and(|v| v.opacity == 0.) {
            continue;
        }
        let (at, end) = (frame_at(p.start, fps), frame_at(p.end, fps));
        if at >= end {
            subframe_overlays += 1;
            continue;
        }
        overlays += 1;
        let event = events.entry(at).or_default();
        event.overlays += 1;
        event.overlay_until = event.overlay_until.max(end);
    }
    if overlays > 0 {
        for cue in &timeline.subtitles {
            if let Some((start, end)) = timeline.subtitle_span(cue) {
                let (at, end) = (frame_at(start, fps), frame_at(end, fps));
                if at < end && !cue.text.trim().is_empty() {
                    let event = events.entry(at).or_default();
                    event.subtitle_until = event.subtitle_until.max(end);
                }
            }
        }
    }

    // Every overlap first exists at the later start, including a one-frame
    // intersection or several simultaneous starts. No pairwise layer scan.
    let (mut overlay_end, mut subtitle_end) = (0, 0);
    let mut overlaps = 0;
    for (&at, event) in &mut events {
        subtitle_end = subtitle_end.max(event.subtitle_until);
        event.overlap = if event.overlays > 0 {
            event.overlays > 1 || overlay_end > at || subtitle_end > at
        } else {
            event.subtitle_until > at && overlay_end > at
        };
        overlay_end = overlay_end.max(event.overlay_until);
        overlaps += usize::from(event.overlap);
    }

    let mut first = Page::default();
    let main_end = frame_at(timeline.main_duration(), fps);
    for at in [0, duration / 2, last, main_end.min(last)] {
        first
            .frames
            .extend(at.saturating_sub(1)..=(at + 1).min(last));
    }
    let mut pages = vec![first];
    // Keep each transition's actual adjacent frames together. Include a
    // later reaction sample at cuts; at graphics use remaining capacity
    // rather than pushing other layers or their overlaps onto another page.
    let reaction = (fps * 0.5).round() as u64;
    let mut targets: Vec<_> = events
        .into_iter()
        .filter(|(_, e)| e.cut || e.overlays > 0 || e.overlap)
        .collect();
    targets.sort_unstable_by_key(|(at, e)| (!e.cut, *at));
    for (at, event) in targets {
        let mut window = BTreeSet::from([at]);
        if event.cut || event.overlays > 0 {
            window.extend([at.saturating_sub(1), (at + 1).min(last)]);
        }
        if event.cut {
            window.insert((at + reaction).min(last));
        }
        let current = pages.last().unwrap();
        if current.frames.len() + window.difference(&current.frames).count() > PAGE_SIZE {
            pages.push(Page::default());
        }
        let current = pages.last_mut().unwrap();
        current.frames.extend(window);
        if event.cut {
            current.cuts.push(at);
        }
        if event.overlays > 0 {
            current.overlays += event.overlays;
            current.overlay_starts.push(at);
            current.reactions.insert((at + reaction).min(last));
        }
        if event.overlap {
            current.overlap_starts.push(at);
        }
    }
    let total_pages = pages.len();
    let mut selected = pages
        .into_iter()
        .nth(page)
        .ok_or_else(|| format!("Expected zero-based review page below {total_pages}"))?;
    let next_page = (page + 1 < total_pages).then_some(page + 1);
    let mut warnings = vec![
        "Sampled frames only, not playback or audio. Overlaps are simultaneous layers, not proof of a spatial collision. Not every subtitle is sampled.",
    ];
    for frame in selected.reactions {
        if selected.frames.len() == PAGE_SIZE && !selected.frames.contains(&frame) {
            warnings.push("Some later reaction samples at graphics did not fit; inspect explicit frames for more context.");
            break;
        }
        selected.frames.insert(frame);
    }
    if total_pages > 1 {
        warnings.push("Partial page: review all pages of the same revision. Neighbor frames can repeat between pages.");
    }
    if subframe_overlays + unsampled_cuts > 0 {
        warnings.push("Some overlays or sides of cuts have no output frame at this frame rate.");
    }
    Ok(Selection {
        frames: selected.frames.into_iter().collect(),
        metadata: json!({
            "page":page, "total_pages":total_pages, "next_page":next_page,
            "coverage": {
                "cuts_total": cuts, "cut_frames": selected.cuts,
                "overlays_total": overlays, "overlays_on_page": selected.overlays,
                "overlay_starts": selected.overlay_starts,
                "overlaps_total": overlaps, "overlap_starts": selected.overlap_starts,
                "unsampled_cuts": unsampled_cuts, "subframe_overlays": subframe_overlays
            }
        }),
        warnings,
    })
}
