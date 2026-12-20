use super::*;

#[test]
fn reject_noise_boilerplate_and_loops_not_soft_speech() {
    for text in [
        "[Music]",
        "字幕由 Amara.org 社区提供",
        "謝謝觀看！",
        "Thanks for watching.",
        "请进，请进，请进，请进！",
        "……",
    ] {
        assert_eq!(dialogue_key(text, 4.), None);
    }
    assert_eq!(dialogue_key("说话声音可以小一点吗", 0.2), None);
    assert!(dialogue_key("轻一点，别吵醒他。", 2.).is_some());
}

#[test]
fn no_vad_fallback_keeps_modulated_antiphase_whispers_not_silence() {
    let mut stereo = vec![0; 2 * RATE as usize];
    let detect = |pcm: &[i16]| windows(pcm, &mono(pcm), Path::new(""), &|| false);
    assert!(detect(&stereo).is_empty());
    let (frames, _) = stereo[8000..24000].as_chunks_mut::<2>();
    for (i, pair) in frames.iter_mut().enumerate() {
        let sample = (18. * (i as f32 * 0.1).sin()) as i16;
        *pair = [sample, -sample];
    }
    let chunks = detect(&stereo);
    assert_eq!(chunks.len(), 1);
    assert!((chunks[0].start - 0.25).abs() < 0.05);
    assert!((chunks[0].end - 0.75).abs() < 0.05);
}

#[test]
#[ignore = "Set ROUGH_SUBTITLES_TEST_CONFIG_DIR to a local Whisper-small installation"]
fn offline_sherpa_smoke() {
    let root = PathBuf::from(std::env::var_os("ROUGH_SUBTITLES_TEST_CONFIG_DIR").unwrap());
    let engine = Engine::load(&root.join("Conf.toml"), Path::new(""), "auto").unwrap();
    assert_eq!(engine.name(), "sherpa-onnx-whisper-small");
    let path = root.join("models/whisper-small/sherpa-onnx-whisper-small/test_wavs/0.wav");
    let wave = sherpa_onnx::Wave::read(path.to_str().unwrap()).unwrap();
    assert_eq!(wave.sample_rate(), RATE as i32);
    let pcm = wave
        .samples()
        .iter()
        .flat_map(|s| {
            let sample = (s * 512.) as i16;
            [sample, -sample]
        })
        .collect();
    let audio = Audio {
        clip: TimelineClip {
            id: "cut".into(),
            material_id: 1,
            start: 11.,
            end: 16.,
            volume: 1.,
        },
        offset: 10.,
        pcm: Stereo(pcm),
    };
    let vad = Path::new(env!("CARGO_MANIFEST_DIR")).join("silero_vad.onnx");
    let (cues, notes) = recognize(engine, vad, vec![audio], || false);
    assert!(!cues.is_empty(), "{notes:?}");
    assert!(cues.iter().all(|cue| {
        cue.local_asr == Some(crate::project::LocalAsr::Unscored)
            && cue.start >= 10.
            && cue.start < 16.
            && cue.end > 11.
            && cue.end <= 17.
            && cue.start < cue.end
    }));
    assert!(
        cues.iter()
            .any(|c| c.text.to_lowercase().contains("yellow")),
        "{cues:?}"
    );
}
