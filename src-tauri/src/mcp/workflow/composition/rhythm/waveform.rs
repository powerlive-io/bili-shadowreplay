use std::cmp::Reverse;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use ffmpeg_utils::{decode_local_stereo_timeline, AudioDecodeOptions, AudioRange, AudioSink};
use serde::Serialize;

use super::Composition;
use crate::material::PEAKS_PER_SECOND;
use crate::project::PlacedClip;

mod diagnostics;
pub(super) use diagnostics::review_cuts;
#[cfg(test)]
mod tests;

const SAMPLE_RATE: u32 = 16_000;
const WINDOW: usize = PEAKS_PER_SECOND as usize / 5; // 200 ms
const EDGE_SAMPLES: usize = SAMPLE_RATE as usize / 5; // 200 ms on each side
const GUARD_SECONDS: f64 = 0.2;

// Keep 20 ms measurements, not an entire recording. Do not mix channels or
// quantize to the editor's 8-bit display peaks before measuring quiet speech.
struct Bin {
    peak: [u16; 2],
    rms: [f32; 2],
}

#[derive(Default)]
struct Stats {
    peaks: [u16; 2],
    squares: [u64; 2],
    frames: usize,
}

impl Stats {
    fn push(&mut self, pair: &[i16; 2]) {
        for (ch, sample) in pair.iter().enumerate() {
            let amplitude = sample.unsigned_abs();
            self.peaks[ch] = self.peaks[ch].max(amplitude);
            self.squares[ch] += u64::from(amplitude).pow(2);
        }
        self.frames += 1;
    }

    fn rms(&self) -> [f64; 2] {
        self.squares.map(|s| (s as f64 / self.frames as f64).sqrt())
    }
}

#[derive(Default)]
struct Meter {
    bins: Vec<Bin>,
    bin: Stats,
    all: Stats,
    head: Stats,
    tail: Stats,
    limit: usize,
}

impl Meter {
    fn flush_bin(&mut self) {
        if self.bin.frames == 0 {
            return;
        }
        self.bins.push(Bin {
            peak: self.bin.peaks,
            rms: self.bin.rms().map(|rms| rms as f32),
        });
        self.bin = Stats::default();
    }
}

