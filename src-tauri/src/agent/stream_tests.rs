use super::*;
use axum::{body::Body, http::HeaderMap, routing::post, Json, Router};
use futures::stream;
use std::{convert::Infallible, time::Duration};
use tokio::sync::Notify;

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn stop_and_steer_end_only_the_current_stream_without_cancelling_submitted_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    state.config.write().await.llm = LlmConfig::default()
        .with_settings(
            "custom".into(),
            Some("http://127.0.0.1:1/v1".into()),
            Some("fixture".into()),
            "fixture".into(),
        )
        .unwrap();
    let task = state
        .db
        .generate_task("generate_video_subtitle", "", "{}")
        .await
        .unwrap();
    state
        .db
        .update_task(&task.id, "processing", "转写中", None)
        .await
        .unwrap();
    for action in [Interrupt::Stop, Interrupt::Steer] {
        let request = serde_json::from_value(json!({"controllable":true,"messages":[
            {"role":"assistant","content":"请确认","toolCalls":[{"id":"voice","name":"generate_video_subtitle","args":{"id":130}}]},
            {"role":"tool","toolCallId":"voice","content":json!({"task_id":task.id,"status":"processing"}).to_string()}
        ]})).unwrap();
        let mut frames = agent_frames(state.clone(), request);
        let AgentFrame::Ready { token } = frames.recv().await.unwrap() else {
            panic!("missing ready")
        };
        // Waiting for an approved job happens before contacting the provider.
        // Wait for an actual task snapshot, not just the initial dispatch:
        // dropping the only SQLite :memory: connection during pool acquisition
        // destroys the fixture itself.
        assert!(matches!(
            frames.recv().await,
            Some(AgentFrame::Tool {
                running: true,
                progress: None,
                ..
            })
        ));
        assert!(matches!(
            frames.recv().await,
            Some(AgentFrame::Tool {
                running: true,
                progress: Some(_),
                ..
            })
        ));
        assert!(!interrupt_agent(
            state.clone(),
            "not-this-run".into(),
            action
        ));
        assert!(interrupt_agent(state.clone(), token.clone(), action));
        let response = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let AgentFrame::Done { response } = frames.recv().await.unwrap() {
                    break response;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(response.interrupted, Some(action));
        assert!(response.error.is_none());
        assert!(response.tool_calls.iter().all(|call| call.executed));
        assert!(frames.recv().await.is_none());
        assert!(!interrupt_agent(state.clone(), token, action));
        assert_eq!(
            state.db.get_task(&task.id).await.unwrap().status,
            "processing"
        );
    }
}

#[tokio::test]
async fn a_followup_can_change_the_selection_and_create_only_the_requested_project() {
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent as Event};
    let (_dir, state) = short_recording().await;
    let archive = json!({"platform":"bilibili","room_id":"123","live_id":"100000"});
    let messages: Vec<AgentMessage> = serde_json::from_value(json!([
        {"role":"assistant","content":"录播 100000 可以选 0.1 到 1 秒。"},
        {"role":"user","content":"改为 0.3 到 0.9 秒，只建工程。"}
    ]))
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let tool = BsrTool {
        state: state.clone(),
        frames: Some(tx),
        run: Arc::default(),
    };
    let mut params = archive;
    params["ranges"] = json!([{"start":0.3,"end":0.9}]);
    params["title"] = json!("互动");
    let model = MockCompletionModel::from_stream_turns(
        [
            Event::tool_call(
                "cut",
                "generate_materials",
                json!({"create_project":true,"clip_range_params":params}),
            ),
            Event::text("工程已创建，未做其他修改。"),
        ]
        .map(|event| [event, Event::final_response_with_total_tokens(2)]),
    );
    let builder = AgentBuilder::new(media::ChatModel(model.clone(), Some(tool.run.clone())));
    let (prompt, history) = prepare_chat(&messages).unwrap();
    let reply = complete_with(builder, PROMPT, prompt, history, Some(tool.clone()))
        .await
        .unwrap();
    assert_eq!(reply.output, "工程已创建，未做其他修改。");
    assert_eq!(model.request_count(), 2);
    let offered = &model.requests()[0].tools;
    assert!(offered.iter().any(|t| t.name == "generate_materials"));
    assert!(offered.iter().any(|t| t.name == "find_clip_candidates"));
    assert!(!offered.iter().any(|t| t.name == "plan_clip_edit"));
    let projects = state.db.get_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(state.db.get_all_videos().await.unwrap().len(), 1);
    {
        let calls = tool.run.lock_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "generate_materials");
        assert_eq!(
            calls[0].write_receipt.as_ref().unwrap()["project_id"],
            projects[0].id
        );
    }
    let mut text = String::new();
    while let Ok(frame) = rx.try_recv() {
        if let AgentFrame::Text { delta } = frame {
            text.push_str(&delta);
        }
    }
    assert_eq!(text, reply.output);
}

#[tokio::test]
async fn recorder_lookup_keeps_the_model_tool_future_small() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let tool = BsrTool {
        state: crate::state::test_state(dir.path()).await,
        run: Arc::default(),
        frames: Some(tx),
    };
    let definition = tools::agent_definitions(false)
        .find(|tool| tool.name == "get_recorder_list")
        .unwrap();
    let lookup = tool.call_action(&definition, json!({}));
    // Catch an inline dispatcher before polling the nested futures can abort
    // the entire test process on a Tokio worker's default 2 MiB stack.
    let bytes = std::mem::size_of_val(&lookup);
    assert!(bytes < 16 * 1024, "model tool future grew to {bytes} bytes");
    assert_eq!(lookup.await.unwrap()["count"], 0);
}

