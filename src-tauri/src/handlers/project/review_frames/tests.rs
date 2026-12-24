use super::*;

fn slides(seconds: &[u32]) -> Timeline {
    let clips: Vec<_> = seconds
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "id":format!("c{i}"), "material_id":7, "start":0, "end":s
            })
        })
        .collect();
    let items: Vec<_> = seconds.iter().enumerate().map(|(i, s)| json!({
        "id":format!("h{i}"), "clip_id":format!("c{i}"), "kind":"text",
        "start":0, "duration":s, "element":{"fontSize":100, "x":960, "y":540, "content":format!("Title {i}")}
    })).collect();
    serde_json::from_value(json!({"clips":clips,"tracks":[{"id":"headlines","items":items}]}))
        .unwrap()
}

fn story_flags(t: &Timeline) -> Vec<Value> {
    story::flags(t, 30., |id| id == 7)
}

#[test]
fn runs_are_consecutive_and_layout_is_independent_of_pacing() {
    assert!(story_flags(&slides(&[2, 2])).is_empty());
    let mut t = slides(&[2, 3, 4, 4, 4]);
    t.tracks[0].items[3].keyframes = serde_json::from_value(json!([
        {"frame":0}, {"frame":30,"dx":540}
    ]))
    .unwrap();
    let flags = story_flags(&t);
    assert_eq!(flags.len(), 2);
    assert_eq!(flags[0]["issue"], "repeated_layout");
    assert_eq!(flags[0]["clip_ids"], json!(["c0", "c1", "c2"]));
    assert_eq!(flags[0]["suggested_frames"], json!([30, 105, 210]));
    assert_eq!(flags[1]["issue"], "repeated_pacing");
    assert_eq!(flags[1]["clip_ids"], json!(["c2", "c3", "c4"]));
    assert_eq!(flags[1]["suggested_frames"], json!([210, 330, 450]));
    // Do not join the pairs across a recorded scene or a scene without a headline.
    t.clips[2].material_id = 9;
    assert!(story_flags(&t).is_empty());
    t.clips[2].material_id = 7;
    t.tracks[0].items.remove(2);
    assert!(story_flags(&t).is_empty());
}

#[test]
fn recorded_cuts_splits_and_linked_motion_are_not_slide_repetition() {
    let mut t = slides(&[3, 3, 3]);
    assert!(story::flags(&t, 30., |_| false).is_empty());
    t.clips[1].start = 3.;
    t.clips[1].end = 6.;
    t.tracks[0].items[1].start = 3.;
    assert!(story_flags(&t).is_empty());
    let mut t = slides(&[3, 3, 3]);
    t.tracks[0].items.push(
        serde_json::from_value(json!({
            "id":"linked","kind":"sticker","clip_id":"c0","start":0,"duration":9,
            "element":{"src":"motion:group","x":960,"y":300}
        }))
        .unwrap(),
    );
    assert!(story_flags(&t).is_empty());
}

#[test]
fn reading_uses_visible_text_not_hidden_time_or_whitespace() {
    let mut t = slides(&[2, 4]);
    t.clips[1].start = 2.;
    let text = &mut t.tracks[0].items[1];
    text.duration = 3.;
    let crate::project::OverlayContent::Text { element } = &mut text.content else {
        unreachable!()
    };
    element["content"] = json!("一二三四五\n六七八九十");
    assert!(story_flags(&t).is_empty());
    t.tracks[0].items[1].duration = 2.8;
    let flags = story_flags(&t);
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0]["issue"], "short_reading_time");
    assert_eq!(flags[0]["characters"], 10);
    assert_eq!(flags[0]["item_ids"], json!(["h1"]));
    assert_eq!(flags[0]["clip_ids"], json!(["c1"]));
    assert_eq!(flags[0]["suggested_frames"], json!([72]));
    t.tracks[0].items[1].duration = 1.;
    assert!(story_flags(&t).is_empty());
}

