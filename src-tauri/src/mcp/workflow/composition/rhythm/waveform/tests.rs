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
            picture_end: 10.0,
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
    assert!(evidence.get("sample_peak_dbfs").is_none());
    assert!(evidence.get("peak_risk").is_none());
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

    // Even a missing tail too short to change the reported end frame
    // disqualifies the read from whole-clip measurements and cut checks.
    let mut c = project();
    c.timeline.clips[1].end = 6.;
    let p = &c.timeline.placed()[1];
    let mut remaining = 4.999;
    let (status, frames, evidence) = intervals.analyze(&c, p, &video, &mut remaining).await;
    assert_eq!(status, "partial");
    assert_eq!(frames, covered);
    assert!(evidence.audio.is_none());
    let mut remaining = 5.;
    let (status, _, evidence) = intervals.analyze(&c, p, &video, &mut remaining).await;
    assert_eq!(status, "ok");
    assert_eq!(json!(evidence)["sample_peak_dbfs"], json!([-51.2, -51.2]));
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
        assert!(evidence.audio.is_none());
    }
    assert!(intervals.quiet.is_empty() && intervals.strong.is_empty());
}

#[tokio::test]
async fn muted_and_no_audio_skip_the_decoder_and_budget() {
    let mut c = project();
    c.timeline.clips[0].volume = 0.;
    let mut intervals = Intervals::default();
    let mut remaining = 10.;
    let (status, _, evidence) = intervals
        .analyze(&c, &c.timeline.placed()[0], Path::new(""), &mut remaining)
        .await;
    assert_eq!(status, "muted");
    assert!(evidence.audio.is_none());
    c.sources.materials.get_mut(&7).unwrap().has_audio = false;
    let (status, _, evidence) = intervals
        .analyze(&c, &c.timeline.placed()[1], Path::new(""), &mut remaining)
        .await;
    assert_eq!(status, "no_audio");
    assert!(evidence.audio.is_none());
    assert_eq!(remaining, 10.);
}

fn reading(volume: f64, runs: &[([i16; 2], usize)]) -> Reading {
    let mut meter = Meter {
        limit: runs.iter().map(|(_, n)| n).sum(),
        ..Meter::default()
    };
    for &(pair, n) in runs {
        meter.write(&pair.repeat(n)).unwrap();
    }
    meter.write(&[i16::MIN, i16::MIN]).unwrap(); // decoder tail beyond the out point
    meter.finish().unwrap();
    let evidence = Evidence {
        subtitle_cues: 0,
        guard_frames: 0,
        levels: None,
        audio: Some(diagnostics::Audio::measure(&meter, volume)),
    };
    ("ok", 30, evidence)
}

#[test]
fn low_headroom_is_not_clipping_and_adjustment_converges() {
    let pcm = [([i16::MAX, 0], 16000)];
    let audio = json!(reading(1., &pcm).2);
    assert_eq!(audio["low_headroom"], true);
    assert_eq!(audio["peak_risk"], false);
    let advised = audio["suggested_volume"].as_f64().unwrap();
    let revised = json!(reading(advised, &pcm).2);
    assert_eq!(revised["low_headroom"], false);
    assert!(revised.get("suggested_volume").is_none());
}

#[test]
fn sample_peak_and_weighted_rms_keep_channels_and_allow_a_volume_only_edit() {
    let mut c = project();
    c.timeline.clips[0].volume = 1.5;
    // One full-scale negative sample in a short last bin, not a full bin
    // of clipping. The left ear is a steady -12 dBFS throughout.
    let pcm = [([8192, 0], 320), ([8192, i16::MIN], 1)];
    let audio = json!(reading(1.5, &pcm).2);
    assert_eq!(audio["sample_peak_dbfs"], json!([-12.0, 0.0]));
    assert_eq!(audio["rms_dbfs"], json!([-12.0, -25.1]));
    assert_eq!(audio["main_peak_dbfs"], 3.5);
    assert_eq!(audio["peak_risk"], true);
    let edits = serde_json::from_value(json!([{
        "op":"update", "id":c.timeline.clips[0].id,
        "item":{"kind":"clip", "volume":audio["suggested_volume"]}
    }]))
    .unwrap();
    super::super::super::changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false).unwrap();
    let gain = c.timeline.clips[0].volume;
    assert!(gain > 0.88 && gain < 0.9);
    let corrected = json!(reading(gain, &pcm).2);
    assert_eq!(corrected["main_peak_dbfs"], -1.0);
    assert_eq!(corrected["peak_risk"], false);
    assert!(corrected.get("suggested_volume").is_none());
}

fn cuts(c: &Composition, readings: &mut [Reading], limit: usize) -> serde_json::Value {
    let selected: Vec<_> = c.timeline.placed().into_iter().enumerate().collect();
    json!(review_cuts(c, &selected, readings, limit))
}