#[tokio::test]
async fn named_tools_validate_arguments_and_run_reads_without_approval() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    let backend = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let tools: std::collections::HashMap<_, _> = backend
        .named_tools()
        .into_iter()
        .map(|tool| (tool.name(), tool))
        .collect();
    let read = tools["get_accounts"].call("{}".into()).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read).unwrap(),
        json!({"accounts":[]})
    );
    // Validate nested options on both live calls and old saved cards.
    let invalid = json!({"id":1,"clips":[{"material_id":2,"path":"other.mp4"}]});
    assert!(tools["set_project_clips"]
        .call(invalid.to_string())
        .await
        .is_err());
    let error = confirm_agent_tool(backend.state.clone(), "set_project_clips".into(), invalid)
        .await
        .unwrap_err();
    assert!(error.contains("unknown argument path"), "{error}");
    // Formerly gated reads must actually attempt the operation, even if a
    // missing file means they fail. None should turn into a pending card.
    tools["get_uploads"].call("{}".into()).await.unwrap();
    assert!(tools["extract_video_frames"]
        .call(r#"{"video_id":123}"#.into())
        .await
        .is_err());
    assert!(tools["get_task"]
        .call(r#"{"id":"t","wait_seconds":31}"#.into())
        .await
        .is_err());
    let traces = backend.run.lock_calls();
    assert_eq!(traces.len(), 3);
    assert!(traces.iter().all(|trace| trace.executed));
    assert_eq!(traces[0].name, "get_accounts");
    assert_eq!(traces[1].name, "get_uploads");
    assert_eq!(traces[2].name, "extract_video_frames");
    assert!(traces[2].error.is_some());
    assert!(traces.iter().all(|trace| trace.write_receipt.is_none()));
}

#[tokio::test]
async fn project_creation_defers_automatic_cloud_recognition_but_material_only_jobs_still_ask() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    {
        let mut config = state.config.write().await;
        config.auto_subtitle = true;
        config.subtitle_generator_type = "moss".into();
    }
    let tool = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let definition = tools::agent_definitions(false)
        .find(|t| t.name == "generate_materials")
        .unwrap();
    let args = json!({"create_project":true, "clip_range_params":{
        "platform":"bilibili","room_id":"1","live_id":"100000","title":"互动","ranges":[{"start":5,"end":45}]
    }});
    assert!(!tool_plan::requires_approval(&tool.state, &definition.name, &args).await);
    let mut material_only = args;
    material_only["create_project"] = json!(false);
    let result = tool.call_action(&definition, material_only).await.unwrap();
    assert_eq!(result["awaiting_user_approval"], true);
    assert!(tool.run.lock_calls()[0].args.get("align_project").is_none());
    assert!(tool.state.db.get_tasks().await.unwrap().is_empty());
}

#[tokio::test]
async fn cloud_approval_defers_transcription_and_resumes_with_the_original_task() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    state.config.write().await.subtitle_generator_type = "moss".into();
    let backend = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let definition = tools::agent_definitions(false)
        .find(|tool| tool.name == "generate_video_subtitle")
        .unwrap();
    let pending = backend
        .call_action(&definition, json!({"id": 130}))
        .await
        .unwrap();
    assert_eq!(pending["started"], false);
    assert!(!backend.run.lock_calls()[0].executed);
    assert!(backend.state.db.get_tasks().await.unwrap().is_empty());

    let task = backend
        .state
        .db
        .generate_task("generate_video_subtitle", "", "{}")
        .await
        .unwrap();
    backend
        .state
        .db
        .update_task(
            &task.id,
            "success",
            "完成",
            Some(r#"{"result":{"video_id":130}}"#),
        )
        .await
        .unwrap();
    let mut messages: Vec<AgentMessage> = serde_json::from_value(json!([
        {"role":"assistant","content":"请确认","toolCalls":[{"id":"approve","name":"generate_video_subtitle","args":{"id":130}}]},
        {"role":"tool","toolCallId":"approve","content":json!({"task_id":task.id,"status":"processing"}).to_string()}
    ])).unwrap();
    backend.resume_approved(&mut messages).await;
    let outcome: Value = serde_json::from_str(&messages[1].content).unwrap();
    assert_eq!(outcome["result"]["video_id"], 130);
    assert_eq!(backend.state.db.get_tasks().await.unwrap().len(), 1);
    let calls = backend.run.lock_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].name, "get_task");
}

#[tokio::test]
async fn model_failure_keeps_the_completed_write_in_both_stream_and_response() {
    let app = Router::new().fallback(post(|Json(body): Json<Value>| async move {
        if body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool")
        {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                [("content-type", "application/json")],
                json!({"error":{"message":"model failed"}}).to_string(),
            );
        }
        let delta = json!({"tool_calls":[{"index":0,"id":"create","type":"function",
            "function":{"name":"create_project","arguments":"{\"material_ids\":[]}"}}]});
        let chunk =
            |delta, finish| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        (
            axum::http::StatusCode::OK,
            [("content-type", "text/event-stream")],
            format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                chunk(delta, Value::Null),
                chunk(json!({}), json!("tool_calls"))
            ),
        )
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    let request =
        serde_json::from_value(json!({"messages":[{"role":"user","content":"新建工程"}]})).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let response = run_chat_with_model(
        &state,
        request,
        Some(tx),
        LlmConnection {
            provider: LlmProvider::OpenAi,
            endpoint: &endpoint,
            api_key: "fixture",
        },
        "fixture",
    )
    .await
    .unwrap();
    server.abort();
    assert!(response.error.is_some());
    assert!(response.continuation_id.is_none());
    let projects = state.db.get_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    let receipt = json!({"project_id":projects[0].id});
    assert_eq!(json!(response)["toolCalls"][0]["writeReceipt"], receipt);
    let mut stages = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if let AgentFrame::Tool { call, running, .. } = frame {
            stages.push((running, call.write_receipt));
        }
    }
    assert_eq!(stages, [(true, None), (false, Some(receipt))]);
}