#[test]
fn absolute_frames_use_trimmed_anchors_and_can_extend_over_black() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":2,"end":2.25},
                 {"id":"b","material_id":2,"start":1,"end":1.25}],
        "tracks":[{"id":"v","items":[
            {"id":"pip","kind":"video","clip_id":"a","material_id":3,
             "start":1.8,"duration":0.9,"source_start":0.5,
             "element":{"x":900,"y":400,"width":400}},
            {"id":"trimmed","kind":"sticker","clip_id":"a","start":2.5,
             "duration":1,"element":{}}
        ]}]
    }))
    .unwrap();
    let scene = |frame| Scene::plan(&timeline, &[frame], 10.).unwrap().remove(0);
    assert_eq!(scene(2).main.unwrap().material, 1);
    let mut cut = scene(3);
    let samples = cut.samples().collect::<Vec<_>>();
    assert_eq!(samples[0].material, 2);
    assert!((samples[0].time - 1.05).abs() < 1e-6);
    assert_eq!(samples[1].material, 3);
    assert!((samples[1].time - 1.).abs() < 1e-6);
    assert!(scene(5).main.is_none());
    assert_eq!(scene(6).layers.len(), 1);
    assert_eq!(frame_at(timeline.duration(), 10.), 7);
    assert!(scene(7).layers.is_empty());
}

#[test]
fn effects_need_no_asset_and_composite_in_track_order_on_any_canvas() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0.2,"end":1}],
        "tracks":[
            {"id":"a1","items":[{"id":"dip","kind":"sticker","clip_id":"a","start":0,"duration":0.8,
                "element":{"kind":"sticker","rotation":0,"flip":false,"src":"effect:flash"}}]},
            {"id":"a2","items":[{"id":"mask","kind":"sticker","clip_id":"a","start":0.2,"duration":2,
                "element":{"kind":"sticker","rotation":0,"flip":false,"src":"effect:spotlight",
                "x":480,"y":270,"effect":{"width":400,"height":200,"opacity":0.6}}}]}
        ]
    })).unwrap();
    assert_eq!(timeline.duration(), timeline.main_duration());
    let mut scenes = Scene::plan(&timeline, &[5, 2, 0, 6], 10.).unwrap();
    for (scene, expected) in scenes.iter_mut().zip([0.25, 1., 0.75, 0.]) {
        // Use a black synthetic background; no sample or sticker decoder.
        scene.main = None;
        assert_eq!(scene.samples().count(), 0);
        for (w, h) in [(320, 180), (180, 320), (200, 200)] {
            let mut picture = scene
                .picture(
                    (w, h),
                    &mut composition::Review::default(),
                    None,
                    0.,
                    &mut |_| panic!("unexpected sticker"),
                    &|| false,
                )
                .unwrap();
            let luma = picture.luma().unwrap();
            let center = luma[((h / 4) * w + w / 4) as usize] as f32;
            assert!((center - 255. * expected).abs() < 2.);
            assert!((luma[0] as f32 - center * 0.4).abs() < 2.);
            assert_eq!(luma.first(), luma.last());
        }
    }
}

#[test]
fn shape_review_uses_the_artwork_pose_and_uniform_scale_without_loading_a_sticker() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":2}],
        "tracks":[{"id":"t","items":[{
            "id":"dot","kind":"sticker","clip_id":"a","start":0,"duration":1,
            "element":{"id":1,"kind":"sticker","src":"shape:ellipse","x":960,"y":540,
                "rotation":0,"size":160,"aspect":1,"flip":false,
                "shape":{"fill":"#FFFFFF","radius":0}},
            "keyframes":[{"frame":0},{"frame":8,"dx":320,"scale":0.5,"opacity":0.5}]
        }]}]
    }))
    .unwrap();
    let mut scene = Scene::plan(&timeline, &[8], 10.).unwrap().remove(0);
    scene.main = None;
    for (w, h) in [(1920, 1080), (1080, 1920)] {
        let mut picture = scene
            .picture(
                (w, h),
                &mut composition::Review::default(),
                None,
                0.,
                &mut |_| panic!("shape fetched as an asset"),
                &|| false,
            )
            .unwrap();
        let pixels = picture.luma().unwrap();
        let x = w / 2 + w / 6;
        let y = h / 2;
        let radius = w / 48;
        let at = |x, y| pixels[(y * w + x) as usize];
        assert!((125..=130).contains(&at(x, y)));
        assert_eq!(at(w / 2, y), 0);
        assert_eq!(at(x + radius + 2, y), 0);
        assert_eq!(at(x, y + radius + 2), 0);
        assert_eq!(at(x, y + radius - 3), at(x, y));
    }
}

