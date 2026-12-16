use super::*;
use crate::task::TaskManager;
use std::{fs, sync::Arc, time::Duration};

#[tokio::test]
async fn export_project_preflights_then_queues_a_saved_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(root.path()).await;
    let output = root.path().join("output");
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

    let task = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let task = call(&state, "get_task", json!({"id":started["task_id"]}))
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
    assert_eq!(
        task["task"]["metadata"]["result"],
        json!({"path":path, "download":download})
    );
    let rendered = ffmpeg_utils::extract_video_metadata(&path).await.unwrap();
    assert_eq!((rendered.width, rendered.height), (160, 90));
    assert!(!rendered.audio_codec.is_empty());
}
