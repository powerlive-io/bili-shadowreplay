use super::*;

pub(super) fn example() -> Composition {
    let mut timeline = Timeline::from_materials(&[(1, 4.0), (2, 5.0)]);
    timeline.clips[0].start = 2.0;
    timeline.clips[1].start = 1.0;
    timeline.subtitle_style = Some(json!({"font":"Keep me"}));
    let mut sources = Sources::default();
    for id in 1..=2 {
        sources.materials.insert(
            id,
            Media {
                fps: 30.0,
                duration: 5.0,
                dimensions: (1920, 1080),
                has_audio: id == 2,
            },
        );
    }
    sources.audio.insert(3, 4.0);
    sources
        .stickers
        .insert("1f600".into(), ("builtin:1f600".into(), 1.0));
    Composition {
        id: 1,
        saved: timeline.to_json(),
        timeline,
        sources,
        fps: 30.0,
        output: PathBuf::new(),
    }
}

pub(super) fn apply(c: &mut Composition, edits: Value) -> Result<Vec<String>, String> {
    let edits = serde_json::from_value(edits).map_err(|e| e.to_string())?;
    let ids = changes::apply(&mut c.timeline, c.fps, &c.sources, edits)?;
    c.sources.validate(&c.timeline, Some(&ids), c.fps)?;
    Ok(ids)
}

#[test]
fn schema_advertises_the_editor_kinds_but_no_unstructured_input() {
    let (_, _, schema) = definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "edit_project_composition")
        .unwrap();
    assert_eq!(schema["required"], json!(["id", "revision", "edits"]));
    assert_eq!(schema["properties"]["dry_run"]["default"], true);
    let edit = &schema["properties"]["edits"]["items"];
    assert_eq!(edit["additionalProperties"], false);
    let kinds: Vec<_> = edit["properties"]["item"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            assert_eq!(item["additionalProperties"], false);
            item["properties"]["kind"]["enum"][0].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        kinds,
        ["clip", "text", "sticker", "video", "audio", "subtitle", "zoom"]
    );
    assert!(BUILTINS.contains("1f600"));
    assert!(!BUILTINS.contains("../1f600"));
}

#[test]
fn punch_in_uses_the_playing_source_without_echo_or_crossing_a_cut() {
    let mut c = example();
    let zoom = json!({"op":"add","from_frame":75,"duration_frames":30,
        "item":{"kind":"zoom","scale":1.5,"focus_x":1.0}});
    apply(&mut c, json!([zoom])).unwrap();
    let p = &c.timeline.placed_overlays()[0];
    let v = p.overlay.video().unwrap();
    assert_eq!(p.start, 2.5);
    assert_eq!(v.source_start, 1.5);
    assert_eq!(v.material_id, 2);
    assert_eq!(v.volume, 0.0);
    assert_eq!(
        (v.element.width, v.element.x, v.element.y),
        (2880., 480., 540.)
    );
    assert!(apply(&mut c, json!([zoom])).is_err());
    let mut crossing = zoom;
    crossing["from_frame"] = json!(45);
    assert!(apply(&mut example(), json!([crossing])).is_err());
}

#[test]
fn bookend_titles_do_not_hide_an_unedited_middle_and_plain_splits_are_not_cuts() {
    let mut c = example();
    c.fps = 60.0;
    c.timeline = Timeline::from_materials(&[(1, 73.667)]);
    c.sources.materials.get_mut(&1).unwrap().duration = 74.0;
    apply(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":150,"item":{"kind":"text","text":"开头"}},
        {"op":"add","from_frame":4220,"duration_frames":170,"item":{"kind":"text","text":"收尾"}}
    ])).unwrap();
    let checks = c.editorial_checks();
    assert_eq!(checks["cuts"], 0);
    assert_eq!(checks["interior_graphics"], 0);
    assert_eq!(checks["longest_plain_from_frame"], 150);
    assert_eq!(checks["longest_plain_seconds"], 67.83);
    assert_eq!(checks["review_pacing"], true);

    c.timeline = Timeline::from_materials(&[(1, 10.0), (1, 20.0)]);
    c.timeline.clips[1].start = 10.0;
    assert_eq!(c.editorial_checks()["cuts"], 0);
    c.timeline.clips[1].start = 12.0;
    assert_eq!(c.editorial_checks()["cuts"], 1);
    assert_eq!(c.editorial_checks()["review_pacing"], false);
}