#[test]
fn replay_review_scales_hidden_head_and_elapsed_time_and_preserves_crop() {
    for rate in [0., 0.25, 4.] {
        let timeline: Timeline = serde_json::from_value(json!({
            "clips":[{"id":"a","material_id":1,"start":2,"end":4}],
            "tracks":[{"id":"v","items":[{
                "id":"r","kind":"video","clip_id":"a","material_id":2,
                "start":1.5,"duration":4,"source_start":3,"playback_rate":rate,"volume":0,
                "crop":{"left":0.5,"right":1,"top":0,"bottom":1},
                "element":{"x":720,"y":540,"width":480}
            }]}]
        }))
        .unwrap();
        assert_eq!(timeline.duration(), 2.);
        let scenes = Scene::plan(&timeline, &[15, 0, 20], 10.).unwrap();
        for (i, elapsed) in [(0, 2.), (1, 0.5)] {
            let Layer::Video(_, _, Some(crop), sample) = &scenes[i].layers[0] else {
                panic!("expected cropped replay");
            };
            assert_eq!(crop.left, 0.5);
            assert_eq!(sample.time, 3. + rate * elapsed);
        }
        assert!(scenes[2].layers.is_empty());
    }
}

#[test]
fn review_samples_motion_on_the_untrimmed_grid_in_any_order() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":2,"end":4}],
        "tracks":[{"id":"v","items":[{
            "id":"zoom","kind":"video","clip_id":"a","material_id":1,
            "start":1.8,"duration":1,"source_start":1.8,
            "element":{"x":720,"y":540,"width":2880},
            "motion":{"from_x":960,"from_y":540,"from_width":1920,
                      "ease_in_frames":4,"ease_out_frames":2}
        }]}]
    }))
    .unwrap();
    let scenes = Scene::plan(&timeline, &[7, 2, 0, 8], 10.).unwrap();
    let sample = |i: usize| {
        let Layer::Video(p, _, _, sample) = &scenes[i].layers[0] else {
            panic!("expected a video");
        };
        (p.x, p.width, sample.time)
    };
    assert_eq!(sample(0), (960., 1920., 2.7));
    assert_eq!(sample(1), (720., 2880., 2.2));
    assert_eq!(sample(2), (840., 2400., 2.));
    assert!(scenes[3].layers.is_empty());
}

