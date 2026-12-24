use super::*;

#[test]
fn branded_scenes_keep_static_marks_and_clip_anchored_audio_on_round_trip() {
    // No asset loaders, audio decoders or database. Substitute the library's
    // PNG aspect and file duration metadata at the compiler boundary.
    for resolution in ["1080p", "square", "portrait"] {
        let mut story: Story = serde_json::from_value(json!({
            "theme":"paper", "resolution":resolution,
            "brand":{"name":" Field notes ", "font":"Arial", "accent":"#F021AB",
                "logo_sticker_id":"custom:123-ab.png"},
            "scenes":[
                {"layout":"opening","title":"First","label":"Day","highlight":"First","seconds":3,
                    "art":"none","audio":{"audio_id":5}},
                {"layout":"focus","title":"Middle","art":"none","seconds":4},
                {"layout":"closing","title":"End","body":"Notes","art":"none","seconds":2,
                    "audio":{"audio_id":5,"source_start":7.25,"delay":0.5,"volume":0.75}}
            ]
        }))
        .unwrap();
        let colors = story.validate().unwrap();
        let timeline = compile_timeline(story, &colors, 2., &BTreeMap::from([(5, 8.)])).unwrap();
        let saved = Timeline::parse(&timeline.to_json()).unwrap();
        saved
            .validate(|_| Some(12.), |id| (id == 5).then_some(8.))
            .unwrap();
        assert_eq!(saved.duration(), 9.);
        assert_eq!(saved.audio_ids(), [5]);
        assert_eq!(saved.audio_tracks.len(), 1);
        let cues = saved.placed_audio();
        assert_eq!(cues.len(), 2);
        assert_eq!((cues[0].start, cues[0].end), (0., 3.));
        assert_eq!(cues[0].item.volume, 1.);
        assert_eq!(cues[0].item.source_start, 0.);
        assert_eq!((cues[1].start, cues[1].end), (7.5, 8.25));
        assert_eq!(cues[1].item.source_start, 7.25);
        assert_eq!(cues[1].item.volume, 0.75);
        assert_eq!(cues[1].item.clip_id, saved.clips[2].id);
        for clip in &saved.clips {
            let mut marks = 0;
            for p in saved
                .placed_overlays()
                .into_iter()
                .filter(|p| p.overlay.clip_id == clip.id)
            {
                let layer = p.overlay;
                match &layer.content {
                    OverlayContent::Text { element } => {
                        assert_eq!(element["font"], "Arial");
                        if element["content"] == "First" {
                            assert_eq!(element["emphasis"]["color"], "#F021AB");
                        }
                        if element["content"] != "Field notes" {
                            continue;
                        }
                        assert_eq!(element["fill"], "#F021AB");
                    }
                    OverlayContent::Sticker { element }
                        if element["src"] == "custom:123-ab.png" =>
                    {
                        assert_eq!(element["aspect"], 2.);
                    }
                    _ => continue,
                }
                marks += 1;
                assert!(layer.keyframes.is_empty());
                assert_eq!(layer.start, 0.);
                assert_eq!(layer.duration, clip.duration());
            }
            assert_eq!(marks, 2);
        }
    }
}

#[test]
fn invalid_brand_fields_cannot_supply_files_or_urls() {
    for raw in [
        json!({"name":" "}),
        json!({"name":"x".repeat(17)}),
        json!({"font":"font\nfamily"}),
        json!({"accent":"#0a0"}),
        json!({"accent":"#zzzzzz"}),
        json!({"logo_sticker_id":"builtin:../file"}),
        json!({"logo_sticker_id":"custom:../123-ab.png"}),
        json!({"logo_sticker_id":"https://example.invalid/a.png"}),
        json!({"logo":"custom:123-ab.png"}),
    ] {
        if let Ok(mut brand) = serde_json::from_value::<brand::Brand>(raw) {
            assert!(brand.validate().is_err());
        }
    }
}

#[test]
fn audio_requires_known_library_metadata_and_a_nonempty_valid_interval() {
    let clip = TimelineClip {
        id: "scene".into(),
        material_id: 1,
        start: 0.,
        end: 3.,
        volume: 0.,
    };
    let durations = BTreeMap::from([(1, 4.), (2, f64::NAN)]);
    for raw in [
        json!({"audio_id":0}),
        json!({"audio_id":2}),
        json!({"audio_id":3}),
        json!({"audio_id":1,"source_start":-1}),
        json!({"audio_id":1,"source_start":4}),
        json!({"audio_id":1,"delay":-0.5}),
        json!({"audio_id":1,"delay":3}),
        json!({"audio_id":1,"delay":2.9999}),
        json!({"audio_id":1,"volume":1.51}),
        json!({"audio_id":1,"volume":-1}),
    ] {
        let cue: audio::SceneAudio = serde_json::from_value(raw).unwrap();
        assert!(cue.place(&clip, &durations).is_err());
    }
    assert!(
        serde_json::from_value::<audio::SceneAudio>(json!({"audio_id":1,"file":"voice.wav"}))
            .is_err()
    );
}
