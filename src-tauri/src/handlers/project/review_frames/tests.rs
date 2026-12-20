use super::*;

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
    let result = render(timeline, scenes, 30., layout, Path::new(""), || true);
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
    let result = render(timeline, scenes, 10., layout, root.path(), || false);
    assert!(result.unwrap_err().contains("贴纸库"));
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn saved_preview_draws_each_visible_layer_and_preserves_business_data() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(root.path()).await;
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
    for invalid in [vec![], vec![0; 6], vec![0, 90], vec![u64::MAX]] {
        assert!(preview_project_frames(&state, id, invalid).await.is_err());
    }
    let frames = vec![30, 18, 0, 18, 12];
    let review = preview_project_frames(&state, id, frames.clone())
        .await
        .unwrap();
    let response = &review["response"];
    assert_eq!(response["project_id"], id);
    assert_eq!(response["frames"], json!(frames));
    assert_eq!(response["fps"], 60.);
    assert_eq!(response["duration_frames"], 90);
    assert_eq!(response["width"], 960);
    assert_eq!(response["height"], 540);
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

    let next = preview_project_frames(&state, id, vec![60]).await.unwrap();
    assert_ne!(next["parts"][0], parts[0], "main track switches at the cut");

    let auto = auto_preview(&state, id, 0).await.unwrap();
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
    assert!(auto_preview(&state, id, 1).await.is_err());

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