#[test]
fn packaging_does_not_improve_dialogue_coverage_or_break_up_a_long_take() {
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(2, 21.5), (1, 26.), (2, 8.)]);
    for media in c.sources.materials.values_mut() {
        media.duration = 30.;
    }
    let id = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&id, vec![(0., 20., "开场".into())]);
    let before = c.quality_checks();
    let edits = (0..11)
        .map(|i| {
            json!({"op":"add","from_frame":i*150,"duration_frames":60,
        "item":{"kind":"text","text":"咋这样".repeat(13),"font_size":32}})
        })
        .collect();
    apply(&mut c, Value::Array(edits)).unwrap();
    let after = c.quality_checks();
    assert_eq!(after["editorial"]["longest_shot_seconds"], 26.);
    assert_eq!(after["editorial"]["longest_shot_from_frame"], 645);
    assert_eq!(after["editorial"]["review_pacing"], true);
    assert_eq!(after["editorial"]["hard_to_read_count"], 11);
    assert!(
        after["editorial"]["longest_plain_seconds"]
            .as_f64()
            .unwrap()
            < 7.
    );
    assert_eq!(after["clips_without_cues"], before["clips_without_cues"]);
    assert_eq!(after["longest_uncaptioned_seconds"], 35.5);
}

#[test]
fn quality_checks_review_all_cues_and_report_only_auditable_facts() {
    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.subtitles = [(0.1, 1.0), (1.5, 2.5), (2.6, 3.0), (3.1, 4.5)]
        .into_iter()
        .enumerate()
        .map(|(i, (start, end))| crate::project::TimelineSubtitle {
            id: format!("s{i}"),
            clip_id: id.clone(),
            start,
            end,
            text: "字幕".into(),
            local_asr: None,
        })
        .collect();
    let view = c.view(0, 1, None);
    let checks = &view["quality_checks"];
    assert_eq!(checks["visible_subtitles"], 3);
    assert_eq!(checks["truncated_subtitles"], 2);
    assert_eq!(checks["truncated_cue_examples"], json!(["s1", "s3"]));
    assert_eq!(checks["clips_without_original_sound"], json!([id]));
    assert_eq!(checks["frames_past_main_video"], 0);
}

#[test]
fn truncation_requires_a_whole_lost_project_frame_on_either_edge() {
    for fps in [24., 30000. / 1001., 60., 120.] {
        let mut c = example();
        c.fps = fps;
        let id = c.timeline.clips[0].id.clone();
        c.timeline.set_clip_subtitles(
            &id,
            vec![
                (2. - 1. / 300., 2.5, "入点差 3.3 ms".into()),
                (2.5, 4. + 1. / 300., "出点差 3.3 ms".into()),
                (2. - 0.95 / fps, 4. + 0.95 / fps, "不足一帧".into()),
                (2. - 1. / fps, 3., "缺首帧".into()),
                (3., 4. + 1.1 / fps, "缺尾帧".into()),
            ],
        );
        let checks = c.quality_checks();
        assert_eq!(checks["visible_subtitles"], 5);
        assert_eq!(checks["truncated_subtitles"], 2, "fps={fps}");
        assert_eq!(
            checks["truncated_cue_examples"],
            json!([c.timeline.subtitles[3].id, c.timeline.subtitles[4].id])
        );
    }
}

#[test]
fn local_draft_count_covers_all_pages_and_ignores_hidden_cues() {
    use crate::project::LocalAsr;

    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![
            (2., 3., "编辑原文".into()),
            (3., 4., "本地草稿".into()),
            (4., 5., "隐藏".into()),
        ],
    );
    c.timeline.subtitles[2].local_asr = Some(LocalAsr::TokenFiltered);
    assert_eq!(c.quality_checks()["local_asr_cues"], 0);
    c.timeline.subtitles[1].local_asr = Some(LocalAsr::Unscored);
    let view = c.view(0, 1, None);
    assert_eq!(view["quality_checks"]["local_asr_cues"], 1);
}