#[tokio::test]
async fn project_tools_write_then_read_the_same_timeline_without_a_client_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut backend = BsrTool {
        state: crate::state::test_state(dir.path()).await,
        run: Arc::default(),
        frames: None,
    };
    let tools: std::collections::HashMap<_, _> = backend
        .named_tools()
        .into_iter()
        .map(|tool| (tool.name(), tool))
        .collect();
    let created: Value = serde_json::from_str(
        &tools["create_project"]
            .call(r#"{"materialIds":[],"title":"Test"}"#.into())
            .await
            .unwrap(),
    )
    .unwrap();
    let id = &created["project"]["id"];
    assert!(id.is_number());
    let query = json!({"id": id});
    let read: Value =
        serde_json::from_str(&tools["get_project"].call(query.to_string()).await.unwrap()).unwrap();
    assert_eq!(read, created);
    assert_eq!(read["project"]["timeline"]["clips"], json!([]));
    assert!(backend.run.lock_calls().iter().all(|trace| trace.executed));
    assert!(tools["get_archives"]
        .call(r#"{"room_id":"1","platform":"bilibili","limit":9999,"offset":0}"#.into())
        .await
        .is_err());

    backend.state.readonly = true;
    let readonly = backend.named_tools();
    assert!(!readonly.iter().any(|tool| tool.name() == "create_project"));
    assert!(!readonly.iter().any(|tool| tool.name() == "delete_project"));
    assert!(readonly
        .iter()
        .any(|tool| tool.name() == "find_clip_candidates"));
    let read = readonly
        .iter()
        .find(|tool| tool.name() == "get_uploads")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read.call("{}".into()).await.unwrap()).unwrap(),
        json!({"uploads":[]})
    );
    assert!(tools::call(&backend.state, "delete_project", query.clone())
        .await
        .is_err());
    assert!(
        confirm_agent_tool(backend.state.clone(), "delete_project".into(), query)
            .await
            .is_err()
    );
    assert_eq!(backend.state.db.get_projects().await.unwrap().len(), 1);
}