impl AudioSink for Meter {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        // The decoder can emit a whole final frame. Never measure PCM beyond
        // the requested trim, even inside a partly filled 20 ms bin.
        let pairs = samples.as_chunks::<2>().0;
        for pair in pairs.iter().take(self.limit - self.all.frames) {
            if self.all.frames < EDGE_SAMPLES {
                self.head.push(pair);
            }
            if self.all.frames >= self.limit.saturating_sub(EDGE_SAMPLES) {
                self.tail.push(pair);
            }
            self.all.push(pair);
            self.bin.push(pair);
            if self.bin.frames == (SAMPLE_RATE / PEAKS_PER_SECOND) as usize {
                self.flush_bin();
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.flush_bin();
        Ok(())
    }
}

fn dbfs(rms: f32) -> Option<i16> {
    (rms > 0.0).then(|| (20.0 * (rms / 32768.0).log10()).round() as i16)
}

struct Channel {
    floor: f32,
    p90: f32,
    quiet: f32,
    strong: f32,
}

impl Channel {
    fn measure(bins: &[Bin], ch: usize) -> Self {
        let mut levels: Vec<_> = bins.iter().map(|b| b.rms[ch]).collect();
        levels.sort_unstable_by(f32::total_cmp);
        let last = levels.len() - 1;
        let floor = levels[last / 10];
        let p90 = levels[last * 9 / 10];
        // Within ~4 dB of the clip's own P10, at least 12 dB below P90
        // and never above -40 dBFS. A flat nonzero bed is not silence.
        let quiet = (floor * 1.6).min(p90 * 0.25).min(327.68);
        // Ignore a steady noise bed. Use the maximum only if the louder
        // events are too sparse to show up in the upper decile.
        let reference = if p90 > floor * 3.0 { p90 } else { levels[last] };
        let strong = (reference * 0.7).max(floor * 3.0);
        Self {
            floor,
            p90,
            quiet,
            strong,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Level {
    Strong,
    Quiet,
    Other,
}

fn classify(window: &[Bin], channels: &[Channel; 2]) -> Level {
    let mut level = Level::Quiet;
    for bin in window {
        for (ch, channel) in channels.iter().enumerate() {
            if bin.rms[ch] > 0.0 && bin.rms[ch] >= channel.strong {
                return Level::Strong;
            }
            // Even a brief transient in either ear vetoes a quiet window.
            if bin.rms[ch] > channel.quiet || f32::from(bin.peak[ch]) > channel.quiet * 4.0 {
                level = Level::Other;
            }
        }
    }
    level
}

#[derive(Serialize)]
pub(super) struct Evidence {
    subtitle_cues: usize,
    guard_frames: u64,
    #[serde(flatten)]
    levels: Option<Levels>,
    #[serde(flatten)]
    audio: Option<diagnostics::Audio>,
}

type Reading = (&'static str, u64, Evidence);

#[derive(Serialize)]
struct Levels {
    floor_dbfs: [Option<i16>; 2],
    p90_dbfs: [Option<i16>; 2],
    signal: &'static str,
}

#[derive(Serialize)]
struct Review {
    from_frame: u64,
    duration_frames: u64,
    basis: Basis,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Basis {
    BetweenCues,
    AudioOnly,
}

impl Review {
    fn inset(from: u64, end: u64, guard: u64, protected: &[Range<u64>]) -> Self {
        // Leave both edges for breaths/tails even when captions are absent.
        // A gap between cues is still only for review.
        let between = protected.first().is_some_and(|s| s.end <= from)
            && protected.last().is_some_and(|s| s.start >= end);
        Self {
            from_frame: from + guard,
            duration_frames: end - from - 2 * guard,
            basis: if between {
                Basis::BetweenCues
            } else {
                Basis::AudioOnly
            },
        }
    }
}

#[derive(Serialize)]
pub(super) struct Interval<'a> {
    clip_id: &'a str,
    from_frame: u64,
    duration_frames: u64,
    peak_frame: u64,
    peak: u8,
    max_rms_dbfs: [Option<i16>; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<Review>,
}

#[derive(Default)]
pub(super) struct Intervals<'a> {
    pub(super) strong: Vec<Interval<'a>>,
    pub(super) quiet: Vec<Interval<'a>>,
}

fn protected(c: &Composition, p: &PlacedClip, guard: u64) -> Vec<Range<u64>> {
    // Like Timeline::subtitle_span, but use this placement directly. The
    // same material may occur several times with different trims and cues.
    let mut spans: Vec<_> = c
        .timeline
        .subtitles
        .iter()
        .filter(|cue| cue.clip_id == p.clip.id && !cue.text.trim().is_empty())
        .filter_map(|cue| {
            let start = cue.start.max(p.clip.start);
            let end = cue.end.min(p.clip.end);
            (end > start).then(|| {
                c.frame(p.offset + start - p.clip.start)
                    .saturating_sub(guard)
                    ..c.frame(p.offset + end - p.clip.start) + guard
            })
        })
        .collect();
    spans.sort_unstable_by_key(|span| span.start);
    spans
}

impl<'a> Intervals<'a> {
    pub(super) async fn analyze(
        &mut self,
        c: &Composition,
        p: &PlacedClip<'a>,
        video: &Path,
        remaining: &mut f64,
    ) -> Reading {
        let guard_frames = c.frame(GUARD_SECONDS);
        let spans = protected(c, p, guard_frames);
        let mut evidence = Evidence {
            subtitle_cues: spans.len(),
            guard_frames,
            levels: None,
            audio: None,
        };
        if !c.sources.materials[&p.clip.material_id].has_audio {
            return ("no_audio", 0, evidence);
        }
        if p.clip.volume == 0.0 {
            return ("muted", 0, evidence);
        }
        let seconds = p.clip.duration().min(*remaining);
        if seconds <= 0.0 {
            return ("limit", 0, evidence);
        }
        *remaining -= seconds;
        // Never read/write the editor's cache. Bound failed seeks as well as
        // PCM duration; dropping the future interrupts the native worker.
        let decode = decode_local_stereo_timeline(
            video,
            AudioDecodeOptions {
                sample_rate: SAMPLE_RATE,
            },
            AudioRange {
                start: p.clip.start,
                duration: seconds,
            },
            Meter {
                limit: (seconds * f64::from(SAMPLE_RATE)).round() as usize,
                ..Meter::default()
            },
        );
        let timeout = Duration::from_secs_f64(3.0 + seconds / 20.0);
        let Ok(Ok(decoded)) = tokio::time::timeout(timeout, decode).await else {
            return ("unavailable", 0, evidence);
        };
        let meter = decoded.sink;
        if meter.all.frames == 0 {
            return ("unavailable", 0, evidence);
        }
        // Rounding both endpoints to the same video frame doesn't establish
        // coverage of the audio tail. A partial read is only interval evidence.
        let complete = seconds == p.clip.duration() && meter.all.frames == meter.limit;
        let covered = if complete {
            evidence.audio = Some(diagnostics::Audio::measure(&meter, p.clip.volume));
            seconds
        } else {
            seconds.min(meter.all.frames as f64 / f64::from(SAMPLE_RATE))
        };
        evidence.levels = self.collect_bins(c, p, &meter.bins, covered, &spans);
        let end = c.frame(p.offset + covered);
        let status = if complete { "ok" } else { "partial" };
        (status, end - c.frame(p.offset), evidence)
    }

    fn collect_bins(
        &mut self,
        c: &Composition,
        p: &PlacedClip<'a>,
        bins: &[Bin],
        seconds: f64,
        protected: &[Range<u64>],
    ) -> Option<Levels> {
        let rate = f64::from(PEAKS_PER_SECOND);
        let count = bins.len().min((seconds * rate).ceil() as usize);
        if count == 0 {
            return None;
        }
        let bins = &bins[..count];
        let channels = [0, 1].map(|ch| Channel::measure(bins, ch));
        let guard = c.frame(GUARD_SECONDS);
        let frame = |index: usize| c.frame(p.offset + seconds.min(index as f64 / rate));
        let mut spans = protected;
        let levels: Vec<_> = bins
            .chunks(WINDOW)
            .enumerate()
            .map(|(i, chunk)| {
                // Sweep the sorted cues once, including overlapping captions.
                let from = frame(i * WINDOW);
                while spans.first().is_some_and(|s| s.end <= from) {
                    spans = &spans[1..];
                }
                let level = classify(chunk, &channels);
                let end = frame((i + 1) * WINDOW);
                if level == Level::Quiet && spans.first().is_some_and(|s| s.start < end) {
                    Level::Other
                } else {
                    level
                }
            })
            .collect();
        let mut first = 0;
        for run in levels.chunk_by(|a, b| a == b) {
            let start = first;
            first = (first + run.len() * WINDOW).min(count);
            let until = seconds.min(first as f64 / rate);
            let from = frame(start);
            let end = frame(first);
            if end <= from {
                continue;
            }
            let (list, review) = match run[0] {
                Level::Strong => (&mut self.strong, None),
                Level::Quiet if until >= start as f64 / rate + 1.0 && end - from > 2 * guard => {
                    let review = Review::inset(from, end, guard, protected);
                    (&mut self.quiet, Some(review))
                }
                _ => continue,
            };
            let bins = &bins[start..first];
            let (at, peak) = bins
                .iter()
                .map(|bin| bin.peak[0].max(bin.peak[1]))
                .enumerate()
                .rev()
                .max_by_key(|(_, value)| *value)
                .unwrap();
            list.push(Interval {
                clip_id: &p.clip.id,
                from_frame: from,
                duration_frames: end - from,
                peak_frame: frame(start + at).min(end - 1),
                peak: (u32::from(peak) * 255 / 32768) as u8,
                max_rms_dbfs: [0, 1]
                    .map(|ch| dbfs(bins.iter().map(|b| b.rms[ch]).fold(0.0, f32::max))),
                review,
            });
        }
        Some(Levels {
            floor_dbfs: channels.each_ref().map(|ch| dbfs(ch.floor)),
            p90_dbfs: channels.each_ref().map(|ch| dbfs(ch.p90)),
            signal: if bins.iter().all(|b| b.peak == [0, 0]) {
                "zero"
            } else if channels.iter().any(|ch| ch.p90 > ch.floor * 4.0) {
                "dynamic"
            } else {
                "low_contrast"
            },
        })
    }

    pub(super) fn rank(&mut self, limit: usize) {
        self.strong.sort_by_key(|i| {
            Reverse((i.peak, i.max_rms_dbfs.into_iter().max(), i.duration_frames))
        });
        self.quiet.sort_by_key(|i| {
            let between = i
                .review
                .as_ref()
                .is_some_and(|r| r.basis == Basis::BetweenCues);
            (Reverse(between), Reverse(i.duration_frames), i.peak)
        });
        self.strong.truncate(limit);
        self.quiet.truncate(limit);
    }
}