#[test]
fn artwork_review_uses_the_original_span_after_a_trim_even_in_reverse_order() {
    let mut timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0.1,"end":2}],
        "tracks":[{"id":"t","items":[{
            "id":"s","kind":"sticker","clip_id":"a","start":0,"duration":1,"animation":"rise",
            "element":{"id":1,"kind":"sticker","x":960,"y":540,"rotation":0,
                "size":100,"aspect":1,"flip":false,"src":"builtin:1f600"}
        }]}]
    }))
    .unwrap();
    let at = |timeline: &Timeline, frame| {
        let scenes = Scene::plan(timeline, &[frame], 30.).unwrap();
        let Layer::Artwork(_, pose, ..) = &scenes[0].layers[0] else {
            panic!("expected artwork");
        };
        *pose
    };
    assert!(Scene::plan(&timeline, &[27], 30.).unwrap()[0]
        .layers
        .is_empty());
    assert_eq!(at(&timeline, 26).dy, -20.);
    assert_eq!(at(&timeline, 3).opacity, 1.);
    assert_eq!(at(&timeline, 0).dy, 9.);
    assert_eq!(at(&timeline, 0).opacity, 4. / 7.);
    timeline.tracks[0].items[0].animation = crate::project::ArtworkAnimation::Pop;
    assert!(at(&timeline, 0).scale > 1.);
    assert_eq!(at(&timeline, 26).scale, 0.92);
    timeline.tracks[0].items[0].duration = 5. / 30.;
    timeline.tracks[0].items[0].start = 0.1;
    assert_eq!(at(&timeline, 2).opacity, 1.);
    timeline.tracks[0].items[0].duration = 2. / 30.;
    assert_eq!(at(&timeline, 0).opacity, 1.);

    let layer = &mut timeline.tracks[0].items[0];
    layer.start = 0.;
    layer.duration = 1.;
    layer.keyframes = serde_json::from_value(json!([
        {"frame":0,"dx":-160,"dy":80,"scale":0.5,"opacity":0,"easing":"ease"},
        {"frame":12},{"frame":16,"dx":40}
    ]))
    .unwrap();
    assert_eq!(at(&timeline, 26).dx, 40.);
    assert_eq!(at(&timeline, 11).dx, 20.);
    let pose = at(&timeline, 0);
    assert_eq!((pose.dx, pose.dy), (-135., 67.5));
    assert_eq!((pose.scale, pose.opacity), (0.578125, 0.15625));
    timeline.tracks[0].items[0].duration = 16. / 30.;
    assert!(Scene::plan(&timeline, &[0], 30.).is_err());
}

#[test]
fn reveal_uses_the_untrimmed_start_and_holds_the_full_raster() {
    let motion = crate::project::ArtworkAnimation::Reveal
        .motion(-0.2, 2., 30.)
        .unwrap();
    assert_eq!(motion.pose(0).reveal, 7. / 18.);
    assert_eq!(motion.pose(11).reveal, 1.);
    assert_eq!(motion.pose(59).reveal, 1.);
    assert_eq!(motion.pose(59).opacity, 0.2);
}

#[test]
fn trimmed_motion_review_tracks_elapsed_time_even_in_reverse() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0.25,"end":4}],
        "tracks":[{"id":"v","items":[{
            "id":"motion","kind":"sticker","clip_id":"a","start":0,"duration":3,
            "element":{"id":1,"kind":"sticker","src":"motion:counter","size":640,
                "x":960,"y":540,"rotation":0,"aspect":4,"flip":false,
                "motion":{"theme":"orbit","seconds":2,"to":200}}
        }]}]
    }))
    .unwrap();
    let scenes = Scene::plan(&timeline, &[24, 0, 11, 66], 24.).unwrap();
    for (scene, frame) in scenes.iter().zip([30, 6, 17]) {
        let Layer::Motion(_, elapsed, _) = &scene.layers[0] else {
            panic!("expected motion")
        };
        assert_eq!(*elapsed, frame as f64 / 24.);
    }
    assert!(scenes[3].layers.is_empty());
}

#[test]
fn only_exposed_recordings_contribute_motion_docks() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":3}],
        "tracks":[{"id":"v","items":[{
            "id":"readout","kind":"sticker","clip_id":"a","start":0,"duration":3,
            "element":{"id":1,"kind":"sticker","src":"motion:counter","size":420,
                "x":960,"y":540,"rotation":-35,"aspect":4,"flip":false,
                "motion":{"theme":"orbit","seconds":2,"to":200}}
        }]}]
    }))
    .unwrap();
    let layout = Layout::new((2560, 1080), true);
    let jpeg = PreviewFrame::solid(layout.size, "#999999")
        .unwrap()
        .jpeg()
        .unwrap();
    let inspect = |canvas, backdrop_from| {
        let mut scenes = Scene::plan(&timeline, &[60, 30, 15, 0], 30.).unwrap();
        for scene in &mut scenes {
            let sample = scene.main.as_mut().unwrap();
            sample.jpeg.clone_from(&jpeg);
            sample.canvas = canvas;
            scene.backdrop = scene.frame >= backdrop_from;
        }
        render(
            timeline.clone(),
            scenes,
            30.,
            layout,
            Path::new(""),
            None,
            || false,
        )
        .unwrap()
        .2
    };
    let clean = inspect(false, 90);
    assert_eq!(
        clean["motion_docks"],
        json!([{
            "id":"readout", "evaluated_frames":[0,15,30,60],
            "independent_samples":4, "suggested_dock":"top-left"
        }])
    );
    assert_eq!(inspect(true, 90)["motion_docks"], json!([]));
    assert_eq!(inspect(false, 0)["motion_docks"], json!([]));
    let mixed = inspect(false, 60);
    assert_eq!(mixed["motion_docks"][0]["reason"], "mixed_background");
    assert!(mixed["motion_docks"][0]["suggested_dock"].is_null());
}