#[test]
fn cut_levels_use_only_adjacent_edges_after_gain_not_the_loudest_part_of_each_clip() {
    let mut c = project();
    c.timeline.clips[0].volume = 0.5;
    let mut readings = [
        reading(0.5, &[([16384, -16384], 13200), ([0, 2048], EDGE_SAMPLES)]),
        reading(1., &[([4096, -4096], EDGE_SAMPLES), ([0, 0], 140800)]),
    ];
    let result = cuts(&c, &mut readings, 1);
    assert_eq!(result[0]["at_frame"], c.frame(1.025));
    assert_eq!(result[0]["before_clip_id"], c.timeline.clips[0].id);
    assert_eq!(result[0]["after_clip_id"], c.timeline.clips[1].id);
    assert_eq!(result[0]["issue"], "level_jump");
    assert_eq!(result[0]["before_rms_dbfs"], -30.1);
    assert_eq!(result[0]["after_rms_dbfs"], -18.1);
    assert_eq!(result[0]["delta_db"], 12.);
    // Overall levels go the other way; don't lower a whole clip for this.
    assert!(json!(readings[1].2).get("suggested_volume").is_none());
    c.timeline.clips[1].start = 1.025 + 0.49 / c.fps;
    assert_eq!(cuts(&c, &mut readings, 1), json!([]));
    c.timeline.clips[1].material_id = 8;
    assert_eq!(cuts(&c, &mut readings, 1), result);
}

#[test]
fn jumps_are_bounded_and_never_stack_or_bridge_a_missing_placement() {
    let mut c = project();
    c.timeline = Timeline::from_materials(&[(7, 1.), (7, 1.), (7, 1.)]);
    c.timeline.clips[1].volume = 1.5;
    let quiet = || reading(1., &[([1024, 0], 16000)]);
    let mut readings = [quiet(), reading(1.5, &[([0, i16::MIN], 16000)]), quiet()];
    assert_eq!(cuts(&c, &mut readings, 1).as_array().unwrap().len(), 1);
    let result = cuts(&c, &mut readings, 2);
    assert_eq!(result[1]["delta_db"], -33.6);
    assert_eq!(json!(readings[1].2)["suggested_volume"], 0.891);
    readings[1] = reading(1.5, &[([4096, 0], 16000)]);
    assert_eq!(cuts(&c, &mut readings, 2).as_array().unwrap().len(), 2);
    assert_eq!(json!(readings[1].2)["suggested_volume"], 1.062);
    readings[1].2.audio = None;
    readings[2] = reading(1., &[([8192, 0], 16000)]);
    assert_eq!(cuts(&c, &mut readings, 2), json!([]));
}

#[test]
fn peak_advice_keeps_equal_gain_splits_together_or_waits_for_full_coverage() {
    let mut c = project();
    c.timeline.clips[1].start = 1.025;
    for clip in &mut c.timeline.clips {
        clip.volume = 1.5;
    }
    let loud = || reading(1.5, &[([i16::MIN, 0], 16400)]);
    let mut readings = [loud(), reading(1.5, &[([1024, 0], 16000)])];
    assert_eq!(cuts(&c, &mut readings, 1), json!([]));
    for r in &readings {
        assert_eq!(json!(r.2)["suggested_volume"], 0.891);
    }
    assert_eq!(json!(readings[1].2)["peak_risk"], false);

    let selected = c
        .timeline
        .placed()
        .into_iter()
        .enumerate()
        .take(1)
        .collect::<Vec<_>>();
    let mut single = [loud()];
    assert!(review_cuts(&c, &selected, &mut single, 1).is_empty());
    let audio = json!(single[0].2);
    assert_eq!(audio["peak_risk"], true);
    assert!(audio.get("suggested_volume").is_none());
    readings[1].2.audio = None;
    assert_eq!(cuts(&c, &mut readings, 1), json!([]));
    assert!(json!(readings[0].2).get("suggested_volume").is_none());
}

#[test]
fn digital_silence_is_review_only_not_an_infinite_jump_or_a_gain_target() {
    let c = project();
    let silent = || reading(1., &[([0, 0], 16000)]);
    let active = || reading(1., &[([0, 8192], 16000)]);
    let mut readings = [silent(), active()];
    let silence = json!(readings[0].2);
    assert_eq!(silence["rms_dbfs"], json!([null, null]));
    assert_eq!(silence["peak_risk"], false);
    let result = cuts(&c, &mut readings, 1);
    assert_eq!(result[0]["issue"], "silence_before");
    assert!(result[0].get("delta_db").is_none());
    assert!(readings
        .iter()
        .all(|r| json!(r.2).get("suggested_volume").is_none()));
    readings.swap(0, 1);
    assert_eq!(cuts(&c, &mut readings, 1)[0]["issue"], "silence_after");
    for other in [
        silent(),
        reading(1., &[([1, 0], 16000)]),
        reading(1., &[([8192, 0], EDGE_SAMPLES - 1)]),
    ] {
        assert_eq!(cuts(&c, &mut [other, silent()], 1), json!([]));
    }
    assert_eq!(
        cuts(&c, &mut [reading(1., &[([1, 0], 16000)]), active()], 1),
        json!([])
    );
}
