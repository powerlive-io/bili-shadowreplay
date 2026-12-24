use super::*;
use crate::task::TaskManager;
use std::{fs, sync::Arc, time::Duration};

async fn low_fps_project(root: &Path) -> (State, i64) {
    let state = crate::state::test_state(root).await;
    let output = root.join("output");
    fs::create_dir_all(&output).unwrap();
    let file = output.join("clip.mp4");
    fs::write(
        &file,
        include_bytes!("../../../tests/video/subtitle-black.mp4"),
    )
    .unwrap();
    state
        .db
        .add_video(
            &serde_json::from_value(json!({
                "id":0,"room_id":"1","cover":"","file":"clip.mp4","note":"","length":1,"size":12048,
                "status":0,"bvid":"","title":"Clip","desc":"","tags":"","area":0,"created_at":"",
                "platform":"bilibili","duration":1.1
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let project = call(&state, "create_project", json!({"material_ids":[1]}))
        .await
        .unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    (state, id)
}

#[tokio::test]
async fn script_only_project_needs_no_material_and_roundtrips_as_editable_layers() {
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(root.path()).await;
    let mut args = json!({"material_ids":[],"title":"Letters","story":{"theme":"paper","resolution":"square",
        "scenes":[{"layout":"opening","label":"Sky","title":"Moon","body":"The first line.","seconds":3},
                  {"layout":"closing","title":"Night","art":"none","seconds":4}]}});
    state.readonly = true;
    assert!(call(&state, "create_project", args.clone()).await.is_err());
    state.readonly = false;
    args["material_ids"] = json!([1]);
    assert!(call(&state, "create_project", args.clone()).await.is_err());
    args["material_ids"] = json!([]);
    args["story"]["scenes"][0]["art"] = json!("file:///tmp/foo");
    assert!(call(&state, "create_project", args.clone()).await.is_err());
    assert!(state.db.get_all_videos().await.unwrap().is_empty());
    assert!(state.db.get_projects().await.unwrap().is_empty());
    args["story"]["scenes"][0]["art"] = json!("moon");
    let made = call(&state, "create_project", args.clone()).await.unwrap();
    let id = &made["project"]["id"];
    assert_eq!(made["project"]["scenes"][1]["from_frame"], 90);
    let view = call(&state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(view["fps"], 30.);
    assert_eq!(view["items"].as_array().unwrap().len(), 8);
    let title = view["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["element"]["content"] == "Moon")
        .unwrap();
    assert_eq!(title["keyframes"].as_array().unwrap().len(), 4);
    let changed = call(
        &state,
        "edit_project_composition",
        json!({"id":id,"revision":view["revision"],"dry_run":false,
        "edits":[{"op":"update","id":title["id"],"item":{"kind":"text","text":"Dawn"}}]}),
    )
    .await
    .unwrap();
    assert_eq!(changed["items"][0]["element"]["content"], "Dawn");
    let preview = call(
        &state,
        "preview_project_frames",
        json!({"id":id,"frames":[30,120]}),
    )
    .await
    .unwrap();
    assert_eq!(preview["response"]["duration_frames"], 210);
    assert_eq!(preview["parts"].as_array().unwrap().len(), 2);
    assert!(call(&state, "create_project", args).await.is_ok());
    assert_eq!(state.db.get_all_videos().await.unwrap().len(), 1);
    assert_eq!(state.db.get_projects().await.unwrap().len(), 2);
}

#[tokio::test]
async fn export_project_preflights_then_queues_a_saved_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let (mut state, id) = low_fps_project(root.path()).await;
    let output = root.path().join("output");
    let file = output.join("clip.mp4");
    let args = json!({"id":id});
    let schema = definitions(false)
        .into_iter()
        .find(|t| t["name"] == "export_project")
        .unwrap();
    assert_eq!(schema["inputSchema"]["required"], json!(["id"]));
    assert_eq!(schema["inputSchema"]["additionalProperties"], false);
    assert_eq!(schema["annotations"]["readOnlyHint"], false);
    assert_eq!(schema["annotations"]["destructiveHint"], false);
    for invalid in [
        json!({}),
        json!({"id":"1"}),
        json!({"id":id,"path":"bad.mp4"}),
        json!({"id":id,"code":"bad"}),
        json!({"id":id,"timeline":{}}),
    ] {
        assert!(call(&state, "export_project", invalid).await.is_err());
    }
    state.readonly = true;
    assert!(call(&state, "export_project", args.clone()).await.is_err());
    state.readonly = false;

    let saved = state.db.get_project(id).await.unwrap();
    let mut timeline = json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":1,"volume":0.5}],
        "subtitles":[{"id":"s","clip_id":"a","start":0.2,"end":0.8,"text":"Test"}],
        "tracks":[{"id":"pip","items":[{"id":"v","kind":"video","clip_id":"a","material_id":1,
            "start":0,"duration":0.5,"source_start":0,"element":{"x":300,"y":300,"width":480}}]},
            {"id":"stickers","items":[{"id":"i","kind":"sticker","clip_id":"a","start":0,"duration":1,
                "element":{"id":1,"kind":"sticker","src":"builtin:missing","x":960,"y":540,
                    "size":240,"aspect":1,"rotation":15,"flip":false}}]}],
        "audio_tracks":[{"id":"sound","items":[{"id":"m","kind":"material","material_id":1,
            "clip_id":"a","start":0.1,"duration":0.5,"volume":0.3}]}],
        "danmu":true,
        "render_settings":{"priority":"quality","codec":"h264","bitrate_kbps":1000}
    });
    let mut invalid = timeline.clone();
    invalid["subtitle_style"] = json!({"assStyle":"[Events]\nDialogue: injected"});
    let invalid = invalid.to_string();
    assert!(state
        .db
        .replace_project_timeline(id, &saved.timeline, &invalid, "invalid")
        .await
        .unwrap());
    let err = call(&state, "export_project", args.clone())
        .await
        .unwrap_err();
    assert!(err.contains("字幕"), "{err}");
    let unsupported = timeline.to_string();
    assert!(state
        .db
        .replace_project_timeline(id, &invalid, &unsupported, "first")
        .await
        .unwrap());
    let err = call(&state, "export_project", args.clone())
        .await
        .unwrap_err();
    assert!(err.contains("未知的内置贴纸"), "{err}");
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(state.task_manager.queue_size().await, 0);

    fs::create_dir_all(output.join("cover_stickers")).unwrap();
    fs::write(
        output.join("cover_stickers/1-ab.png"),
        include_bytes!("../../ffmpeg/native_overlay/tests/translucent.png"),
    )
    .unwrap();
    timeline["tracks"][1]["items"][0]["element"]["src"] = json!("custom:1-ab.png");
    fs::write(
        crate::material::danmu_path(&file),
        r#"[{"type":"danmu","ts":200,"content":"Go"}]"#,
    )
    .unwrap();
    let snapshot = timeline.to_string();
    assert!(state
        .db
        .replace_project_timeline(id, &unsupported, &snapshot, "saved")
        .await
        .unwrap());
    let pending = call(&state, "export_project", args.clone()).await.unwrap();
    assert_eq!(state.task_manager.queue_size().await, 1);
    let task = json!({"id":pending["task_id"]});
    let cancelled = call(&state, "cancel_task", task).await.unwrap();
    assert_eq!(cancelled["task"]["status"], "cancelled");
    assert!(cancelled["task"]["metadata"].get("result").is_none());

    let mut manager = TaskManager::new();
    manager.start();
    state.task_manager = Arc::new(manager);
    let started = call(&state, "export_project", args).await.unwrap();
    assert_ne!(started["download"], pending["download"]);
    let download = started["download"].as_str().unwrap();
    assert!(download.starts_with(&format!("exports/{id}/")));
    let path = state.temp_storage.root().join(download);
    assert_eq!(Path::new(started["path"].as_str().unwrap()), path);
    let row = state.db.get_project(id).await.unwrap();
    assert_eq!(row.timeline, snapshot);
    assert_eq!(row.updated_at, "saved");

    let task = wait_for_export(&state, &started).await;
    assert_eq!(
        task["task"]["metadata"]["result"],
        json!({"path":path, "download":download})
    );
    let rendered = ffmpeg_utils::extract_video_metadata(&path).await.unwrap();
    assert_eq!((rendered.width, rendered.height), (160, 90));
    assert!(!rendered.audio_codec.is_empty());
    state.readonly = true;
    let audio = call(
        &state,
        "review_export_audio",
        json!({"task_id":started["task_id"]}),
    )
    .await
    .unwrap();
    assert_eq!(audio["project_id"], id);
    assert_eq!(audio["source"], "exported_mp4");
    assert_eq!(audio["sample_rate_hz"], 48000);
    assert!(audio["coverage"]["analyzed_seconds"].as_f64().unwrap() > 0.9);
    assert!(!audio.to_string().contains(download));
}

async fn wait_for_export(state: &State, started: &Value) -> Value {
    let task = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let task = call(state, "get_task", json!({"id":started["task_id"]}))
                .await
                .unwrap();
            if !matches!(
                task["task"]["status"].as_str(),
                Some("pending" | "processing")
            ) {
                break task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(task["task"]["status"], "success", "{task}");
    task
}

#[tokio::test]
async fn empty_danmaku_preserves_project_fps_and_material_upload_source_fps() {
    use crate::handlers::project::{
        get_project_frame_rate, material_danmu_video, project_upload_video, ProjectFrameRate,
    };

    async fn video_fps(path: &Path) -> f64 {
        ffmpeg_utils::extract_video_metadata(path)
            .await
            .unwrap()
            .fps
    }

    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("output");
    fs::create_dir_all(&output).unwrap();
    // This cue covers frames at 60 fps but none at the fixture's 10 fps.
    fs::write(
        output.join("clip.srt"),
        "1\n00:00:00,010 --> 00:00:00,040\nTest\n\n",
    )
    .unwrap();
    let (mut state, id) = low_fps_project(root.path()).await;
    let mut manager = TaskManager::new();
    manager.start();
    state.task_manager = Arc::new(manager);
    let args = json!({"id":id});
    call(
        &state,
        "update_project_output_settings",
        json!({"id":id,"danmu":true,
            "render_settings":{"priority":"quality","codec":"h264","bitrate_kbps":1000}}),
    )
    .await
    .unwrap();
    let saved = state.db.get_project(id).await.unwrap().timeline;
    let timeline = crate::project::Timeline::parse(&saved).unwrap();
    assert!(timeline.danmu && timeline.has_visible_subtitles());
    let ProjectFrameRate::Rate(fps) =
        get_project_frame_rate(state.clone(), vec![1], timeline.danmu, None)
            .await
            .unwrap()
    else {
        panic!("expected the editor's export frame rate");
    };
    assert_eq!(fps, 60.0);
    let composition = call(&state, "get_project_composition", args.clone())
        .await
        .unwrap();
    assert_eq!(composition["fps"], fps);

    // No sidecar: saved export must prepare the cue on the project grid.
    let started = call(&state, "export_project", args).await.unwrap();
    wait_for_export(&state, &started).await;
    let path = Path::new(started["path"].as_str().unwrap());
    assert_eq!(video_fps(path).await, fps);
    assert_eq!(state.db.get_project(id).await.unwrap().timeline, saved);

    // A sidecar exists now, but its only message is outside the clip.
    fs::write(
        crate::material::danmu_path(&output.join("clip.mp4")),
        r#"[{"type":"danmu","ts":2000,"content":"outside"}]"#,
    )
    .unwrap();
    let uploads = output.join("uploads");
    let ass = crate::ffmpeg::project_subtitle_ass(&timeline, fps).unwrap();
    let (path, done) = project_upload_video(&state, "project", id, ass, vec![], &uploads.join("1"))
        .await
        .unwrap();
    done.unwrap().await.unwrap().unwrap();
    assert_eq!(video_fps(&path).await, fps);
    let (path, done) = material_danmu_video(
        &state,
        "material",
        1,
        &uploads.join("2"),
        timeline.render_settings,
    )
    .await
    .unwrap();
    done.unwrap().await.unwrap().unwrap();
    assert_eq!(video_fps(&path).await, 10.0);
}