#[tokio::test]
async fn edits_can_precede_subtitles_and_missing_cues_do_not_trigger_cloud_writes() {
    use std::{fs, path::Path};
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = std::path::PathBuf::from(&state.config.read().await.output);
    fs::create_dir_all(&output).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4"),
        output.join("example.mp4"),
    )
    .unwrap();
    let video = serde_json::from_value(json!({
        "id":0,"file":"example.mp4","room_id":"1","cover":"","note":"","length":5,
        "duration":5.45,"size":1024,"status":1,"bvid":"","title":"clip","desc":"",
        "tags":"","area":0,"created_at":"","platform":"bilibili"
    }))
    .unwrap();
    let material = state.db.add_video(&video).await.unwrap().id;
    let backend = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let tools: std::collections::HashMap<_, _> = backend
        .named_tools()
        .into_iter()
        .map(|t| (t.name(), t))
        .collect();
    let call = |name: &str, args: Value| tools[name].call(args.to_string());
    let created: Value = serde_json::from_str(
        &call("create_project", json!({"material_ids":[material]}))
            .await
            .unwrap(),
    )
    .unwrap();
    let id = created["project"]["id"].as_i64().unwrap();
    assert!(created.get("rough_subtitles").is_none());
    assert_eq!(backend.run.lock_calls().len(), 1);
    // A graphic is a standalone edit, even on a silent, untrimmed project.
    let read = || call("get_project_composition", json!({"id":id}));
    let initial: Value = serde_json::from_str(&read().await.unwrap()).unwrap();
    let titled: Value = serde_json::from_str(
        &call(
            "edit_project_composition",
            json!({
                "id":id, "revision":initial["revision"], "dry_run":false,
                "edits":[{"op":"add","from_frame":120,"duration_frames":30,
                    "item":{"kind":"text","text":"开场","position":{"y":100}}}]
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(titled["items"][0]["element"]["content"], "开场");
    assert_eq!(backend.run.lock_calls().len(), 3);
    let empty: Value = serde_json::from_str(
        &call("prepare_rough_subtitles", json!({"id":id}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(empty["visible_cues"], 0);
    assert_eq!(empty["missing_material_ids"], json!([material]));
    let view: Value = serde_json::from_str(&read().await.unwrap()).unwrap();
    let observed = json!({"id":id,"revision":view["revision"],"sync":[{
        "clip_id":view["clips"][0]["id"],"evidence":"visible_chat","observed_material_seconds":1.5
    }]});
    assert!(backend
        .check_highlight_evidence(&json!({"id":id}))
        .await
        .is_err());
    assert!(backend.check_highlight_evidence(&observed).await.is_err());
    call(
        "extract_video_frames",
        json!({"video_id":material,"max_frames":1,"timestamps":[0.2,1.5]}),
    )
    .await
    .unwrap();
    assert!(backend.check_highlight_evidence(&observed).await.is_err());
    call(
        "extract_video_frames",
        json!({"video_id":material,"timestamps":[1.5]}),
    )
    .await
    .unwrap();
    backend.check_highlight_evidence(&observed).await.unwrap();
    let cut = |revision: &Value| {
        call(
            "cut_project_ranges",
            json!({"id":id,"revision":revision,
        "mode":"remove","ranges":[{"from_frame":0,"duration_frames":30}],"dry_run":false}),
        )
    };
    let trimmed: Value = serde_json::from_str(&cut(&view["revision"]).await.unwrap()).unwrap();
    assert_eq!(trimmed["dry_run"], false);
    assert_eq!(trimmed["quality_checks"]["visible_subtitles"], 0);
    assert!(backend.state.db.get_tasks().await.unwrap().is_empty());
    fs::write(
        output.join("example.srt"),
        "1\n00:00:01,000 --> 00:00:02,500\n被保留的完整对白\n",
    )
    .unwrap();
    let ready: Value = serde_json::from_str(
        &call("prepare_rough_subtitles", json!({"id":id}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ready["visible_cues"], 1);
    assert_eq!(ready["imported_cues"], 1);
    assert!(ready["cues"][0]["text"]
        .as_str()
        .unwrap()
        .contains("完整对白"));
    let view: Value = serde_json::from_str(&read().await.unwrap()).unwrap();
    assert_eq!(view["items"][0]["from_frame"], 90);
    assert_eq!(view["items"][1]["from_frame"], 30);
    assert!(!json!(backend.run.lock_calls().as_slice())
        .to_string()
        .contains("完整对白"));
    assert_eq!(backend.state.db.get_projects().await.unwrap().len(), 1);
}

/// End-to-end local smoke: caller supplies short, spoken media and a model
/// installation, never an application database or writable business path.
#[tokio::test]
#[ignore = "Set ROUGH_SUBTITLES_TEST_MEDIA and ROUGH_SUBTITLES_TEST_CONFIG_DIR"]
async fn offline_agent_prepares_subtitles_on_copied_materials() {
    use std::{env, fs, path::PathBuf};
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(root.path()).await;
    state.resource_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = {
        let mut config = state.config.write().await;
        config.config_path = PathBuf::from(env::var_os("ROUGH_SUBTITLES_TEST_CONFIG_DIR").unwrap())
            .join("Conf.toml")
            .to_string_lossy()
            .into_owned();
        config.whisper_language = "zh".into();
        config.subtitle_generator_type = "moss".into();
        config.auto_subtitle = false;
        PathBuf::from(&config.output)
    };
    fs::create_dir_all(&output).unwrap();
    let mut ids = Vec::new();
    for (i, source) in
        env::split_paths(&env::var_os("ROUGH_SUBTITLES_TEST_MEDIA").unwrap()).enumerate()
    {
        let file = format!("clip{i}.mp4");
        let path = output.join(&file);
        fs::copy(source, &path).unwrap();
        let media = ffmpeg_utils::probe_local_media(&path).await.unwrap();
        let video = serde_json::from_value(json!({
            "id":0,"file":file,"room_id":"1","cover":"","note":"","length":media.duration as i64,
            "duration":media.duration,"size":1024,"status":1,"bvid":"","title":"test","desc":"",
            "tags":"","area":0,"created_at":"","platform":"bilibili"
        }))
        .unwrap();
        ids.push(state.db.add_video(&video).await.unwrap().id);
    }
    let backend = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let tools: std::collections::HashMap<_, _> = backend
        .named_tools()
        .into_iter()
        .map(|t| (t.name(), t))
        .collect();
    let created: Value = serde_json::from_str(
        &tools["create_project"]
            .call(json!({"material_ids":ids}).to_string())
            .await
            .unwrap(),
    )
    .unwrap();
    let id = &created["project"]["id"];
    let prep: Value = serde_json::from_str(
        &tools["prepare_rough_subtitles"]
            .call(json!({"id":id}).to_string())
            .await
            .unwrap(),
    )
    .unwrap();
    let view: Value = serde_json::from_str(
        &tools["get_project_composition"]
            .call(json!({"id":id}).to_string())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prep["local_cues"], view["quality_checks"]["local_asr_cues"]);
    let rhythm = tools::call(&backend.state, "analyze_material_rhythm", json!({"id":id}))
        .await
        .unwrap();
    let preview = tools::call(&backend.state, "preview_project_frames", json!({"id":id}))
        .await
        .unwrap();
    println!("offline: engine={} local_cues={} coverage={} dialogue gap={}s review frames={} cuts={} quiet candidates={}",
        prep["local_engine"],prep["local_cues"],prep["coverage"],view["quality_checks"]["longest_uncaptioned_seconds"],
        preview["response"]["frame_count"],preview["response"]["coverage"]["cuts_total"],rhythm["quiet_intervals"].as_array().unwrap().len());
    for row in prep["segments"].as_array().unwrap() {
        println!(
            "material {}: {} cues, {} of {}s with draft subtitles",
            row["material_id"], row["cue_count"], row["captioned_seconds"], row["clip_seconds"]
        );
    }
    assert_eq!(
        prep["local_cues"],
        view["quality_checks"]["visible_subtitles"]
    );
    assert!(prep["local_cues"].as_u64().unwrap() > 0);
    assert_eq!(view["revision"], preview["response"]["revision"]);
    assert!(backend.state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(fs::read_dir(output).unwrap().count(), ids.len());
}

#[tokio::test]
async fn editor_tools_run_in_the_requested_order_without_an_automatic_review_or_rewrite() {
    use crate::project::Timeline;
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent as Event};
    use std::{fs, path::Path};

    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = std::path::PathBuf::from(&state.config.read().await.output);
    fs::create_dir_all(&output).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4"),
        output.join("story.mp4"),
    )
    .unwrap();
    fs::write(
        output.join("story.danmu.json"),
        r#"[{"type":"danmu","ts":1300,"content":"精彩！"}]"#,
    )
    .unwrap();
    let video = serde_json::from_value(json!({
        "id":0, "file":"story.mp4", "room_id":"42", "cover":"", "note":"",
        "length":5, "duration":5.45, "size":1024, "status":1, "bvid":"", "title":"clip",
        "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"bilibili"
    }))
    .unwrap();
    let material = state.db.add_video(&video).await.unwrap();
    let mut timeline = Timeline::from_materials(&[(material.id, 4.5)]);
    timeline.clips[0].start = 0.5;
    let clip = timeline.clips[0].id.clone();
    // An existing unresolved tail, not a new cut through dialogue.
    timeline.set_clip_subtitles(&clip, vec![(4.0, 4.9, "反应".into())]);
    let rough = timeline.to_json();
    let project = serde_json::from_value(json!({
        "id":0,"room_id":"42","platform":"bilibili","title":"Test","note":"","cover":"",
        "timeline":rough,"profile":"","status":0,"bvid":"","created_at":"","updated_at":"before"
    }))
    .unwrap();
    let id = state.db.add_project(&project).await.unwrap().id;
    // Precompute deterministic arguments for the scripted model. Real tools
    // must reproduce this intermediate snapshot after trimming the original.
    let analysis = tools::call(&state, "analyze_material_rhythm", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(analysis["comments"][0]["text"], "精彩！");
    timeline.clips[0].start = 0.;
    assert!(state
        .db
        .replace_project_timeline(id, &rough, &timeline.to_json(), "initial")
        .await
        .unwrap());
    let before = tools::call(&state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    let mut cut = json!({"id":id,"mode":"keep","revision":before["revision"],
        "ranges":[{"from_frame":30,"duration_frames":240}]});
    let mut highlight = json!({"id":id,"revision":analysis["revision"],
        "comment_ids":[analysis["comments"][0]["comment_id"]],"duration_frames":120,
        "sync":[{"clip_id":clip,"reference_comment_id":analysis["comments"][0]["comment_id"],
            "evidence":"visible_chat","observed_project_frame":60}]});
    let save = |args: &mut Value| {
        args["dry_run"] = json!(false);
        args.clone()
    };
    let model = MockCompletionModel::from_stream_turns(
        [
            Event::tool_call("read", "get_project_composition", json!({"id":id})),
            Event::tool_call("d", "cut_project_ranges", cut.clone()),
            Event::tool_call("s", "cut_project_ranges", save(&mut cut)),
            Event::tool_call(
                "verify",
                "preview_project_frames",
                json!({"id":id,"frames":[60]}),
            ),
            Event::tool_call("a", "analyze_material_rhythm", json!({"id":id})),
            Event::tool_call("h", "highlight_danmu", highlight.clone()),
            Event::tool_call("w", "highlight_danmu", save(&mut highlight)),
            Event::tool_call("r", "preview_project_frames", json!({"id":id})),
            Event::text("已强调中段互动，字幕尾部仍需核对"),
        ]
        .map(|event| [event, Event::final_response_with_total_tokens(7)]),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let tool = BsrTool {
        state,
        run: Default::default(),
        frames: Some(tx),
    };
    let builder = AgentBuilder::new(media::ChatModel(model.clone(), Some(tool.run.clone())));
    let result = complete_with(
        builder,
        PROMPT,
        Message::user("精剪并突出互动"),
        vec![],
        Some(tool.clone()),
    )
    .await
    .unwrap();
    assert_eq!(result.output, "已强调中段互动，字幕尾部仍需核对");
    assert_eq!(model.request_count(), 9);
    assert_eq!(result.completion_calls.len(), 9);
    let requests = model.requests();
    for call in tool.run.lock_calls().iter() {
        assert!(call.error.is_none(), "{}: {:?}", call.name, call.error);
    }
    assert!(requests[8].chat_history.iter().any(|message| {
        matches!(message, Message::User { content } if content.iter().any(|part| matches!(part, UserContent::Image(_))))
    }));
    let mut drafts = 0;
    let mut text = String::new();
    while let Ok(frame) = rx.try_recv() {
        if let AgentFrame::Text { ref delta } = frame {
            text.push_str(delta);
        }
        if let AgentFrame::Tool {
            preview: Some(_), ..
        } = frame
        {
            drafts += 1;
        }
    }
    assert_eq!(drafts, 2);
    assert_eq!(text, result.output);
    assert!(tools::call(&tool.state, "cut_project_ranges", cut)
        .await
        .is_err());
    let view = tools::call(&tool.state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(view["main_duration_frames"], 240);
    assert_eq!(view["items"][0]["element"]["content"], "弹幕：精彩！");
    assert_eq!(view["quality_checks"]["editorial"]["interior_graphics"], 1);
    let calls = tool.run.lock_calls();
    assert_eq!(calls.len(), 8);
    assert_eq!(calls.iter().filter(|c| c.review.is_some()).count(), 3);
    assert_eq!(calls.iter().filter(|c| c.inspection.is_some()).count(), 2);
    assert!(calls.iter().all(|c| c.error.is_none()), "{calls:?}");
    assert_eq!(
        calls.iter().filter(|c| c.write_receipt.is_some()).count(),
        2
    );
}

async fn short_recording() -> (tempfile::TempDir, State) {
    use crate::task::TaskManager;
    use recorder::platforms::PlatformType;

    let dir = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(dir.path()).await;
    let mut queue = TaskManager::new();
    queue.start();
    state.task_manager = Arc::new(queue);
    let platform = PlatformType::BiliBili;
    state
        .db
        .add_record(platform, "session", "100000", "123", "测试", None)
        .await
        .unwrap();
    state
        .db
        .update_record_delta("100000", 1.1, 12048)
        .await
        .unwrap();
    let storage = state
        .recorder_manager
        .recording_storage(platform, "123", "100000")
        .await
        .unwrap();
    storage
        .write(
            "playlist.m3u8",
            b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1.1,\nsegment.mp4\n#EXT-X-ENDLIST\n",
        )
        .await
        .unwrap();
    storage
        .write(
            "segment.mp4",
            include_bytes!("../../tests/video/subtitle-black.mp4"),
        )
        .await
        .unwrap();
    storage
        .write("danmu.txt", b"100400:GG\n100500:good\n")
        .await
        .unwrap();
    // A summarized recording need not have a separate subtitle.srt file.
    state
        .db
        .start_record_summary("bilibili", "123", "100000", "summary", false)
        .await
        .unwrap();
    state.db.save_record_summary_subtitle(
        "bilibili", "123", "100000",
        "1\n00:00:00,000 --> 00:00:00,100\n场外\n\n2\n00:00:00,300 --> 00:00:00,700\n通关了\n\n",
        "通关了", 1.1,
    ).await.unwrap();

    (dir, state)
}

#[tokio::test]
async fn one_streamed_request_cuts_inspects_edits_and_verifies_a_real_project() {
    let (_dir, state) = short_recording().await;
    // Only the model is scripted. Use IDs, task results, frames and revisions
    // returned through the real provider protocol, never the test database.
    let app = Router::new().fallback(post(|Json(body): Json<Value>| async move {
        let messages = body["messages"].as_array().unwrap();
        let results: Vec<Value> = messages.iter().filter(|m| m["role"] == "tool")
            .map(|m| {
                let text = m["content"].as_str().unwrap();
                serde_json::from_str(text).unwrap_or_else(|_| panic!("unexpected tool error: {text}"))
            }).collect();
        let archive = json!({"platform":"bilibili","room_id":"123","live_id":"100000"});
        let project = &results.get(2).unwrap_or(&Value::Null)["result"];
        let step = results.len();
        let offers = |name: &str| body["tools"].as_array().unwrap().iter()
            .any(|tool| tool["function"]["name"] == name);
        assert_eq!(offers("edit_project_composition"), step > 0);
        assert!(!offers("generate_archive_subtitle"));
        let tool = match step {
            0 => Some(("find_clip_candidates", archive)),
            1 => {
                assert_eq!(results[0]["candidates"][0]["comments"][0]["time"], 0.4);
                assert_eq!(results[0]["subtitle_count"], 2);
                let mut focus = archive;
                focus["start"] = json!(0.3);
                focus["end"] = json!(0.9);
                Some(("get_archive_subtitle", focus))
            }
            2 => {
                assert_eq!(results[1]["cues"].as_array().unwrap().len(), 1);
                assert_eq!(results[1]["cues"][0]["text"], "通关了");
                let mut params = archive;
                params["title"] = json!("通关");
                params["ranges"] = json!([{"start":0.3,"end":0.9}]);
                Some(("generate_materials", json!({
                    "clip_range_params":params,"create_project":true
                })))
            }
            3 => {
                assert_eq!(results[2]["status"], "success", "{}", results[2]);
                assert!(results[2].get("rough_subtitles").is_none());
                Some(("prepare_rough_subtitles", json!({"id":project["project_id"]})))
            }
            4 => {
                assert_eq!(results[3]["visible_cues"], 1);
                Some(("extract_video_frames", json!({"video_id":project["material_ids"][0],"timestamps":[0.3]})))
            }
            5 => {
                assert_eq!(results[4]["timestamps"][0], 0.3);
                assert!(messages.last().unwrap()["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
                Some(("get_project_composition", json!({"id":project["project_id"]})))
            }
            6 | 7 => {
                let view = &results[5];
                assert_eq!(view["quality_checks"]["visible_subtitles"], 1);
                assert_eq!(view["items"][0]["text"], "通关了");
                assert_eq!(view["items"][0]["from_frame"], 0);
                assert!((view["duration_frames"].as_f64().unwrap() / view["fps"].as_f64().unwrap() - 0.6).abs() < 0.11);
                Some(("edit_project_composition", json!({
                    "id":project["project_id"],"revision":view["revision"],"dry_run":step == 6,
                    "edits":[{"op":"add","from_frame":0,"duration_frames":6,
                        "item":{"kind":"text","text":"GG","position":{"y":100}}}]
                })))
            }
            8 => {
                assert_eq!(results[6]["dry_run"], true);
                assert!(results[6].get("timeline").is_none());
                assert_eq!(results[7]["dry_run"], false);
                Some(("get_project_composition", json!({"id":project["project_id"]})))
            }
            9 => {
                assert_eq!(results[8]["items"][0]["element"]["content"], "GG");
                assert_eq!(results[8]["total_items"], 2);
                None
            }
            _ => panic!("unexpected extra model request"),
        };
        let (delta, finish) = match tool {
            Some((name, args)) => (json!({"tool_calls":[{"index":0,"id":format!("call-{step}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}]}), "tool_calls"),
            None => (json!({"content":"切片已保存"}), "stop"),
        };
        let chunk = |delta, finish| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        ([("content-type", "text/event-stream")],
            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", chunk(delta, Value::Null), chunk(json!({}), json!(finish))))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let request = serde_json::from_value(json!({"messages":[
        {"role":"user","content":"把这场通关的片段剪成新工程，加上 GG 标题。"}
    ]}))
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let response = run_chat_with_model(
        &state,
        request,
        Some(tx),
        LlmConnection {
            provider: LlmProvider::OpenAi,
            endpoint: &endpoint,
            api_key: "fixture",
        },
        "fixture",
    )
    .await
    .unwrap();
    server.abort();
    assert!(response.error.is_none(), "{:?}", response.error);
    assert_eq!(response.content, "切片已保存");
    assert_eq!(response.tool_calls.len(), 9);
    let calls = &response.tool_calls;
    assert!(calls[2].write_receipt.as_ref().unwrap()["task_id"].is_string());
    assert!(calls[2].write_receipt.as_ref().unwrap()["project_id"].is_number());
    assert_eq!(calls[2].args["align_project"], true);
    assert_eq!(calls[3].name, "prepare_rough_subtitles");
    assert!(calls[6].write_receipt.is_none(), "preview is not a write");
    assert!(calls[7].write_receipt.as_ref().unwrap()["edited_ids"].is_array());
    assert!(calls[8].review.is_some());
    let mut previews = 0;
    let mut text = String::new();
    while let Ok(frame) = rx.try_recv() {
        if let AgentFrame::Text { ref delta } = frame {
            text.push_str(delta);
        }
        let frame = json!(frame);
        if let Some(preview) = frame.get("preview") {
            assert_eq!(frame["call"]["id"], calls[6].id);
            assert_eq!(frame["running"], false);
            let timeline: Value =
                serde_json::from_str(preview["timeline"].as_str().unwrap()).unwrap();
            assert_eq!(
                timeline["tracks"][0]["items"][0]["id"],
                preview["editedIds"][0]
            );
            previews += 1;
        }
    }
    assert_eq!(previews, 1);
    assert_eq!(text, response.content);
    assert!(response
        .tool_calls
        .iter()
        .all(|c| c.executed && c.error.is_none()));
    assert_eq!(state.db.get_projects().await.unwrap().len(), 1);
    assert_eq!(state.db.get_all_videos().await.unwrap().len(), 1);
}

#[tokio::test]
async fn llm_cloud_adapters_send_chat_completions_with_images_and_bearer_auth() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer fixture-key");
            let model = &body["model"];
            let user = &body["messages"][1];
            assert_eq!(user["role"], "user");
            assert_eq!(
                user["content"][1]["image_url"]["url"],
                "data:image/png;base64,AA=="
            );
            Json(json!({
                "id":"fixture","object":"chat.completion","created":0,"model":model,
                "choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"收到"}}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    for provider in [
        LlmProvider::Glm,
        LlmProvider::Kimi,
        LlmProvider::DeepSeek,
        LlmProvider::OpenRouter,
        LlmProvider::OpenAi,
    ] {
        let message = Message::User {
            content: OneOrMany::many([
                UserContent::text("候选画面".to_string()),
                UserContent::image_base64("AA==", Some(ImageMediaType::PNG), None),
            ])
            .unwrap(),
        };
        let result = complete(
            LlmConnection {
                provider,
                endpoint: &endpoint,
                api_key: "fixture-key",
            },
            "fixture-model",
            "挑选封面",
            message,
            Vec::new(),
            None,
        )
        .await;
        assert_eq!(
            result
                .unwrap_or_else(|error| panic!("{provider:?}: {error}"))
                .output,
            "收到"
        );
    }
    server.abort();
}

#[tokio::test]
async fn thinking_presets_replay_original_tool_turns_after_task_consent() {
    for provider in [LlmProvider::Glm, LlmProvider::Kimi] {
        for streaming in [true, false] {
            let counter = Arc::new(AtomicU64::new(0));
            let calls = counter.clone();
            let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
                let call = calls.fetch_add(1, Ordering::Relaxed);
                async move {
                    assert_eq!(body["stream"].as_bool().unwrap_or(false), streaming);
                    let messages = body["messages"].as_array().unwrap();
                    if (1..=3).contains(&call) {
                        assert!(messages[2]["content"].to_string().contains("要新建剪辑工程吗？"));
                        assert!(messages[3]["content"].to_string().contains("同意"));
                    }
                    if (2..=3).contains(&call) {
                        let prior = &messages[4];
                        assert_eq!(prior["role"], "assistant");
                        assert_eq!(prior["reasoning_content"], "private rationale for the call");
                        assert_eq!(prior["tool_calls"][0]["id"], "provider-call");
                        assert_eq!(messages[5]["role"], "tool");
                        assert_eq!(messages[5]["tool_call_id"], "provider-call");
                        let result: Value = serde_json::from_str(messages[5]["content"].as_str().unwrap()).unwrap();
                        assert_eq!(result["project"]["title"], "测试切片");
                    }
                    if call == 3 {
                        assert_eq!(messages[6]["reasoning_content"], "private result rationale");
                        assert_eq!(messages[7]["role"], "user");
                    }
                    if call == 4 {
                        // A different credential must not receive the previous
                        // session's reasoning, even for the same model name.
                        assert!(!messages.iter().any(|m| m["reasoning_content"].is_string() || m["role"] == "tool"));
                        assert!(messages.iter().any(|m| m["content"].to_string().contains("同意")));
                    }
                    let (message, finish) = match call {
                        0 => (json!({"role":"assistant","content":"要新建剪辑工程吗？","reasoning_content":"private waiting rationale"}), "stop"),
                        1 => (json!({
                            "role":"assistant", "content":"",
                            "reasoning_content":"private rationale for the call",
                            "tool_calls":[{"index":0,"id":"provider-call","type":"function","function":{"name":"create_project","arguments":"{\"material_ids\":[],\"title\":\"测试切片\"}"}}]
                        }), "tool_calls"),
                        2 => (json!({"role":"assistant","content":"已处理","reasoning_content":"private result rationale"}), "stop"),
                        3 | 4 => (json!({"role":"assistant","content":"可以继续"}), "stop"),
                        _ => panic!("unexpected provider request {call}"),
                    };
                    if streaming {
                        let chunk = |delta, finish| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
                        (
                            [("content-type", "text/event-stream")],
                            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", chunk(message, Value::Null), chunk(json!({}), json!(finish))),
                        )
                    } else {
                        (
                            [("content-type", "application/json")],
                            json!({"id":"fixture","object":"chat.completion","created":0,"model":"fixture",
                                "choices":[{"index":0,"message":message,"finish_reason":finish}],
                                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                            }).to_string(),
                        )
                    }
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
            let directory = tempfile::tempdir().unwrap();
            let state = crate::state::test_state(directory.path()).await;
            let chat = |messages, api_key| {
                let state = &state;
                let endpoint = &endpoint;
                async move {
                    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
                    let response = tokio::time::timeout(
                        Duration::from_secs(10),
                        run_chat_with_model(
                            state,
                            serde_json::from_value(json!({"messages":messages})).unwrap(),
                            streaming.then_some(tx),
                            LlmConnection {
                                provider,
                                endpoint,
                                api_key,
                            },
                            "fixture",
                        ),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    assert!(
                        response.error.is_none(),
                        "{provider:?}: {:?}",
                        response.error
                    );
                    assert!(!serde_json::to_string(&response)
                        .unwrap()
                        .contains("private "));
                    while let Ok(frame) = rx.try_recv() {
                        assert!(!serde_json::to_string(&frame).unwrap().contains("private "));
                    }
                    response
                }
            };
            let mut history = vec![json!({"role":"user","content":"应该怎么开始剪辑？"})];
            let proposed = chat(history.clone(), "fixture-key").await;
            assert!(proposed.tool_calls.is_empty());
            assert!(state.db.get_projects().await.unwrap().is_empty());
            history.extend([
                json!({"role":"assistant","content":proposed.content,
                    "continuationId":proposed.continuation_id}),
                json!({"role":"user","content":"同意"}),
            ]);
            let resolved = chat(history.clone(), "fixture-key").await;
            assert_eq!(resolved.content, "已处理");
            assert_eq!(resolved.tool_calls.len(), 1);
            assert!(resolved.tool_calls[0].executed);
            assert_ne!(resolved.tool_calls[0].id, "provider-call");
            history.extend([
                json!({"role":"assistant","content":resolved.content,"continuationId":resolved.continuation_id.unwrap()}),
                json!({"role":"user","content":"下一步呢？"}),
            ]);
            assert_eq!(
                chat(history.clone(), "fixture-key").await.content,
                "可以继续"
            );
            assert_eq!(chat(history, "different-key").await.content, "可以继续");
            assert_eq!(state.db.get_projects().await.unwrap().len(), 1);
            assert_eq!(counter.load(Ordering::Relaxed), 5);
            server.abort();
        }
    }
}

/// The provider cannot send its final chunk until our consumer sees the first
/// delta. This catches accidental buffering in Rig or in the BSR adapter.
/// Run the streamed database lookup on a real worker, as the desktop app does.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn both_protocols_stream_text_and_report_real_tool_lifecycle() {
    for provider in ["custom", "ollama"] {
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
            let gate = gate.clone();
            async move {
                assert_eq!(body["stream"], true);
                let followup = body["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool");
                let tools = body["tools"].as_array().unwrap();
                let names = tools.iter().map(|tool| tool["function"]["name"].as_str().unwrap())
                    .collect::<std::collections::HashSet<_>>();
                assert_eq!(names.len(), tools.len());
                assert!(names.contains("get_accounts"));
                assert!(names.contains("get_recorder_list"));
                assert!(names.contains("analyze_danmu_highlights"));
                assert!(names.contains("get_danmu_record"));
                assert!(names.contains("load_tool_group"));
                assert!(!names.contains("delete_video"));
                assert!(!names.contains("create_upload_draft"));
                assert!(!names.contains("set_project_clips"));
                assert!(!names.contains("confirm_agent_tool"));
                assert!(!names.contains("merge_videos")); // GUI only
                assert!(!names.contains("bsr"));
                let highlights = tools.iter().find(|tool| tool["function"]["name"] == "analyze_danmu_highlights").unwrap();
                let schema = &highlights["function"]["parameters"];
                assert_eq!(schema["properties"]["live_id"]["type"], "string");
                assert!(schema.get("oneOf").is_none());
                assert!(schema["properties"].get("action").is_none());
                let (mime, first, last) = if provider == "ollama" {
                    let line = |message, done| format!("{}\n", json!({
                        "model":"fixture","created_at":"2026-01-01T00:00:00Z","message":message,"done":done
                    }));
                    let message = if followup { json!({"role":"assistant","content":"正在"}) } else {
                        json!({"role":"assistant","content":"","tool_calls":[{"function":{"name":"get_recorder_list","arguments":{}}}]})
                    };
                    ("application/x-ndjson", line(message,false), line(json!({"role":"assistant","content":if followup {"回看"} else {""}}),true))
                } else {
                    let chunk = |delta, finish| format!("data: {}\n\n", json!({
                        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
                    }));
                    let delta = if followup { json!({"content":"正在"}) } else {
                        json!({"tool_calls":[{"index":0,"id":"fixture-call","type":"function","function":{"name":"get_recorder_list","arguments":"{}"}}]})
                    };
                    ("text/event-stream", chunk(delta, Value::Null), format!("{}data: [DONE]\n\n",
                        chunk(json!({"content":if followup {"回看"} else {""}}), json!(if followup {"stop"} else {"tool_calls"}))))
                };
                let chunks = stream::once(async { Ok::<_, Infallible>(first) }).chain(stream::once(async move {
                    if followup { gate.notified().await; }
                    Ok(last)
                }));
                ([("content-type",mime)], Body::from_stream(chunks))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        state.config.write().await.llm = LlmConfig::default()
            .with_settings(
                provider.into(),
                Some(endpoint),
                Some("fixture".into()),
                "fixture".into(),
            )
            .unwrap();
        let request =
            serde_json::from_value(json!({"messages":[{"role":"user","content":"查询录播间"}]}))
                .unwrap();
        let mut frames = agent_frames(state, request);
        let mut stages = Vec::new();
        let mut text = String::new();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), frames.recv())
                .await
                .unwrap()
                .unwrap();
            match frame {
                AgentFrame::Ready { .. } => {
                    panic!("legacy streams did not request a control token")
                }
                AgentFrame::Tool { call, running, .. } => {
                    assert_eq!(call.name, "get_recorder_list");
                    assert!(call.error.is_none(), "{:?}", call.error);
                    stages.push((call.id, running));
                }
                AgentFrame::Text { delta } => {
                    text += &delta;
                    if text == "正在" {
                        release.notify_one();
                    }
                }
                AgentFrame::NextTurn => text.clear(),
                AgentFrame::Done { response } => {
                    assert!(response.error.is_none(), "{provider}: {:?}", response.error);
                    assert_eq!(text, "正在回看");
                    assert_eq!(response.content, text);
                    let id = response.tool_calls[0].id.clone();
                    assert_eq!(stages, [(id.clone(), true), (id, false)]);
                    break;
                }
            }
        }
        server.abort();
    }
}
