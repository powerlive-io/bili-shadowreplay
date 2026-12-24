use super::super::tests::{apply as edit, example};
use super::*;

fn run(c: &mut Composition, mode: &str, ranges: &[(u32, u32)]) -> Result<(), String> {
    c.saved = c.timeline.to_json();
    let ranges: Vec<_> = ranges
        .iter()
        .map(|&(from, length)| json!({"from_frame":from,"duration_frames":length}))
        .collect();
    let mut request = Request::parse(&json!({
        "id":c.id, "revision":revision(c.id, &c.saved, c.fps), "mode":mode, "ranges":ranges
    }))?;
    apply(c, &mut request, false)?;
    c.sources.validate(&c.timeline, None, c.fps)
}

fn shots(c: &Composition) -> Vec<(i64, f64, f64)> {
    c.timeline
        .clips
        .iter()
        .map(|clip| (clip.material_id, clip.start, clip.end))
        .collect()
}

#[test]
fn assistant_protects_sentences_not_just_the_caption_shapes() {
    for (mode, start, len, ok) in [
        ("remove", 20, 4, false),
        ("remove", 0, 22, false),
        ("keep", 25, 40, false),
        ("keep", 30, 30, false), // discards every verified word
        ("remove", 0, 15, true),
        ("split", 20, 4, true),
    ] {
        let mut c = example();
        c.timeline.set_clip_subtitles(
            &c.timeline.clips[0].id.clone(),
            vec![(2.5, 3.0, "对话".into())],
        );
        c.saved = c.timeline.to_json();
        let mut request =
            Request::parse(&json!({"id":c.id,"revision":revision(c.id,&c.saved,c.fps),
            "mode":mode,"ranges":[{"from_frame":start,"duration_frames":len}]}))
            .unwrap();
        let result = apply(&mut c, &mut request, true);
        assert_eq!(result.is_ok(), ok, "{mode} {start} {len}: {result:?}");
        if !ok {
            assert_eq!(c.saved, c.timeline.to_json());
        }
    }
}

#[test]
fn assistant_can_trim_an_asr_draft_and_replay_a_single_line_without_extra_arguments() {
    use crate::project::LocalAsr;

    let mut c = example();
    c.sources.materials.get_mut(&1).unwrap().has_audio = true;
    c.timeline.set_clip_subtitles(
        &c.timeline.clips[0].id.clone(),
        vec![
            (2., 2.5, "请把门关好".into()),
            (2.5, 3., "我已经关好了".into()),
            (0., 1., "看不见".into()),
        ],
    );
    c.timeline.set_clip_subtitles(
        &c.timeline.clips[1].id.clone(),
        vec![(1., 2., "等一下还有人".into())],
    );
    for cue in &mut c.timeline.subtitles {
        cue.local_asr = Some(LocalAsr::Unscored);
    }
    c.saved = c.timeline.to_json();
    let mut args = json!({
        "id":c.id, "revision":revision(c.id, &c.saved, c.fps), "mode":"keep",
        "ranges":[{"from_frame":0,"duration_frames":60}]
    });
    apply(&mut c, &mut Request::parse(&args).unwrap(), true).unwrap();
    assert_eq!(c.quality_checks()["local_asr_cues"], 2);
    c.saved = c.timeline.to_json();
    args["revision"] = json!(revision(c.id, &c.saved, c.fps));
    args["ranges"] = json!([
        {"from_frame":0,"duration_frames":15},
        {"from_frame":0,"duration_frames":15}
    ]);
    apply(&mut c, &mut Request::parse(&args).unwrap(), true).unwrap();
    assert_eq!(c.quality_checks()["local_asr_cues"], 2);
}

#[test]
fn snapping_handles_overlaps_and_adjacent_sentences_on_the_original_grid() {
    let mut c = example();
    c.timeline.set_clip_subtitles(
        &c.timeline.clips[0].id.clone(),
        vec![
            (2., 2.5, "first".into()),
            (2.4, 3., "overlap".into()),
            (3., 3.5, "next".into()),
        ],
    );
    c.saved = c.timeline.to_json();
    let args = |start, len| {
        json!({"id":c.id,"revision":revision(c.id,&c.saved,c.fps),
        "mode":"keep","snap_dialogue":true,"ranges":[{"from_frame":start,"duration_frames":len}]})
    };
    for (start, len) in [(4, 6), (31, 150)] {
        let mut bad = Request::parse(&args(start, len)).unwrap();
        assert!(bad.snap(&c).is_err());
    }
    let mut request = Request::parse(&args(13, 19)).unwrap();
    apply(&mut c, &mut request, true).unwrap();
    assert_eq!(
        json!(request.ranges),
        json!([{"from_frame":0,"duration_frames":30}])
    );
    assert_eq!(shots(&c), [(1, 2., 3.)]);
}

