//! Two fixed length, original underscores. Build notes into one short buffer
//! rather than running an oscillator bank for the whole project at export.
use super::RATE;
use std::f64::consts::TAU;

pub(super) const SECONDS: u32 = 24;

struct Score {
    pcm: Vec<f32>,
    beat: f64,
}

impl Score {
    /// MIDI pitch and musical time. A rounded mallet with a very short
    /// inharmonic attack; the bass has a slower onset and fewer overtones.
    fn note(&mut self, beat: f64, pitch: i32, gain: f64, bass: bool) {
        let start = (beat * self.beat * f64::from(RATE)).round() as usize;
        let hz = 440. * 2_f64.powf(f64::from(pitch - 69) / 12.);
        let release = if bass { 2.4 } else { 4.2 };
        let attack = if bass { 30. } else { 170. };
        let overtone = if bass { 0.18 } else { 0.4 };
        let step = TAU * hz / f64::from(RATE);
        let limit = (f64::from(RATE) * self.beat * 3.0) as usize;
        for (n, sample) in self.pcm[start..].iter_mut().take(limit).enumerate() {
            let t = n as f64 / (self.beat * f64::from(RATE));
            let phase = step * n as f64;
            let decay = (-release * t).exp();
            let tone = phase.sin()
                + overtone * decay * (phase * 2.002).sin()
                + 0.12 * decay * decay * (phase * 3.98).sin();
            *sample += (gain * (1. - (-attack * t).exp()) * decay * tone) as f32;
        }
    }
}

pub(super) fn render(pursuit: bool) -> impl Iterator<Item = i16> {
    let mut score = Score {
        pcm: vec![0.; (RATE * SECONDS) as usize],
        beat: if pursuit { 0.5 } else { 0.75 },
    };
    // 4/4. Change the voicing on the second pass, leave a breath before
    // the cadence. No drums competing with speech consonants or game hits.
    let chords = [
        [40, 55, 59, 66],
        [36, 55, 59, 64],
        [43, 54, 59, 62],
        [38, 54, 57, 64],
        [40, 55, 59, 62],
        [36, 52, 55, 62],
        [33, 52, 59, 60],
        [40, 55, 59, 64],
    ];
    let bars = if pursuit { 12 } else { 8 };
    for i in 0..bars {
        let at = 4. * i as f64;
        let [root, third, fifth, top] = chords[if i + 1 == bars { 7 } else { i % 8 }];
        score.note(at, root, 0.23, true);
        if pursuit {
            score.note(at + 0.5, fifth, 0.16, false);
            score.note(at + 1.5, third, 0.13, false);
            score.note(at + 2., root + 12, 0.16, true);
            if i + 1 < bars {
                score.note(at + 2.75, top, 0.21, false);
                score.note(
                    at + 3.5,
                    if i % 2 == 0 { fifth } else { third },
                    0.12,
                    false,
                );
            }
        } else {
            score.note(at + 0.04, third, 0.11, true);
            score.note(at + 0.5, fifth, 0.17, false);
            score.note(at + 1.5, top + 12, 0.15, false);
            if i % 2 == 0 {
                score.note(at + 2.25, fifth + 12, 0.11, false);
                score.note(at + 3., top, 0.10, false);
            }
        }
    }
    // A light, dotted echo and a rounded release at the asset boundary.
    let delay = (0.75 * score.beat * f64::from(RATE)) as usize;
    let len = score.pcm.len();
    for i in delay..len {
        score.pcm[i] += score.pcm[i - delay] * 0.21;
    }
    score.pcm.into_iter().enumerate().map(move |(i, v)| {
        let fade = ((len - 1 - i) as f32 / RATE as f32 * 2.).min(1.);
        (v * fade * 32767.).round() as i16
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_has_headroom_a_clean_release_and_a_distinct_rhythm() {
        let mut scores = [false, true].map(|fast| render(fast).collect::<Vec<_>>());
        for samples in &mut scores {
            assert_eq!(samples.len(), (RATE * SECONDS) as usize);
            assert_eq!(samples[0], 0);
            assert_eq!(samples.last(), Some(&0));
            let peak = samples.iter().map(|x| x.unsigned_abs()).max().unwrap();
            assert!((3000..24000).contains(&peak));
        }
        assert_ne!(scores[0], scores[1]);
    }
}