#[test]
fn sequences_use_project_frames_and_persist_editor_elements_and_sources() {
    let mut c = example();
    let ids = apply(&mut c, json!([
        {"op":"add","from_frame":45,"duration_frames":60,"item":{"kind":"text","text":"你好","style":"yellow","position":{"y":100}}},
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"sticker","sticker_id":"1f600"}},
        {"op":"add","from_frame":60,"duration_frames":60,"item":{"kind":"video","material_id":1,"source_start_frame":30,"opacity":0.7,"volume":0}},
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"subtitle","text":"切换"}},
        {"op":"add","from_frame":150,"duration_frames":60,"item":{"kind":"audio","audio_id":3,"volume":0.5,"fade_in_frames":15,"fade_out_frames":30}},
        {"op":"add","from_frame":120,"duration_frames":30,"item":{"kind":"audio","material_id":2}}
    ])).unwrap();
    assert_eq!(Timeline::parse(&c.timeline.to_json()).unwrap(), c.timeline);
    let view = c.view(0, 100, None);
    assert_eq!(view["duration_frames"], 210);
    assert_eq!(view["main_duration_frames"], 180);
    assert_eq!(view["items"][0]["id"], ids[2]); // video below lettering
    assert_eq!(view["items"][0]["source_start_frame"], 30);
    assert_eq!(view["items"][1]["start"], 3.5);
    assert_eq!(view["items"][1]["element"]["fill"], "#FFE14D");
    assert_eq!(view["items"][2]["element"]["src"], "builtin:1f600");
    assert_ne!(
        view["items"][1]["element"]["id"],
        view["items"][2]["element"]["id"]
    );
    for index in [1, 2] {
        let element = &view["items"][index]["element"];
        serde_json::from_value::<native_overlay::cover::Element>(element.clone()).unwrap();
    }
    let cue = &c.timeline.subtitles[0];
    assert_eq!(cue.clip_id, c.timeline.clips[1].id);
    assert_eq!((cue.start, cue.end), (1.0, 2.0));
    let audio = &c.timeline.audio_tracks[0].items[0];
    assert_eq!(
        (audio.fade_in, audio.fade_out, audio.volume),
        (0.5, 1.0, 0.5)
    );
    assert_eq!(c.timeline.audio_tracks.len(), 1);
    assert_eq!(c.view(5, 1, None)["items"][0]["id"], ids[3]);

    let before = c.timeline.clone();
    apply(&mut c, json!([
        {"op":"update","id":ids[0],"item":{"kind":"text","text":"改字"}},
        {"op":"remove","id":ids[1]},
        {"op":"update","id":ids[3],"from_frame":0,"duration_frames":30,"item":{"kind":"subtitle"}},
        {"op":"update","id":ids[4],"item":{"kind":"audio","volume":1.5}}
    ])).unwrap();
    assert_eq!(c.timeline.clips, before.clips);
    assert_eq!(c.timeline.subtitle_style, before.subtitle_style);
    assert_eq!(c.timeline.tracks[0], before.tracks[0]);
    assert_eq!(c.timeline.tracks.len(), 2);
    assert_eq!(c.timeline.subtitles[0].clip_id, c.timeline.clips[0].id);
    let element = &c.view(0, 10, None)["items"][1]["element"];
    assert_eq!(element["content"], "改字");
    assert_eq!(element["y"], 100.0);
    assert_eq!(element["fill"], "#FFE14D");
    assert_eq!(c.timeline.audio_tracks[0].items[0].fade_out, 1.0);
}