#[test]
fn motion_repeated_ranges_retain_local_progress_without_restarting() {
    let mut c = example();
    edit(&mut c,json!([{"op":"add","from_frame":0,"duration_frames":60,
        "item":{"kind":"motion","preset":"flight","motion":{"seconds":1.3,"theme":"paper","delay":0.4}}
    }])).unwrap();
    run(&mut c, "keep", &[(24, 12), (6, 12)]).unwrap();
    let items = c.timeline.placed_overlays();
    assert_eq!(items.len(), 2);
    for (item, delay) in items.iter().zip([-0.4, 0.2]) {
        let spec = item.overlay.motion_element().unwrap().unwrap().motion;
        assert!((spec.delay - delay).abs() < 1e-6);
    }
}

#[test]
fn replaying_a_middle_range_samples_both_artwork_edges_without_restarting() {
    let mut c = example();
    edit(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":45,
            "item":{"kind":"text","text":"Hi","keyframes":[{"frame":0,"easing":"ease"},{"frame":40,"dx":400}]}
        }]),
    )
    .unwrap();
    run(&mut c, "keep", &[(20, 10), (5, 10)]).unwrap();
    let layers = c.timeline.placed_overlays();
    assert_eq!(layers.len(), 2);
    for (layer, first) in layers.iter().zip([20, 5]) {
        let keys = &layer.overlay.keyframes;
        assert_eq!((keys[0].frame, keys[1].frame), (0, 9));
        for offset in 0..10 {
            let t = (first + offset) as f64 / 40.;
            let expected = 400. * t * t * (3. - 2. * t);
            let pose = layer.overlay.artwork_pose(
                layer.start,
                layer.end,
                crate::project::motion_frame(layer.start, c.fps) + offset,
                c.fps,
            );
            assert!((pose.dx - expected).abs() < 1e-9);
        }
    }
}

#[test]
fn keep_reorders_and_replays_original_ranges_across_trimmed_clips() {
    let mut c = example();
    c.timeline.clips[1].volume = 0.25;
    c.timeline.render_settings.bitrate_kbps = 5000;
    let originals = c.timeline.clips.clone();
    c.timeline.set_clip_subtitles(
        &originals[1].id,
        vec![(1.5, 2.5, "line".into()), (4.5, 5.0, "cut".into())],
    );
    let original_cue = c.timeline.subtitles[0].id.clone();
    run(&mut c, "keep", &[(90, 60), (30, 60), (30, 60)]).unwrap();
    assert_eq!(
        shots(&c),
        [
            (2, 2.0, 4.0),
            (1, 3.0, 4.0),
            (2, 1.0, 2.0),
            (1, 3.0, 4.0),
            (2, 1.0, 2.0)
        ]
    );
    let t = &c.timeline;
    assert_eq!(t.clips[0].id, originals[1].id);
    assert_eq!(t.clips[1].id, originals[0].id);
    assert_eq!(t.clips[4].volume, 0.25);
    assert_eq!(t.render_settings.bitrate_kbps, 5000);
    assert_eq!(t.subtitle_style, Some(json!({"font":"Keep me"})));
    assert_eq!(t.subtitles[0].id, original_cue);
    let spans: Vec<_> = t
        .subtitles
        .iter()
        .map(|cue| {
            assert_eq!((cue.start, cue.end), (1.5, 2.5));
            t.subtitle_span(cue).unwrap()
        })
        .collect();
    assert_eq!(spans, [(0.0, 0.5), (3.5, 4.0), (5.5, 6.0)]);
    assert_eq!(Timeline::parse(&t.to_json()).unwrap(), *t);
    changes::check_ids(t).unwrap();
}

#[test]
fn remove_takes_the_union_including_first_and_last_frames() {
    let mut c = example();
    run(
        &mut c,
        "remove",
        &[(60, 30), (0, 15), (150, 30), (45, 30), (120, 15), (60, 3)],
    )
    .unwrap();
    assert_eq!(shots(&c), [(1, 2.5, 3.5), (2, 2.0, 3.0), (2, 3.5, 4.0)]);
    let view = c.view(0, 100, None);
    assert_eq!(view["main_duration_frames"], 75);
    assert_eq!(view["clips"][2]["from_frame"], 60);
}

