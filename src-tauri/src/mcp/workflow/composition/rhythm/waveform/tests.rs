use serde_json::json;

use super::super::super::{Media, Sources};
use super::*;
use crate::project::Timeline;

// Keep the original 50 Hz display-peak fixtures exercising the same interval
// grouping, ranking, cue protection and frame conversion as decoded PCM.
impl<'a> Intervals<'a> {
    pub(in super::super) fn collect(
        &mut self,
        c: &Composition,
        p: &PlacedClip<'a>,
        peaks: &[u8],
        seconds: f64,
    ) {
        let bins: Vec<_> = peaks
            .iter()
            .map(|&peak| {
                let value = (u32::from(peak) * 32768).div_ceil(255) as u16;
                Bin {
                    peak: [value; 2],
                    rms: [f32::from(value); 2],
                }
            })
            .collect();
        let spans = protected(c, p, c.frame(GUARD_SECONDS));
        self.collect_bins(c, p, &bins, seconds, &spans);
    }
}

fn project() -> Composition {
    let mut timeline = Timeline::from_materials(&[(7, 1.025), (7, 10.0)]);
    timeline.clips[1].start = 1.0;
    let mut sources = Sources::default();
    sources.materials.insert(
        7,
        Media {
            duration: 10.0,
            fps: 29.97,
            dimensions: (1920, 1080),
            has_audio: true,
        },
    );
    Composition {
        id: 1,
        saved: timeline.to_json(),
        timeline,
        sources,
        fps: 29.97,
        output: Default::default(),
    }
}

#[test]
fn relative_gates_follow_clip_gain_and_reject_flat_nonzero_audio() {
    let c = project();
    let p = &c.timeline.placed()[1];
    for gain in [1, 2] {
        let mut peaks = [gain; 150];
        peaks[50..100].fill(7 * gain);
        let mut intervals = Intervals::default();
        intervals.collect(&c, p, &peaks, 3.0);
        assert_eq!(intervals.quiet.len(), 2);
        assert_eq!(intervals.strong.len(), 1);
        assert_eq!(intervals.strong[0].from_frame, c.frame(p.offset + 1.0));
    }
    let mut flat = Intervals::default();
    flat.collect(&c, p, &[2; 150], 3.0);
    assert!(flat.quiet.is_empty() && flat.strong.is_empty());
}

#[test]
fn only_visible_saved_cues_guard_their_placement_and_cue_gaps_rank_first() {
    let mut c = project();
    let [first, second] = [0, 1].map(|i| c.timeline.clips[i].id.clone());
    c.timeline
        .set_clip_subtitles(&first, vec![(0.0, 10.0, "other placement".into())]);
    c.timeline.set_clip_subtitles(
        &second,
        vec![
            (3.6, 4.6, "second".into()),
            (3.8, 4.3, "nested".into()),
            (0.5, 1.6, "trimmed".into()),
            (0.0, 0.5, "hidden".into()),
            (1.6, 3.6, "  ".into()),
        ],
    );
    let p = &c.timeline.placed()[1];
    let guard = c.frame(0.2);
    let spans = protected(&c, p, guard);
    assert_eq!(spans.len(), 3);
    let mut intervals = Intervals::default();
    intervals.collect(&c, p, &[0; 450], 9.0);
    assert_eq!(intervals.quiet.len(), 2);
    for row in &intervals.quiet {
        let from = row.from_frame;
        let end = from + row.duration_frames;
        assert!(spans.iter().all(|s| s.end <= from || end <= s.start));
    }
    assert!(intervals.quiet[1].duration_frames > intervals.quiet[0].duration_frames);
    intervals.rank(1);
    let gap = &intervals.quiet[0];
    assert_eq!(gap.from_frame, c.frame(p.offset + 0.6) + guard);
    let end = c.frame(p.offset + 2.6) - guard;
    assert_eq!(gap.from_frame + gap.duration_frames, end);
    let review = json!(gap)["review"].clone();
    assert_eq!(review["basis"], "between_cues");
    assert_eq!(review["from_frame"], gap.from_frame + guard);
    assert_eq!(review["duration_frames"], gap.duration_frames - 2 * guard);
}

#[tokio::test]
async fn local_pcm_finds_sub_display_level_antiphase_and_right_only_activity() {
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("quiet.wav");
    let mut wav = hound::WavWriter::create(
        &video,
        hound::WavSpec {
            channels: 2,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    let bed = [0i16, 3];
    for pair in [[10000, 10000], bed, [90, -90], bed, [0, 90], bed, [5000, 0]] {
        for _ in 0..SAMPLE_RATE {
            wav.write_sample(pair[0]).unwrap();
            wav.write_sample(pair[1]).unwrap();
        }
    }
    wav.finalize().unwrap();

    let c = project();
    let p = &c.timeline.placed()[1];
    let mut intervals = Intervals::default();
    let mut remaining = 5.0;
    let (status, covered, evidence) = intervals.analyze(&c, p, &video, &mut remaining).await;
    assert_eq!(status, "partial");
    assert_eq!(remaining, 0.0);
    assert_eq!(covered, c.frame(p.offset + 5.0) - c.frame(p.offset));
    assert!(!crate::material::peaks_path(&video).exists());
    let evidence = json!(evidence);
    assert_eq!(evidence["signal"], "dynamic");
    assert_eq!(evidence["floor_dbfs"], json!([null, -81]));
    assert_eq!(evidence["p90_dbfs"], json!([-51, -51]));
    assert_eq!(intervals.strong.len(), 2);
    for (i, row) in intervals.strong.iter().enumerate() {
        assert_eq!(row.from_frame, c.frame(p.offset + 1.0 + 2.0 * i as f64));
        assert_eq!(row.peak, 0);
    }
    assert_eq!(intervals.strong[0].max_rms_dbfs, [Some(-51), Some(-51)]);
    assert_eq!(intervals.strong[1].max_rms_dbfs, [None, Some(-51)]);
    assert_eq!(intervals.quiet.len(), 3);
    assert_eq!(json!(intervals.quiet[0])["review"]["basis"], "audio_only");
}

#[tokio::test]
async fn missing_audio_and_exhausted_budget_do_not_invent_quiet() {
    let c = project();
    let p = &c.timeline.placed()[1];
    let mut intervals = Intervals::default();
    let mut remaining = 1.0;
    for expected in ["unavailable", "limit"] {
        let (status, covered, evidence) = intervals
            .analyze(&c, p, Path::new(""), &mut remaining)
            .await;
        assert_eq!(status, expected);
        assert_eq!(covered, 0);
        assert!(evidence.levels.is_none());
    }
    assert!(intervals.quiet.is_empty() && intervals.strong.is_empty());
}