#[test]
fn clip_changes_move_anchors_and_retime_without_touching_hidden_cues() {
    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![(2.0, 2.5, "hidden".into()), (3.0, 4.0, "visible".into())],
    );
    let before = c.timeline.subtitles.clone();
    apply(&mut c, json!([
        {"op":"update","id":id,"duration_frames":30,"item":{"kind":"clip","index":1,"source_start_frame":90,"volume":0.25}},
        {"op":"add","from_frame":120,"duration_frames":30,"item":{"kind":"text","text":"final clip"}}
    ])).unwrap();
    let view = c.view(0, 20, None);
    assert_eq!(view["clips"][1]["from_frame"], 120);
    assert_eq!(view["clips"][1]["volume"], 0.25);
    assert_eq!(view["items"][0]["clip_id"], id);
    assert_eq!(view["items"][1]["hidden"], true);
    assert_eq!(view["items"][2]["from_frame"], 120);
    assert_eq!(c.timeline.subtitles, before);
}

#[test]
fn moving_a_trimmed_item_keeps_the_visible_source_and_preserves_other_tracks() {
    let mut c = example();
    let ids = apply(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":60,"item":{"kind":"video","material_id":1}},
        {"op":"add","from_frame":0,"duration_frames":60,"item":{"kind":"audio","audio_id":3}}
    ])).unwrap();
    c.timeline.clips[0].start += 1.0;
    let view = c.view(0, 10, None);
    assert_eq!(view["items"][0]["skip_frames"], 30);
    assert_eq!(view["items"][1]["skip_frames"], 30);
    apply(&mut c, json!([
        {"op":"update","id":ids[0],"from_frame":45,"duration_frames":30,"item":{"kind":"video","width":400}},
        {"op":"update","id":ids[1],"from_frame":45,"duration_frames":30,"item":{"kind":"audio","source_start_frame":15}}
    ])).unwrap();
    let moved = c.view(0, 10, None);
    assert_eq!(moved["items"][0]["source_start_frame"], 30);
    assert_eq!(moved["items"][1]["source_start_frame"], 15);
    assert_eq!(moved["items"][1]["skip_frames"], 0);
    assert_eq!(moved["items"][0]["clip_id"], c.timeline.clips[1].id);
}

#[test]
fn fractional_fps_roundtrips_frames_without_quantizing_the_original_cut() {
    let mut c = example();
    c.fps = 29.97;
    c.timeline.clips[0].start = 2.005;
    let clips = c.timeline.clips.clone();
    apply(&mut c, json!([
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"video","material_id":1}}
    ])).unwrap();
    let view = c.view(0, 10, None);
    assert_eq!(view["items"][0]["from_frame"], 60);
    assert_eq!(view["items"][0]["duration_frames"], 30);
    assert_eq!(view["items"][0]["clip_id"], clips[1].id);
    assert_eq!(c.timeline.clips, clips);
}

