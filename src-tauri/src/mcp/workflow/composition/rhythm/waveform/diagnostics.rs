use serde::Serialize;

use super::{Composition, Meter, PlacedClip, Reading, Stats, EDGE_SAMPLES};
use crate::project::TimelineClip;

const FULL_SCALE: f64 = 32768.0;

fn dbfs(amplitude: f64) -> Option<f64> {
    (amplitude > 0.).then(|| 20. * (amplitude.log10() - FULL_SCALE.log10()))
}

fn tenth(db: f64) -> f64 {
    (db * 10.).round() / 10.
}

#[derive(Serialize)]
pub(super) struct Audio {
    sample_peak_dbfs: [Option<f64>; 2],
    rms_dbfs: [Option<f64>; 2],
    main_peak_dbfs: Option<f64>,
    peak_risk: bool,
    low_headroom: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_volume: Option<f64>,
    #[serde(skip)]
    edges: Option<Edges>,
}

#[derive(Clone, Copy)]
struct Edges {
    head: Option<f64>,
    tail: Option<f64>,
    overall: Option<f64>,
}

impl Edges {
    // A local accent alone doesn't justify a whole-clip edit. Require a
    // sustained difference in the same direction, away from the noise floor.
    fn supports_jump(self, other: Self, delta: f64) -> bool {
        matches!((self.overall, other.overall), (Some(l), Some(r))
            if l.min(r) >= -45. && (r - l) * delta.signum() >= 6.)
    }
}

impl Audio {
    pub(super) fn measure(meter: &Meter, volume: f64) -> Self {
        let [left, right] = meter.all.peaks;
        let peak = f64::from(left.max(right));
        let main_peak = peak * volume;
        // Use unrounded PCM, not dB display values, for the overload test.
        let peak_risk = main_peak > FULL_SCALE;
        // Same review threshold as encoded audio, not the stricter claim
        // that this unencoded main-track placement would exceed full scale.
        let low_headroom = main_peak >= FULL_SCALE * 10_f64.powf(-1. / 20.);
        let rms = |s: &Stats| {
            let [l, r] = s.rms();
            dbfs(l.max(r) * volume)
        };
        Self {
            sample_peak_dbfs: meter.all.peaks.map(|p| dbfs(f64::from(p)).map(tenth)),
            rms_dbfs: meter.all.rms().map(|r| dbfs(r).map(tenth)),
            main_peak_dbfs: dbfs(main_peak).map(tenth),
            peak_risk,
            low_headroom,
            // Leave 1 dB of sample headroom. Never raise a quiet clip.
            suggested_volume: low_headroom
                .then(|| (FULL_SCALE * 0.891 / peak * 1000.).floor() / 1000.),
            edges: (meter.all.frames >= EDGE_SAMPLES).then(|| Edges {
                head: rms(&meter.head),
                tail: rms(&meter.tail),
                overall: rms(&meter.all),
            }),
        }
    }

    fn reduce_jump(&mut self, volume: f64) {
        // Trim ~3 dB once even if both joins flag this clip. A stricter
        // headroom target wins; never stack two relative corrections.
        let target = (volume * 0.708 * 1000.).round() / 1000.;
        self.suggested_volume = Some(target.min(self.suggested_volume.unwrap_or(volume)));
    }
}

#[derive(Serialize)]
pub(in super::super) struct Cut<'a> {
    at_frame: u64,
    before_clip_id: &'a str,
    after_clip_id: &'a str,
    before_rms_dbfs: Option<f64>,
    after_rms_dbfs: Option<f64>,
    issue: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    delta_db: Option<f64>,
}

// Reducing just one piece of a same-gain split would introduce a new jump.
// Share peak protection across a fully measured run; a jump at one outer
// edge alone isn't evidence for changing every piece of the run.
fn protect_splits(c: &Composition, selected: &[(usize, PlacedClip)], readings: &mut [Reading]) {
    let same_run =
        |l: &TimelineClip, r: &TimelineClip| l.volume == r.volume && l.continues_into(r, c.fps);
    let clips = &c.timeline.clips;
    let mut start = 0;
    for run in selected.chunk_by(|a, b| same_run(a.1.clip, b.1.clip)) {
        let group = &mut readings[start..start + run.len()];
        start += run.len();
        let first = run[0].0;
        let last = run[run.len() - 1].0;
        let incomplete = (first > 0 && same_run(&clips[first - 1], &clips[first]))
            || (last + 1 < clips.len() && same_run(&clips[last], &clips[last + 1]))
            || run.iter().any(|(_, p)| p.clip.duration() < 0.1);
        if !incomplete && run.len() == 1 {
            continue;
        }
        let mut target = None;
        if !incomplete
            && group.iter().all(|r| {
                r.2.audio
                    .as_ref()
                    .is_some_and(|a| a.main_peak_dbfs.is_some())
            })
        {
            target = group
                .iter()
                .filter_map(|r| r.2.audio.as_ref())
                .filter(|a| a.low_headroom)
                .filter_map(|a| a.suggested_volume)
                .reduce(f64::min);
        }
        for audio in group.iter_mut().filter_map(|r| r.2.audio.as_mut()) {
            audio.suggested_volume = target;
        }
    }
}

pub(in super::super) fn review_cuts<'a>(
    c: &Composition,
    selected: &[(usize, PlacedClip<'a>)],
    readings: &mut [Reading],
    limit: usize,
) -> Vec<Cut<'a>> {
    let mut cuts = Vec::new();
    for (i, [(a, before), (b, after)]) in selected.array_windows().enumerate() {
        if *b != a + 1 || before.clip.continues_into(after.clip, c.fps) {
            continue;
        }
        // Never bridge an unread, partial, muted, or too-short placement.
        let edges = |i: usize| readings[i].2.audio.as_ref()?.edges;
        let (Some(left), Some(right)) = (edges(i), edges(i + 1)) else {
            continue;
        };
        let (from, to) = (left.tail, right.head);
        // Zero in both channels is evidence of silence, not a huge dB
        // difference. Ignore noise-floor changes and two silent windows.
        let (issue, delta_db) = match (from, to) {
            (None, Some(y)) if y >= -35. => ("silence_before", None),
            (Some(x), None) if x >= -35. => ("silence_after", None),
            (Some(x), Some(y)) if x.min(y) >= -45. && x.max(y) >= -35. && (y - x).abs() >= 9. => {
                if left.supports_jump(right, y - x) {
                    let louder = i + usize::from(y > x);
                    if let Some(audio) = &mut readings[louder].2.audio {
                        audio.reduce_jump(selected[louder].1.clip.volume);
                    }
                }
                ("level_jump", Some(tenth(y - x)))
            }
            _ => continue,
        };
        cuts.push(Cut {
            at_frame: c.frame(after.offset),
            before_clip_id: &before.clip.id,
            after_clip_id: &after.clip.id,
            before_rms_dbfs: from.map(tenth),
            after_rms_dbfs: to.map(tenth),
            issue,
            delta_db,
        });
        if cuts.len() == limit {
            break;
        }
    }
    protect_splits(c, selected, readings);
    cuts
}