#[test]
fn split_emphasized_dialogue_keeps_only_still_matching_copies() {
    let mut c = example();
    let highlight = json!({"phrase":"精彩","color":"#FFD54F"});
    edit(
        &mut c,
        json!([{
            "op":"add","from_frame":15,"duration_frames":30,
            "item":{"kind":"subtitle","text":"太精彩了","emphasis":highlight}
        }]),
    )
    .unwrap();
    run(&mut c, "split", &[(0, 30)]).unwrap();
    assert_eq!(c.timeline.subtitles.len(), 2);
    assert!(c
        .timeline
        .subtitles
        .iter()
        .all(|cue| cue.emphasis.is_some()));
    let id = c.timeline.subtitles[0].id.clone();
    edit(
        &mut c,
        json!([{"op":"update","id":id,"item":{"kind":"subtitle","text":"太"}}]),
    )
    .unwrap();
    assert!(c.timeline.subtitles[0].emphasis.is_none());
    assert_eq!(json!(c.timeline.subtitles[1])["emphasis"], highlight);
}

#[test]
fn split_keeps_hidden_items_and_continuous_spans_even_over_black() {
    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![
            (1.0, 2.0, "before".into()),
            (2.5, 3.5, "both".into()),
            (4.0, 5.0, "after".into()),
        ],
    );
    edit(&mut c, json!([
        {"op":"add","from_frame":15,"duration_frames":90,"item":{"kind":"text","text":"across cuts"}},
        {"op":"add","from_frame":30,"duration_frames":15,"item":{"kind":"text","text":"hidden"}},
        {"op":"add","from_frame":30,"duration_frames":30,"item":{"kind":"audio","audio_id":3}},
        {"op":"add","from_frame":120,"duration_frames":90,"item":{"kind":"audio","audio_id":3,"fade_in_frames":15,"fade_out_frames":30}}
    ])).unwrap();
    c.timeline.tracks[1].items[0].start = 4.0;
    c.timeline.audio_tracks[0].items[0].start = 1.0;
    let before = c.view(0, 100, None);
    run(&mut c, "split", &[(0, 60), (30, 60), (120, 60), (30, 30)]).unwrap();
    let t = &c.timeline;
    assert_eq!(t.clips.len(), 5);
    assert_eq!(t.main_duration(), 6.0);
    assert_eq!(t.duration(), 7.0);
    assert_eq!(t.subtitles.len(), 4);
    assert_eq!(t.subtitle_span(&t.subtitles[0]), None);
    assert_eq!(t.subtitle_span(&t.subtitles[1]), Some((0.5, 1.0)));
    assert_eq!(t.subtitle_span(&t.subtitles[2]), Some((1.0, 1.5)));
    assert_eq!(t.subtitle_span(&t.subtitles[3]), None);
    assert_eq!(t.subtitles[3].clip_id, t.clips[1].id);
    assert_eq!(t.tracks[1].items[0].clip_id, t.clips[1].id);
    assert_eq!(t.audio_tracks[0].items[1].clip_id, t.clips[4].id);
    let after = c.view(0, 100, None);
    assert_eq!(after["items"][0], before["items"][0]);
    assert_eq!(after["items"][1]["hidden"], true);
    assert_eq!(after["items"][2]["hidden"], true);
    assert_eq!(after["items"][3]["fade_in_frames"], 15);
    assert_eq!(after["items"][3]["fade_out_frames"], 30);
    assert_eq!(Timeline::parse(&t.to_json()).unwrap(), *t);
}

#[test]
fn jumps_do_not_restart_a_zoom_or_invent_an_early_release() {
    let mut c = example();
    edit(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":60,
        "item":{"kind":"zoom","scale":1.3,"ease_in_frames":10,"ease_out_frames":12}}]),
    )
    .unwrap();
    assert!(run(&mut c, "keep", &[(4, 56)])
        .unwrap_err()
        .contains("zoom ramp"));
    run(&mut c, "remove", &[(20, 10)]).unwrap();
    let motion: Vec<_> = c
        .timeline
        .placed_overlays()
        .into_iter()
        .map(|p| {
            let m = p.overlay.video().unwrap().motion.unwrap();
            (m.ease_in_frames, m.ease_out_frames)
        })
        .collect();
    assert_eq!(motion, [(10, 0), (0, 12)]);
}