#[test]
fn invalid_inputs_cannot_introduce_untrusted_values_or_invalid_ranges() {
    for item in [
        json!({"kind":"text","text":"ok","element":{"content":"other"}}),
        json!({"kind":"text","text":"ok","style":"url(file:///etc/passwd)"}),
        json!({"kind":"text","text":"ok","position":{"x":1921}}),
        json!({"kind":"text","text":"ok","font_size":801}),
        json!({"kind":"sticker","sticker_id":"../file.png"}),
        json!({"kind":"sticker","src":"data:image/svg+xml,anything"}),
        json!({"kind":"subtitle","text":"  "}),
        json!({"kind":"video","material_id":1,"opacity":1.1}),
        json!({"kind":"video","material_id":1,"source_start_frame":121}),
        json!({"kind":"video","material_id":99}),
        json!({"kind":"audio","material_id":1}), // no sound
        json!({"kind":"audio","audio_id":3,"material_id":2}),
        json!({"kind":"audio","audio_id":3,"source_start_frame":91}),
        json!({"kind":"audio","audio_id":3,"fade_in_frames":20,"fade_out_frames":11}),
        json!({"kind":"audio","audio_id":3,"volume":1.51}),
        json!({"kind":"audio","audio_id":3,"file":"/tmp/music.wav"}),
    ] {
        let edits = json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}]);
        assert!(apply(&mut example(), edits).is_err(), "accepted {item}");
    }
    for edit in [
        json!({"op":"add","from_frame":50,"duration_frames":20,"item":{"kind":"subtitle","text":"crosses cut"}}),
        json!({"op":"add","from_frame":180,"duration_frames":30,"item":{"kind":"text","text":"past end"}}),
        json!({"op":"add","from_frame":0.5,"duration_frames":30,"item":{"kind":"text","text":"fraction"}}),
        json!({"op":"add","id":"chosen","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"x"}}),
        json!({"op":"remove","id":"missing"}),
        json!({"op":"update","id":"missing","item":{"kind":"clip","index":0}}),
    ] {
        assert!(
            apply(&mut example(), json!([edit])).is_err(),
            "accepted {edit}"
        );
    }
    assert!(Request::deserialize(&json!({"id":1,"edits":[]})).is_err());
    assert!(
        Request::deserialize(&json!({"id":1,"revision":"old","edits":[],"timeline":{}})).is_err()
    );
}

#[test]
fn edits_refuse_duplicate_ids_or_track_collisions() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([
            {"op":"add","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"first"}},
            {"op":"add","from_frame":30,"duration_frames":30,"item":{"kind":"text","text":"next"}}
        ]),
    )
    .unwrap();
    assert!(apply(
        &mut c,
        json!([
            {"op":"update","id":ids[1],"from_frame":29,"duration_frames":30,"item":{"kind":"text"}}
        ])
    )
    .unwrap_err()
    .contains("overlap"));
    c.timeline.tracks[0].items[1].id.clone_from(&ids[0]);
    assert!(apply(&mut c, json!([{"op":"remove","id":ids[0]}]))
        .unwrap_err()
        .contains("duplicate"));
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn dry_run_and_failed_or_stale_plans_never_change_the_saved_timeline() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = PathBuf::from(&state.config.read().await.output);
    std::fs::create_dir_all(&output).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
    std::fs::copy(fixture, output.join("clip.mp4")).unwrap();
    let video = serde_json::from_value(json!({
        "id":0, "file":"clip.mp4", "room_id":"42", "cover":"", "note":"",
        "length":5, "duration":5.45, "size":1024, "status":1, "bvid":"", "title":"clip",
        "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"bilibili"
    }))
    .unwrap();
    let material = state.db.add_video(&video).await.unwrap();
    let project = crate::handlers::project::create_project(
        state.clone(),
        String::new(),
        String::new(),
        String::new(),
        vec![material.id],
    )
    .await
    .unwrap()
    .project;
    let id = project.id;
    let view = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(view["fps"], 60.0);
    assert_eq!(view["main_duration_frames"], 327);
    let mut args = json!({"id":id, "revision":view["revision"], "edits":[
        {"op":"add","from_frame":10,"duration_frames":90,"item":{"kind":"sticker","sticker_id":"builtin:1f600"}}
    ]});
    let (preview, draft) = edit(&state, &args).await.unwrap();
    let draft = draft.unwrap();
    assert_eq!(preview["edited_ids"], json!(draft.edited_ids));
    assert_eq!(
        Timeline::parse(&draft.timeline).unwrap().tracks[0].items[0].id,
        draft.edited_ids[0]
    );
    assert!(preview.get("timeline").is_none());
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["revision"], view["revision"]);
    assert_eq!(preview["items"][0]["element"]["src"], "builtin:1f600");
    args["dry_run"] = json!(false);
    let mut bad = args.clone();
    bad["edits"]
        .as_array_mut()
        .unwrap()
        .push(json!({"op":"remove","id":"missing"}));
    assert!(edit(&state, &bad).await.is_err());
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        project.timeline
    );
    // Concurrent approvals of the same plan must not add two stickers.
    let (saved, draft) = match tokio::join!(edit(&state, &args), edit(&state, &args)) {
        (Ok(saved), Err(stale)) | (Err(stale), Ok(saved)) => {
            assert_eq!(stale, STALE);
            saved
        }
        other => panic!("Expected exactly one successful commit: {other:?}"),
    };
    assert!(draft.is_none());
    assert_ne!(saved["revision"], view["revision"]);
    assert_eq!(edit(&state, &args).await.unwrap_err(), STALE);
    let current = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(current["revision"], saved["revision"]);
    assert_eq!(current["items"], saved["items"]);
}