#[test]
fn bounded_portrait_and_cancelled_render() {
    assert_eq!(Layout::new((2160, 3840), false).size, (540, 960));
    let layout = Layout::new((160, 90), false);
    assert_eq!(layout.size, (160, 90));
    let portrait = Layout::new((2160, 3840), true);
    assert_eq!(portrait.size, (180, 320));
    let sheets = portrait.sheets(&(0..26).collect::<Vec<_>>());
    assert_eq!(sheets[0]["columns"], 6);
    assert_eq!(sheets[0]["rows"], 4);
    assert_eq!(sheets[1], json!({"columns":2,"rows":1,"frames":[24,25]}));
    let timeline = Timeline::from_materials(&[(1, 1.)]);
    let scenes = Scene::plan(&timeline, &[0], 30.).unwrap();
    let result = render(timeline, scenes, 30., layout, Path::new(""), None, || true);
    assert_eq!(result.unwrap_err(), "Preview cancelled");
}

#[test]
fn active_unsupported_artwork_fails_instead_of_returning_an_incomplete_picture() {
    let root = tempfile::tempdir().unwrap();
    for file in [
        "../private.mp4",
        "https://example.org/stream",
        "/etc/passwd",
    ] {
        assert!(saved_export::local_path(root.path(), file).is_err());
    }
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":1}],
        "tracks":[{"id":"t","items":[
            {"id":"s","kind":"sticker","clip_id":"a","start":0.5,"duration":1,
             "element":{"id":1,"kind":"sticker","x":960,"y":540,"rotation":0,
                "size":100,"aspect":1,"flip":false,"src":"https://example.org/sticker.png"}}
        ]}]
    }))
    .unwrap();
    assert!(Scene::plan(&timeline, &[0], 10.).unwrap()[0]
        .layers
        .is_empty());
    let scenes = Scene::plan(&timeline, &[10], 10.).unwrap();
    let layout = Layout::new((160, 90), false);
    let result = render(timeline, scenes, 10., layout, root.path(), None, || false);
    assert!(result.unwrap_err().contains("贴纸库"));
}

#[cfg(feature = "headless")]
async fn layered_project(root: &Path) -> (State, i64, String) {
    use std::fs;

    let mut state = crate::state::test_state(root).await;
    let output = output_dir(&state).await;
    fs::create_dir_all(&output).unwrap();
    for (file, fixture) in [
        ("black.mp4", "tests/video/subtitle-black.mp4"),
        (
            "pip.mp4",
            "crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4",
        ),
    ] {
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture),
            output.join(file),
        )
        .unwrap();
        let video = serde_json::from_value(json!({
            "id":0,"room_id":"1","cover":"","file":file,"note":"","length":1,"size":12048,
            "status":0,"bvid":"","title":"Clip","desc":"","tags":"","area":0,"created_at":"",
            "platform":"bilibili","duration":0
        }))
        .unwrap();
        state.db.add_video(&video).await.unwrap();
    }
    let timeline = json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":1},
                 {"id":"b","material_id":2,"start":0.1,"end":0.6}],
        "tracks":[{"id":"video","items":[
            {"id":"v","kind":"video","clip_id":"a","material_id":2,
             "start":0.2,"duration":0.3,"source_start":0.4,"opacity":0.9,
             "element":{"x":1520,"y":220,"width":480,"rotation":12}}
        ]},{"id":"title","items":[
            {"id":"t","kind":"text","clip_id":"a","start":0.2,"duration":0.3,
             "element":{"id":1,"kind":"text","x":360,"y":200,"rotation":0,
                "content":"AI","font":"","fontSize":110,"bold":true,"align":"center",
                "fill":"#FFFFFF","strokeWidth":0,"shadow":false}}
        ]},{"id":"stickers","items":[
            {"id":"s","kind":"sticker","clip_id":"a","start":0.2,"duration":0.3,
             "element":{"id":2,"kind":"sticker","x":960,"y":540,"rotation":0,
                "size":280,"aspect":1,"flip":true,"src":"builtin:1f600"}}
        ]}],
        "subtitles":[{"id":"sub","clip_id":"a","start":0.2,"end":0.5,"text":"Saved"}],
        "danmu":true,"render_settings":{"resolution":"1080p"}
    })
    .to_string();
    let row = serde_json::from_value(json!({
        "id":0,"room_id":"1","platform":"bilibili","title":"Review","note":"","cover":"",
        "timeline":timeline,"profile":"","status":0,"bvid":"","created_at":"","updated_at":"saved"
    }))
    .unwrap();
    let id = state.db.add_project(&row).await.unwrap().id;
    state.readonly = true;
    (state, id, timeline)
}