#[test]
fn replay_cuts_and_repeats_keep_the_original_rate_and_visible_picture() {
    for rate in [0., 0.25, 1.] {
        let mut c = example();
        edit(
            &mut c,
            json!([{
                "op":"add","from_frame":0,"duration_frames":120,
                "item":{"kind":"video","material_id":1,"source_start_frame":15,"playback_rate":rate}
            }]),
        )
        .unwrap();
        c.timeline.clips[0].start += 0.5;
        run(&mut c, "keep", &[(75, 30), (0, 30), (75, 30)]).unwrap();
        let placed = c.timeline.placed_overlays();
        assert_eq!(placed.len(), 3);
        for (i, p) in placed.iter().enumerate() {
            let video = p.overlay.video().unwrap();
            assert_eq!(video.playback_rate, Some(rate));
            assert_eq!(video.source_at(p.skip), 0.5 + [3., 0.5, 3.][i] * rate);
            assert_eq!((p.start, p.end), (i as f64, i as f64 + 1.));
        }
    }
}

#[test]
fn replay_does_not_restore_a_hidden_tail_over_a_reordered_shot() {
    let mut c = example();
    edit(
        &mut c,
        json!([{
            "op":"add","from_frame":0,"duration_frames":180,
            "item":{"kind":"video","material_id":2,"source_start_frame":15,"playback_rate":0}
        }]),
    )
    .unwrap();
    c.timeline.clips[1].end -= 2.;
    assert_eq!(c.timeline.duration(), 4.);
    run(&mut c, "keep", &[(0, 60), (90, 30)]).unwrap();
    let spans: Vec<_> = c
        .timeline
        .placed_overlays()
        .into_iter()
        .map(|p| (p.start, p.end))
        .collect();
    assert_eq!(spans, [(0., 2.), (2., 3.)]);
}

#[test]
fn jumps_through_video_and_audio_account_for_previous_head_trim_exactly_once() {
    let mut c = example();
    let ids = edit(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":120,"item":{"kind":"video","material_id":1,"source_start_frame":15,"opacity":0.75}},
        {"op":"add","from_frame":0,"duration_frames":120,"item":{"kind":"audio","audio_id":3,"fade_in_frames":15,"fade_out_frames":15}},
        {"op":"add","from_frame":0,"duration_frames":120,"item":{"kind":"text","text":"repeat"}}
    ])).unwrap();
    c.timeline.clips[0].start += 0.5;
    run(&mut c, "keep", &[(75, 30), (0, 30), (60, 30)]).unwrap();
    let t = &c.timeline;
    let audio = t.placed_audio();
    assert_eq!(audio.len(), 3);
    assert_eq!(audio[0].item.id, ids[1]);
    assert_eq!(audio[0].item.clip_id, t.clips[0].id);
    assert_eq!(audio[0].item.start, 2.0);
    assert_eq!(audio[0].item.source_start, 3.0);
    assert_eq!((audio[0].item.fade_in, audio[0].item.fade_out), (0.0, 0.5));
    assert_eq!((audio[1].item.fade_in, audio[1].item.fade_out), (0.5, 0.0));
    assert_eq!(audio[1].skip, 0.5);
    assert_eq!(audio[2].item.source_start, 2.5);
    assert_eq!((audio[2].item.fade_in, audio[2].item.fade_out), (0.0, 0.0));
    let overlays = t.placed_overlays();
    assert_eq!(overlays.len(), 6);
    let mut elements = HashSet::new();
    for i in 0..3 {
        let frame = &overlays[i];
        assert_eq!((frame.start, frame.end), (i as f64, i as f64 + 1.0));
        let video = frame.overlay.video().unwrap();
        assert_eq!(video.opacity, 0.75);
        assert_eq!(
            video.source_start + frame.skip,
            audio[i].item.source_start + audio[i].skip + 0.5
        );
        let text = json!(overlays[i + 3].overlay);
        assert_eq!(text["element"]["content"], "repeat");
        assert!(elements.insert(text["element"]["id"].as_u64().unwrap()));
    }
    changes::check_ids(t).unwrap();
    changes::check_tracks(t).unwrap();
    assert_eq!(Timeline::parse(&t.to_json()).unwrap(), *t);
}

