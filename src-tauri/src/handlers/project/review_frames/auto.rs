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
    motion: bool,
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

// A long reaction can be the entire point of a cut, yet have no graphics
// or other events between its first and last frames. Spend only spare
// first-page tiles on the largest remaining gaps. Never sample a black
// audio tail or displace a cut, collision or motion target.
fn pacing_samples(frames: &mut BTreeSet<u64>, main_end: u64, fps: f64) -> Vec<u64> {
    let mut added = Vec::new();
    let threshold = frame_at(8., fps).max(1);
    while frames.len() < PAGE_SIZE && added.len() < 8 {
        let Some((a, b)) = frames
            .range(..main_end)
            .copied()
            .zip(frames.range(..main_end).copied().skip(1))
            .max_by_key(|(a, b)| b - a)
        else {
            break;
        };
        if b - a <= threshold {
            break;
        }
        let frame = a.midpoint(b);
        frames.insert(frame);
        added.push(frame);
    }
    added.sort_unstable();
    added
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
        if left.continues_into(right, fps) {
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
        // The usual onset neighbors show mostly transparent pixels. Include
        // the fully visible pose, even if the title lasts less than 0.5 s.
        if let Some(component) = p.overlay.motion_element()? {
            let origin = crate::project::motion_frame(p.start - p.skip, fps);
            for t in [0., 0.5, 1.] {
                let elapsed = component.motion.delay + t * component.motion.seconds;
                let frame = (origin + crate::project::motion_frame(elapsed, fps)).max(0) as u64;
                events.entry(frame.clamp(at, end - 1)).or_default().motion = true;
            }
        } else if !p.overlay.keyframes.is_empty() {
            let origin = crate::project::motion_frame(p.start - p.skip, fps);
            for key in &p.overlay.keyframes {
                let frame = (origin + i64::from(key.frame)).max(0) as u64;
                events.entry(frame.clamp(at, end - 1)).or_default().motion = true;
            }
        } else if let Some(motion) = p.overlay.animation.motion(p.start - p.skip, p.end, fps) {
            let settled = (motion.first + motion.enter).max(0) as u64;
            events.entry(settled.clamp(at, end - 1)).or_default().motion = true;
        }
        if p.overlay
            .frame_effect()?
            .is_some_and(FrameEffect::is_transition)
        {
            let fade = TransitionFade::new(p.start - p.skip, p.end, fps);
            let peak = (fade.end - fade.ramp).max(0) as u64;
            events.entry(peak.clamp(at, end - 1)).or_default().motion = true;
        }
        // The first frame of a push is often indistinguishable from the
        // original picture. Include the peak and the return, even for a
        // sub-second zoom that ends before the usual +0.5s sample.
        if let Some(motion) = p.overlay.video().and_then(|video| video.motion) {
            let origin = crate::project::motion_frame(p.start - p.skip, fps);
            let peak = origin + i64::from(motion.ease_in_frames);
            let last_visible = end - 1;
            let release = last_visible.saturating_sub(u64::from(motion.ease_out_frames));
            for frame in [peak.max(0) as u64, release, last_visible] {
                events
                    .entry(frame.clamp(at, last_visible))
                    .or_default()
                    .motion = true;
            }
        }
    }
    // A style-only trial also needs a representative caption on page one.
    let mut caption = None;
    for (start, end, cue) in timeline.visible_subtitles() {
        let (at, end) = (frame_at(start, fps), frame_at(end, fps));
        if at < end {
            let length = cue.text.chars().count();
            if caption.is_none_or(|(longest, _)| length > longest) {
                caption = Some((length, at + (end - at) / 2));
            }
            if overlays > 0 {
                let event = events.entry(at).or_default();
                event.subtitle_until = event.subtitle_until.max(end);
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
    if let Some((_, frame)) = caption {
        first.frames.insert(frame.min(last));
    }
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
        .filter(|(_, e)| e.cut || e.overlays > 0 || e.overlap || e.motion)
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
    let pacing = if page == 0 {
        pacing_samples(&mut selected.frames, main_end, fps)
    } else {
        Vec::new()
    };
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
                "pacing_frames": pacing,
                "overlays_total": overlays, "overlays_on_page": selected.overlays,
                "overlay_starts": selected.overlay_starts,
                "overlaps_total": overlaps, "overlap_starts": selected.overlap_starts,
                "unsampled_cuts": unsampled_cuts, "subframe_overlays": subframe_overlays
            }
        }),
        warnings,
    })
}