#[test]
fn dark_incoming_frames_offer_valid_review_windows_not_automatic_trims() {
    let coverage = json!({"cut_frames":[30,90,200,300,499,509]});
    let dark = json!([29, 90, 91, 215, 316, 499, 509]);
    let windows = window::dark_cut_windows(&coverage, &dark, 30., 510);
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["from_frame"], 90);
    assert_eq!(windows[1]["from_frame"], 200);
    assert_eq!(windows[0]["duration_frames"], 110);
    assert_eq!(windows[2]["duration_frames"], 10);
    for value in windows {
        let request: Window = serde_json::from_value(value).unwrap();
        request.select(30., 510).unwrap();
    }
    assert!(window::dark_cut_windows(&Value::Null, &dark, 30., 510).is_empty());
    assert!(window::dark_cut_windows(&coverage, &json!([29, 509]), 30., 510).is_empty());
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn saved_preview_draws_each_visible_layer_and_preserves_business_data() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let (state, id, timeline) = layered_project(root.path()).await;
    let output = output_dir(&state).await;
    let detail = |frames| preview_project_frames(&state, id, Request::Explicit(frames), None);
    let automatic = |page| preview_project_frames(&state, id, Request::Automatic(page), None);
    for invalid in [vec![], vec![0; 6], vec![0, 90], vec![u64::MAX]] {
        assert!(detail(invalid).await.is_err());
    }
    let frames = vec![30, 18, 0, 18, 12];
    let review = detail(frames.clone()).await.unwrap();
    let response = &review["response"];
    assert_eq!(response["project_id"], id);
    assert_eq!(response["frames"], json!(frames));
    assert_eq!(response["fps"], 60.);
    assert_eq!(response["duration_frames"], 90);
    assert_eq!(response["width"], 960);
    assert_eq!(response["height"], 540);
    assert_eq!(response["layout_review"]["dark_center_frames"], json!([0]));
    assert_eq!(response["layout_review"]["artwork_flags"], json!([]));
    assert!(response["warnings"].to_string().contains("Danmu"));
    let parts = review["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 5);
    assert_eq!(parts[0], parts[2]); // black at t=0 and the exclusive end
    assert_eq!(parts[1], parts[3]); // caller order, including duplicates
    assert_ne!(parts[0], parts[4]); // inclusive start
    assert_eq!(parts[1]["mimeType"], "image/jpeg");
    let jpeg = STANDARD.decode(parts[1]["data"].as_str().unwrap()).unwrap();
    assert!(jpeg.starts_with(&[0xff, 0xd8]) && jpeg.len() <= 1024 * 1024);

    // Decode independently and check the four non-overlapping areas on the
    // otherwise black frame. A raw material JPEG would miss all four.
    let input = root.path().join("preview.jpg");
    let png = root.path().join("check.png");
    fs::write(&input, jpeg).unwrap();
    ffmpeg_utils::normalize_image_to_png(&input, &png)
        .await
        .unwrap();
    let image = resvg::tiny_skia::Pixmap::decode_png(&fs::read(png).unwrap()).unwrap();
    let bright = |x0: u32, x1: u32, y0: u32, y1: u32| {
        (y0..y1).any(|y| {
            (x0..x1).any(|x| {
                let pixel = image
                    .pixel(x * image.width() / 1920, y * image.height() / 1080)
                    .unwrap();
                pixel.red().max(pixel.green()).max(pixel.blue()) > 100
            })
        })
    };
    assert!(bright(200, 500, 80, 320), "title");
    assert!(bright(1300, 1740, 100, 340), "PiP");
    assert!(bright(820, 1100, 400, 680), "sticker");
    assert!(bright(600, 1320, 800, 1070), "subtitle");
    assert!(!bright(50, 150, 500, 600), "black main track");

    let next = detail(vec![60]).await.unwrap();
    assert_ne!(next["parts"][0], parts[0], "main track switches at the cut");

    let auto = automatic(0).await.unwrap();
    let page = &auto["response"];
    assert_eq!(
        page["revision"],
        crate::project::timeline_revision(id, &timeline, 60.)
    );
    assert_eq!(page["revision"], response["revision"]);
    assert_eq!(page["width"], 320);
    assert_eq!(page["height"], 180);
    assert_eq!(page["next_page"], Value::Null);
    assert_eq!(page["total_pages"], 1);
    assert_eq!(page["coverage"]["cut_frames"], json!([60]));
    assert_eq!(page["coverage"]["overlays_on_page"], 3);
    assert_eq!(page["coverage"]["overlap_starts"], json!([12]));
    assert!(page["warnings"].to_string().contains("Danmu"));
    assert_eq!(auto["parts"].as_array().unwrap().len(), 1);
    let sheet = &page["sheets"][0];
    assert_eq!(sheet["frames"], page["frames"]);
    let frames = sheet["frames"].as_array().unwrap();
    assert_eq!(page["frame_count"], frames.len());
    assert!(frames
        .windows(3)
        .any(|w| w == [json!(59), json!(60), json!(61)]));
    assert!(automatic(1).await.is_err());

    // Check the metadata's tile order against decoded pixels, including
    // isolated drawing and subtitles on the first frame of the overlap.
    let data = STANDARD
        .decode(auto["parts"][0]["data"].as_str().unwrap())
        .unwrap();
    assert!(data.starts_with(&[0xff, 0xd8]) && data.len() <= 1024 * 1024);
    let grid = root.path().join("grid.png");
    fs::write(&input, data).unwrap();
    ffmpeg_utils::normalize_image_to_png(&input, &grid)
        .await
        .unwrap();
    let grid = resvg::tiny_skia::Pixmap::decode_png(&fs::read(grid).unwrap()).unwrap();
    let columns = sheet["columns"].as_u64().unwrap() as u32;
    let width = columns * 320;
    let height = sheet["rows"].as_u64().unwrap() as u32 * 180;
    // normalize_image_to_png scales the whole sheet to a 512px box.
    assert_eq!(grid.width().max(grid.height()), 512);
    assert!((grid.width() * height).abs_diff(grid.height() * width) <= width.max(height));
    let tile_bright = |frame: u64, y0: u32, y1: u32| {
        let slot = frames.iter().position(|f| f == frame).unwrap() as u32;
        (y0..y1).any(|y| {
            (110..210).any(|x| {
                let p = grid
                    .pixel(
                        (slot % columns * 320 + x) * grid.width() / width,
                        (slot / columns * 180 + y) * grid.height() / height,
                    )
                    .unwrap();
                p.red().max(p.green()).max(p.blue()) > 100
            })
        })
    };
    assert!(!tile_bright(11, 0, 180));
    assert!(tile_bright(12, 65, 115), "sticker");
    assert!(tile_bright(12, 135, 179), "subtitle");

    let saved = state.db.get_project(id).await.unwrap();
    assert_eq!(saved.timeline, timeline);
    assert_eq!(saved.updated_at, "saved");
    assert_eq!(state.db.get_video(1).await.unwrap().duration, 0.);
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(fs::read_dir(output).unwrap().count(), 2);
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn window_sheet_follows_saved_and_draft_pixels_in_row_order() {
    use crate::mcp::tools::{call, call_with_preview, Caller, PreviewSlot, ProjectPreview};

    let root = tempfile::tempdir().unwrap();
    let (mut state, id, timeline) = layered_project(root.path()).await;
    let name = "preview_project_frames";
    let mut args = json!({"id":id,"window":{"from_frame":3,"duration_frames":43,"max_frames":8}});
    let saved = call(&state, name, args.clone()).await.unwrap();
    let view = &saved["response"];
    assert_eq!(view["frames"], json!([3, 9, 15, 21, 27, 33, 39, 45]));
    assert_eq!(view["duration_frames"], 90);
    assert_eq!(view["frame_count"], 8);
    assert_eq!(view["window"]["duration_frames"], 43);
    assert_eq!(view["window"]["last_frame"], 45);
    assert_eq!(
        view["window"]["sample_seconds"],
        json!([0.05, 0.15, 0.25, 0.35, 0.45, 0.55, 0.65, 0.75])
    );
    assert_eq!(
        view["sheets"],
        json!([{"columns":4,"rows":2,"frames":view["frames"]}])
    );
    assert!(view.get("page").is_none());
    assert!(view["warnings"].to_string().contains("not video"));
    let deltas = &view["window"]["change_hint"]["mean_abs_luma_delta"];
    assert_eq!(deltas.as_array().unwrap().len(), 7);
    assert_eq!(deltas[0], 0.);
    assert!(deltas[1].as_f64().unwrap() > 1.);
    assert!(deltas[4].as_f64().unwrap() > 1.);
    assert_eq!(saved["parts"].as_array().unwrap().len(), 1);
    assert_eq!(saved["parts"][0]["mimeType"], "image/jpeg");
    let jpeg = STANDARD
        .decode(saved["parts"][0]["data"].as_str().unwrap())
        .unwrap();
    let pixels = PreviewFrame::new((1280, 360), Some(&jpeg))
        .unwrap()
        .luma()
        .unwrap();
    // The overlays appear only on frames 12..30 and span a row boundary.
    for tile in 0..8 {
        let origin = tile / 4 * 180 * 1280 + tile % 4 * 320;
        let bright = (0..180).any(|row| {
            let start = origin + row * 1280;
            pixels[start..start + 320].iter().any(|&luma| luma > 100)
        });
        assert_eq!(bright, (2..=4).contains(&tile), "tile {tile}");
    }

    // Reuse the same window on a staged cut without the overlays. The saved
    // revision stays untouched, and external callers cannot use the slot.
    state.readonly = false;
    let mut draft: Value = serde_json::from_str(&timeline).unwrap();
    draft["tracks"] = json!([]);
    draft["subtitles"] = json!([]);
    let slot = PreviewSlot::default();
    slot.stage(
        "trial",
        &mut json!({"id":id,"revision":view["revision"],"fps":view["fps"]}),
        &ProjectPreview {
            timeline: draft.to_string(),
            edited_ids: vec![],
        },
    );
    args["preview_id"] = json!("trial");
    assert!(call(&state, name, args.clone()).await.is_err());
    let cache = crate::agent::DanmuCache::default();
    let (trial, _) = call_with_preview(&state, name, args, Caller::Assistant(&cache, &slot))
        .await
        .unwrap();
    assert_eq!(trial["response"]["preview_id"], "trial");
    assert_eq!(trial["response"]["base_revision"], view["revision"]);
    assert!(trial["response"].get("revision").is_none());
    assert_eq!(
        trial["response"]["window"]["change_hint"]["near_static_pairs"],
        7
    );
    assert_ne!(saved["parts"], trial["parts"]);
    assert_eq!(state.db.get_project(id).await.unwrap().timeline, timeline);
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(
        std::fs::read_dir(output_dir(&state).await).unwrap().count(),
        2
    );
}