#[test]
fn exact_fractional_boundaries_and_snapshot_rate_survive_main_track_changes() {
    let mut c = example();
    c.fps = 29.97;
    for media in c.sources.materials.values_mut() {
        media.fps = c.fps;
    }
    c.timeline.clips[0].start = 2.005;
    let original = c.timeline.clips.clone();
    run(&mut c, "split", &[(30, 30), (60, 120)]).unwrap();
    assert_eq!(c.timeline.clips.len(), 3);
    assert_eq!(c.timeline.clips[0].end, 2.005 + 30.0 / 29.97);
    assert_eq!(c.timeline.clips[1].end, original[0].end);
    assert_eq!(c.timeline.clips[2], original[1]);
    assert_eq!(c.view(0, 100, None)["main_duration_frames"], 180);

    let mut c = example();
    c.sources.materials.get_mut(&1).unwrap().fps = 60.0;
    c.fps = 60.0;
    run(&mut c, "keep", &[(120, 60), (240, 120)]).unwrap();
    assert_eq!(shots(&c), [(2, 1.0, 2.0), (2, 3.0, 5.0)]);
    assert_eq!(c.fps, 30.0);
    assert_eq!(c.view(0, 100, None)["main_duration_frames"], 90);
}

#[test]
fn unsafe_cuts_fail_instead_of_damaging_hidden_items_fades_or_tracks() {
    let mut c = example();
    edit(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":60,"item":{"kind":"audio","audio_id":3,"fade_in_frames":30}},
        {"op":"add","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"first"}},
        {"op":"add","from_frame":30,"duration_frames":30,"item":{"kind":"text","text":"next"}}
    ])).unwrap();
    let original = c.timeline.clone();
    assert!(run(&mut c, "remove", &[(0, 15)])
        .unwrap_err()
        .contains("fade"));
    assert_eq!(c.timeline, original);
    c.timeline.tracks[0].items[0].start = 4.0;
    assert!(run(&mut c, "keep", &[(60, 120)])
        .unwrap_err()
        .contains("hidden"));
    c.timeline.tracks[0].items[0].start = 2.5;
    assert!(run(&mut c, "split", &[(60, 30)])
        .unwrap_err()
        .contains("overlap"));
    c.timeline.tracks[0].items[0].duration = 10.0;
    assert!(run(&mut c, "remove", &[(150, 30)])
        .unwrap_err()
        .contains("extend"));
    c.timeline.clips[1].id = c.timeline.clips[0].id.clone();
    assert!(run(&mut c, "split", &[(60, 30)])
        .unwrap_err()
        .contains("duplicate"));
}

#[test]
fn schema_and_parser_reject_ambiguous_stale_empty_or_unbounded_plans() {
    let (_, _, schema) = super::super::definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "cut_project_ranges")
        .unwrap();
    assert_eq!(
        schema["required"],
        json!(["id", "revision", "mode", "ranges"])
    );
    assert_eq!(schema["properties"]["dry_run"]["default"], true);
    assert_eq!(schema["properties"]["ranges"]["maxItems"], MAX_EDITS);
    assert_eq!(
        schema["properties"]["ranges"]["items"]["additionalProperties"],
        false
    );
    let mut args = json!({"id":1,"revision":"stale","mode":"keep","ranges":[{"from_frame":0,"duration_frames":30}]});
    assert_eq!(
        apply(&mut example(), &mut Request::parse(&args).unwrap(), true).unwrap_err(),
        STALE
    );
    args["ranges"][0]["clip_id"] = json!("other");
    assert!(Request::parse(&args).is_err());
    for (mode, ranges) in [
        ("keep", vec![]),
        ("rip", vec![(0, 30)]),
        ("split", vec![(0, 0)]),
        ("remove", vec![(0, 100), (90, 90)]),
        ("keep", vec![(60, 121)]),
        ("split", vec![(0, 1)]),
        ("remove", vec![(u32::MAX, u32::MAX)]),
        ("keep", vec![(0, 30); MAX_EDITS + 1]),
    ] {
        let mut c = example();
        let before = c.timeline.clone();
        assert!(
            run(&mut c, mode, &ranges).is_err(),
            "accepted {mode} {ranges:?}"
        );
        assert_eq!(c.timeline, before);
    }
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(1, 1.0); 6]);
    assert!(run(&mut c, "keep", &[(0, 180); MAX_EDITS]).is_err());
}
