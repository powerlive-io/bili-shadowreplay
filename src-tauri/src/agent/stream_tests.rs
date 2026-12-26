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
                json!({"create_project":true,"clip_range_params":params,
                    "storyboard":[{"at":0.4,"purpose":"庆祝"}]}),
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
        assert_eq!(calls[0].args["storyboard"][0]["purpose"], "庆祝");
        assert!(!projects[0].timeline.contains("庆祝"));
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
async fn room_record_tools_return_the_same_newest_first_page_under_distinct_keys() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    for (platform, room, live) in [
        (PlatformType::BiliBili, "123", "1000"),
        (PlatformType::BiliBili, "123", "2000"),
        (PlatformType::BiliBili, "123", "3000"),
        (PlatformType::BiliBili, "123", "4000"),
        (PlatformType::Douyin, "123", "5000"),
        (PlatformType::BiliBili, "456", "6000"),
    ] {
        state
            .db
            .add_record(platform, "session", live, room, "title", None)
            .await
            .unwrap();
    }

    let args = json!({"platform":"bilibili", "room_id":"123", "offset":1, "limit":2});
    for (action, field) in [
        ("get_archives", "archives"),
        ("get_recent_record", "records"),
    ] {
        let result = execute_bsr_read_tool(&state, action, args.clone())
            .await
            .unwrap();
        assert_eq!(result.as_object().unwrap().len(), 1);
        let rows = result[field].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["live_id"], "3000");
        assert_eq!(rows[1]["live_id"], "2000");
    }

    let all = execute_bsr_read_tool(
        &state,
        "get_recent_record_all",
        json!({"offset":0, "limit":10}),
    )
    .await
    .unwrap();
    assert_eq!(all["records"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn room_record_tools_require_room_identity_and_pagination() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    for action in ["get_archives", "get_recent_record"] {
        for (key, kind) in [
            ("platform", "string"),
            ("room_id", "string"),
            ("offset", "integer"),
            ("limit", "integer"),
        ] {
            let mut args = json!({"platform":"bilibili", "room_id":"123", "offset":0, "limit":2});
            args.as_object_mut().unwrap().remove(key);
            let error = execute_bsr_read_tool(&state, action, args)
                .await
                .unwrap_err();
            assert_eq!(error, format!("Missing {kind} argument: {key}"), "{action}");
        }
    }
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
async fn empty_or_textual_tool_completion_is_not_a_success_or_a_retry() {
    for text in [
        "  ",
        "\n<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"create_project\">",
    ] {
        let app = Router::new().fallback(post(move |Json(body): Json<Value>| async move {
            let (delta, finish) = if body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "tool")
            {
                (json!({"content":text}), "stop")
            } else {
                (
                    json!({"tool_calls":[{"index":0,"id":"create","type":"function",
                    "function":{"name":"create_project","arguments":"{\"material_ids\":[]}"}}]}),
                    "tool_calls",
                )
            };
            let chunk =
                |delta, end| json!({"choices":[{"index":0,"delta":delta,"finish_reason":end}]});
            (
                [("content-type", "text/event-stream")],
                format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    chunk(delta, Value::Null),
                    chunk(json!({}), json!(finish))
                ),
            )
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let request =
            serde_json::from_value(json!({"messages":[{"role":"user","content":"新建工程"}]}))
                .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let response = run_chat_with_model(
            &state,
            request,
            Some(tx),
            LlmConnection {
                provider: LlmProvider::DeepSeek,
                endpoint: &endpoint,
                api_key: "fixture",
            },
            "fixture",
        )
        .await
        .unwrap();
        server.abort();
        assert!(response.error.is_some());
        assert!(response.content.is_empty());
        assert_eq!(state.db.get_projects().await.unwrap().len(), 1);
        assert_eq!(response.tool_calls.len(), 1);
        assert!(response.tool_calls[0].write_receipt.is_some());
    }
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

async fn editing_material() -> (tempfile::TempDir, BsrTool, i64) {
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
    (root, backend, material)
}

#[tokio::test]
async fn material_dialogue_returns_separate_whole_cues_without_changing_full_srt_reads() {
    let (_root, backend, id) = editing_material().await;
    let name = "get_video_subtitle";
    let def = tools::agent_definitions(true)
        .find(|d| d.name == name)
        .unwrap();
    let file =
        std::path::PathBuf::from(&backend.state.config.read().await.output).join("example.srt");
    let srt = concat!(
        "1\n00:00:00,000 --> 00:00:01,000\n不在窗口内\n\n",
        "2\n00:00:01,000 --> 00:00:02,500\n铺垫\n\n",
        "3\n00:00:02,500 --> 00:00:03,000\n经过\n\n",
        "4\n00:00:04,000 --> 00:00:06,000\n回应\n"
    );
    let args = json!({"id":id,"ranges":[{"start":4.5,"end":9},{"start":1,"end":2.5}]});
    tools::validate_agent_args(&def, &args).unwrap();
    let missing = tools::call(&backend.state, name, args.clone())
        .await
        .unwrap();
    assert_eq!(missing["srt"], "missing");
    std::fs::write(&file, srt).unwrap();
    let result = backend.call_action(&def, args).await.unwrap();
    assert_eq!(result["srt"], "available");
    assert_eq!(
        result["windows"][0]["dialogue"],
        json!([{
            "text":"回应","start_seconds":4.0,"end_seconds":5.45,"text_truncated":false
        }])
    );
    assert_eq!(
        result["windows"][1]["dialogue"].as_array().unwrap().len(),
        1
    );
    assert_eq!(result["windows"][1]["dialogue"][0]["text"], "铺垫");
    let full = tools::call(&backend.state, name, json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(full, json!({"subtitle":srt}));
    for bad in [
        Value::Null,
        json!([]),
        json!([{"start":0,"end":91}]),
        json!([{"start":2,"end":1}]),
        json!([{"start":6,"end":9}]),
        json!([{"start":0,"end":1,"fps":30}]),
        json!(vec![json!({"start":0,"end":1}); 5]),
    ] {
        assert!(
            tools::call(&backend.state, name, json!({"id":id,"ranges":bad}))
                .await
                .is_err()
        );
    }
    assert!(backend.state.db.get_projects().await.unwrap().is_empty());
}

#[tokio::test]
async fn project_subtitles_require_one_scoped_approval_and_reuse_the_results() {
    use crate::{
        handlers::project::TRANSCRIBE_BATCH,
        project::{LocalAsr, Timeline},
    };
    let (_root, backend, first) = editing_material().await;
    let state = &backend.state;
    let output = std::path::PathBuf::from(&state.config.read().await.output);
    let mut second = state.db.get_video(first).await.unwrap();
    second.file = "second.mp4".into();
    let second = state.db.add_video(&second).await.unwrap().id;
    for file in ["example.mp4", "second.mp4"] {
        std::fs::write(
            output.join(file),
            include_bytes!("../../tests/video/subtitle-black.mp4"),
        )
        .unwrap();
    }
    let project = tools::call(
        state,
        "create_project",
        json!({"material_ids":[first,first,second]}),
    )
    .await
    .unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    let original = state.db.get_project(id).await.unwrap();
    let mut timeline = Timeline::from_materials(&[(first, 1.), (first, 1.), (second, 1.)]);
    let clip = timeline.clips[0].id.clone();
    timeline.set_clip_subtitles(
        &clip,
        vec![(0., 0.5, "Draft".into()), (0.6, 0.9, "Edited".into())],
    );
    timeline.subtitles[0].local_asr = Some(LocalAsr::Unscored);
    assert!(state
        .db
        .replace_project_timeline(id, &original.timeline, &timeline.to_json(), "now")
        .await
        .unwrap());

    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let app = Router::new().route("/audio/transcriptions",post(move || {
        requests.fetch_add(1,Ordering::SeqCst);
        async { Json(json!({"segments":[{"start":0.1,"end":0.5,"text":"Recognized"},{"start":0.6,"end":0.9,"text":"Another"}]})) }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    {
        let mut cfg = state.config.write().await;
        cfg.subtitle_generator_type = "powerlive".into();
        cfg.openai_api_endpoint = format!("http://{}", listener.local_addr().unwrap());
        cfg.openai_api_key = "fixture".into();
    }
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut definition = tools::agent_definitions(false)
        .find(|t| t.name == "prepare_rough_subtitles")
        .unwrap();
    tool_plan::describe(&mut definition);
    let args = json!({"id":id});
    let offline = backend
        .call_action(&definition, json!({"id":id,"offline_only":true}))
        .await
        .unwrap();
    assert!(offline.get("awaiting_user_approval").is_none());
    let external = tools::call(state, "prepare_rough_subtitles", args.clone())
        .await
        .unwrap();
    assert!(external.get("cloud_transcription").is_none());
    let pending = backend
        .call_action(&definition, args.clone())
        .await
        .unwrap();
    assert_eq!(pending["awaiting_user_approval"], true);
    assert_eq!(pending["local_cues"], 0);
    let scope = &pending["cloud_transcription"];
    assert_eq!(scope["service"], "powerlive");
    assert_eq!(scope["material_ids"], json!([first, second]));
    assert_eq!(scope["duration_seconds"], 3);
    assert_eq!(
        backend
            .run
            .lock_calls()
            .iter()
            .filter(|c| !c.executed && c.name == TRANSCRIBE_BATCH && &c.args == scope)
            .count(),
        1
    );
    assert!(tools::call(state, TRANSCRIBE_BATCH, scope.clone())
        .await
        .is_err());
    for resolution in [
        json!({"rejected":true}),
        json!({"cloud_declined":true,"offline_only":true}),
    ] {
        let resumed = BsrTool {
            run: Arc::default(),
            ..backend.clone()
        };
        let mut messages: Vec<AgentMessage> = serde_json::from_value(json!([
            {"role":"assistant","content":"","toolCalls":[{"id":"voice","name":TRANSCRIBE_BATCH,"args":scope}]},
            {"role":"tool","toolCallId":"voice","content":resolution.to_string()}
        ])).unwrap();
        resumed.resume_approved(&mut messages).await;
        let retry = resumed
            .call_action(&definition, args.clone())
            .await
            .unwrap();
        assert_eq!(retry["cloud_declined"], true);
        assert!(resumed.run.lock_calls().is_empty());
    }
    state.config.write().await.subtitle_generator_type = "whisper_online".into();
    assert!(tools::confirm_call(state, TRANSCRIBE_BATCH, scope.clone())
        .await
        .is_err());
    let scope = backend
        .call_action(&definition, args.clone())
        .await
        .unwrap()["cloud_transcription"]
        .clone();
    let mut tampered = scope.clone();
    tampered["material_ids"] = json!([second]);
    assert!(tools::confirm_call(state, TRANSCRIBE_BATCH, tampered)
        .await
        .is_err());
    assert!(state.db.get_tasks().await.unwrap().is_empty());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let job = tools::confirm_call(state, TRANSCRIBE_BATCH, scope.clone())
        .await
        .unwrap();
    let done = tools::call(
        state,
        "get_task",
        json!({"id":job["task_id"],"wait_seconds":10}),
    )
    .await
    .unwrap();
    assert_eq!(done["task"]["status"], "success", "{done}");
    let receipt = &done["task"]["metadata"]["result"];
    assert_eq!(receipt["imported_cues"], 5);
    assert_eq!(receipt["replaced_local_cues"], 1);
    assert!(!done.to_string().contains("Recognized"));
    assert!(output.join("example.srt").is_file());
    let after = backend.call_action(&definition, args).await.unwrap();
    assert_eq!(after["visible_cues"], 6);
    assert_eq!(after["local_asr_cues"], 0);
    assert_eq!(after["cues"][1]["text"], "Edited");
    assert!(after.get("awaiting_user_approval").is_none());
    assert!(tools::confirm_call(state, TRANSCRIBE_BATCH, scope)
        .await
        .is_err());
    assert_eq!(count.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn edit_preview_reuses_only_the_latest_valid_plan_and_rechecks_the_saved_revision() {
    let (_root, backend, material) = editing_material().await;
    let project = tools::call(
        &backend.state,
        "create_project",
        json!({"material_ids":[material]}),
    )
    .await
    .unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    let view = tools::call(&backend.state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    let name = "edit_project_composition";
    let tool = backend
        .named_tools()
        .into_iter()
        .find(|t| t.name() == name)
        .unwrap();
    let edit = |args: Value| tool.call(args.to_string());
    let initial = json!({"id":id,"revision":view["revision"],"graphic_template":"live","subtitle_style":{"font_size":68},
    "edits":[
        {"op":"add","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"未定"}},
        {"op":"add","from_edit":{"index":0,"edge":"start","delay_frames":8},"duration_frames":20,
         "item":{"kind":"callout","preset":"circle","position":{"x":640,"y":360}}}
    ]});
    let first: Value = serde_json::from_str(&edit(initial.clone()).await.unwrap()).unwrap();
    let save = json!({"id":id,"revision":view["revision"],"preview_id":first["preview_id"],"dry_run":false});
    assert!(tools::call(&backend.state, name, save.clone())
        .await
        .is_err());
    let unrelated = BsrTool {
        state: backend.state.clone(),
        run: Arc::default(),
        frames: None,
    };
    assert!(unrelated.reuse_edit_plan(&save).is_err());
    for patch in [
        json!({"id":id+1}),
        json!({"revision":"wrong"}),
        json!({"dry_run":true}),
        json!({"subtitle_style":{"font_size":72}}),
        json!({"graphic_template":"story"}),
        json!({"edits":initial["edits"]}),
        json!({"dry_run":true,"replace_indices":[0,0],"edits":initial["edits"]}),
        json!({"dry_run":true,"replace_indices":[0],"edits":initial["edits"]}),
        json!({"dry_run":true,"replace_indices":[2,3],"edits":initial["edits"]}),
    ] {
        let mut invalid = save.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(edit(invalid).await.is_err(), "{patch}");
    }
    let replace = json!({"id":id,"revision":view["revision"],"preview_id":first["preview_id"],
        "dry_run":true,"replace_indices":[0],
        "edits":[{"op":"add","from_frame":10,"duration_frames":30,"item":{"kind":"text","text":"确定"}}]});
    let second: Value = serde_json::from_str(&edit(replace).await.unwrap()).unwrap();
    assert_ne!(second["preview_id"], first["preview_id"]);
    assert!(edit(save.clone()).await.is_err());
    let saved = tools::call(&backend.state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(saved["revision"], view["revision"]);
    assert_eq!(second["graphic_template"], "live");
    assert_eq!(second["items"][0]["graphic_role"], "note");
    let swap = json!({"id":id,"revision":view["revision"],"dry_run":true,
        "preview_id":second["preview_id"],"graphic_template":"story"});
    let third: Value = serde_json::from_str(&edit(swap).await.unwrap()).unwrap();
    assert_ne!(
        third["items"][0]["element"]["x"],
        second["items"][0]["element"]["x"]
    );
    assert_eq!(third["items"][1]["element"], second["items"][1]["element"]);
    let mut commit = save;
    commit["preview_id"] = third["preview_id"].clone();
    let result: Value = serde_json::from_str(&edit(commit.clone()).await.unwrap()).unwrap();
    assert_eq!(result["dry_run"], false);
    assert_eq!(result["items"][0]["element"]["content"], "确定");
    assert_eq!(result["graphic_template"], "story");
    assert_eq!(result["items"][0]["element"], third["items"][0]["element"]);
    assert_eq!(result["items"][1]["from_frame"], 18);
    assert_eq!(result["subtitle_style"]["font_size"], 68.);
    assert_ne!(result["revision"], view["revision"]);
    let last = backend.run.lock_calls().last().cloned().unwrap();
    assert_eq!(last.args["edits"].as_array().unwrap().len(), 2);
    assert_eq!(last.args["dry_run"], false);
    assert!(last.args.get("preview_id").is_none());
    assert!(edit(commit).await.is_err());
}

#[tokio::test]
async fn trial_frames_show_unsaved_edits_but_never_establish_saved_sync() {
    let (_root, backend, material) = editing_material().await;
    let mut slow = backend.state.db.get_video(material).await.unwrap();
    slow.file = "slow.mp4".into();
    slow.length = 1;
    slow.duration = 1.1;
    let output = std::path::PathBuf::from(&backend.state.config.read().await.output);
    std::fs::write(
        output.join(&slow.file),
        include_bytes!("../../tests/video/subtitle-black.mp4"),
    )
    .unwrap();
    let slow = backend.state.db.add_video(&slow).await.unwrap().id;
    let tools: std::collections::HashMap<_, _> = backend
        .named_tools()
        .into_iter()
        .map(|t| (t.name(), t))
        .collect();
    let call = |name: &str, args: Value| tools[name].call(args.to_string());
    let project = tools::call(
        &backend.state,
        "create_project",
        json!({"material_ids":[slow,material]}),
    )
    .await
    .unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    let before = backend.state.db.get_project(id).await.unwrap();
    let view = tools::call(&backend.state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    let mut edit = json!({"id":id,"revision":view["revision"],"edits":[
        {"op":"add","from_frame":10,"duration_frames":40,
         "item":{"kind":"sticker","sticker_id":"builtin:1f600","position":{"x":35,"y":450}}}
    ]});
    let trial: Value = serde_json::from_str(
        &call("edit_project_composition", edit.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    let key = trial["preview_id"].as_str().unwrap();
    assert!(trial.get("timeline").is_none());
    let review = "preview_project_frames";
    let detail = json!({"id":id,"preview_id":key,"frames":[30]});
    assert!(tools::call(&backend.state, review, detail.clone())
        .await
        .is_err());
    assert!(call(review, json!({"id":id+1,"preview_id":key}))
        .await
        .is_err());
    let frames: Value = serde_json::from_str(&call(review, detail.clone()).await.unwrap()).unwrap();
    let meta = &frames["response"];
    assert_eq!(meta["preview_id"], key);
    assert_eq!(meta["dry_run"], true);
    assert_eq!(meta["base_revision"], view["revision"]);
    assert!(meta.get("revision").is_none());
    assert_eq!(meta["layout_review"]["artwork_flags"][0]["edited_index"], 0);
    assert_eq!(
        meta["layout_review"]["artwork_flags"][0]["issue"],
        "outside_canvas"
    );
    assert_eq!(frames["parts"][0]["mimeType"], "image/jpeg");
    let page: Value = serde_json::from_str(
        &call(review, json!({"id":id,"preview_id":key,"page":0}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(page["response"]["coverage"]["overlays_on_page"], 1);
    assert_eq!(
        backend.state.db.get_project(id).await.unwrap().timeline,
        before.timeline
    );
    assert!(backend
        .run
        .lock_calls()
        .iter()
        .all(|c| c.inspection.is_none() && c.write_receipt.is_none()));
    let observed = json!({"id":id,"revision":view["revision"],"sync":[{
        "clip_id":view["clips"][0]["id"],"evidence":"visible_chat","observed_project_frame":30
    }]});
    assert!(backend.check_highlight_evidence(&observed).await.is_err());
    let saved: Value =
        serde_json::from_str(&call(review, json!({"id":id,"frames":[30]})).await.unwrap()).unwrap();
    assert_ne!(saved["parts"], frames["parts"]);
    backend.check_highlight_evidence(&observed).await.unwrap();

    // Removing the fastest clip changes the trial grid but not its base revision.
    let cut = json!({"id":id,"revision":view["revision"],"mode":"keep",
        "ranges":[{"from_frame":0,"duration_frames":60}]});
    let trimmed: Value =
        serde_json::from_str(&call("cut_project_ranges", cut).await.unwrap()).unwrap();
    assert!(call(review, detail).await.is_err());
    let next = json!({"id":id,"preview_id":trimmed["preview_id"],"frames":[5]});
    assert!(call("edit_project_composition",json!({"id":id,"revision":view["revision"],"preview_id":trimmed["preview_id"],"dry_run":false})).await.is_err());
    let frame: Value = serde_json::from_str(&call(review, next.clone()).await.unwrap()).unwrap();
    assert_eq!(view["fps"], 60.0);
    assert_eq!(frame["response"]["fps"], 10.0);
    assert_eq!(frame["response"]["duration_frames"], 10);
    edit["dry_run"] = json!(false);
    tools::call(&backend.state, "edit_project_composition", edit)
        .await
        .unwrap();
    assert!(call(review, next).await.is_err());
    assert!(backend
        .run
        .lock_calls()
        .last()
        .unwrap()
        .error
        .as_ref()
        .unwrap()
        .contains("Stale preview"));
}

#[tokio::test]
async fn edits_can_precede_subtitles_and_missing_cues_do_not_trigger_cloud_writes() {
    use std::fs;
    let (_root, backend, material) = editing_material().await;
    let output = std::path::PathBuf::from(&backend.state.config.read().await.output);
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
            .call(json!({"id":id,"offline_only":true}).to_string())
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
    assert_eq!(fs::read_dir(&output).unwrap().count(), ids.len());
    if let Some(srt) = env::var_os("ROUGH_SUBTITLES_TEST_SRT") {
        assert_eq!(ids.len(), 1);
        fs::copy(srt, output.join("clip0.srt")).unwrap();
        let upgraded = backend
            .call_action(
                &tools::agent_definitions(false)
                    .find(|t| t.name == "prepare_rough_subtitles")
                    .unwrap(),
                json!({"id":id}),
            )
            .await
            .unwrap();
        assert!(upgraded.get("cloud_transcription").is_none());
        assert!(upgraded["replaced_local_cues"].as_u64().unwrap() > 0);
        assert_eq!(upgraded["local_cues"], 0);
        println!(
            "SRT: imported={} replaced={} remaining drafts={}",
            upgraded["imported_cues"], upgraded["replaced_local_cues"], upgraded["local_asr_cues"]
        );
        assert!(backend.state.db.get_tasks().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn director_rehearsal_needs_no_project_and_returns_reusable_shots() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let plan = tools::agent_definitions(true)
        .find(|t| t.name == "plan_graphic_story")
        .unwrap();
    let args = json!({"target_seconds":12,"story":{"resolution":"1080p","theme":"signal",
        "scenes":[{"title":"Start","seconds":3},{"title":"Flight","art":"moon","animate":true},
            {"title":"Arrival","continue_motion":true}]}});
    tools::validate_agent_args(&plan, &args).unwrap();
    let out = tools::call(&state, &plan.name, args).await.unwrap();
    assert_eq!(out["response"]["saved"], false);
    assert_eq!(out["response"]["duration_frames"], 360);
    assert_eq!(out["parts"][0]["mimeType"], "image/jpeg");
    assert!(state.db.get_projects().await.unwrap().is_empty());
    let saved = tools::call(
        &state,
        "create_project",
        json!({"material_ids":[],"story":out["response"]["story"]}),
    )
    .await
    .unwrap();
    let scenes = &saved["project"]["scenes"];
    assert_eq!(scenes[0]["duration_frames"], 90);
    assert!(scenes[0].get("shared_motion_ids").is_none());
    assert_eq!(scenes[1]["shared_motion_ids"].as_array().unwrap().len(), 1);
    assert_eq!(
        scenes[1]["shared_motion_ids"],
        scenes[2]["shared_motion_ids"]
    );
}

#[tokio::test]
async fn scripted_agent_creates_and_samples_synchronized_motion_in_an_empty_library() {
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent as Event};
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let model = MockCompletionModel::from_stream_turns([
        Event::tool_call("make","create_project",json!({
            "material_ids":[],"title":"Arrival","story":{"theme":"orbit","resolution":"1080p",
            "scenes":[{"layout":"focus","art":"moon","animate":true,"seconds":4,
                "motion_seconds":1.3,"title":"Light","highlight":"Light",
                "counter":{"from":0,"to":1.3,"decimals":1,"suffix":"s"}}]}
        })),
        Event::tool_call("inspect","preview_project_frames",json!({"id":1,"frames":[15,35,54]})),
        Event::text("已创建演示工程"),
    ].map(|event| [event,Event::final_response_with_total_tokens(7)]));
    let (tx, _rx) = tokio::sync::mpsc::channel(32);
    let tool = BsrTool {
        state,
        run: Default::default(),
        frames: Some(tx),
    };
    let builder = AgentBuilder::new(media::ChatModel(model.clone(), Some(tool.run.clone())));
    let result = complete_with(
        builder,
        PROMPT,
        Message::user("用图文演示月光传播，检查后交付工程。"),
        vec![],
        Some(tool.clone()),
    )
    .await
    .unwrap();
    assert_eq!(result.output, "已创建演示工程");
    let project = tool.state.db.get_project(1).await.unwrap();
    let timeline = crate::project::Timeline::parse(&project.timeline).unwrap();
    let components: Vec<_> = timeline
        .placed_overlays()
        .iter()
        .filter_map(|p| p.overlay.motion_element().unwrap())
        .collect();
    assert_eq!(components.len(), 2);
    for component in components {
        assert_eq!(component.motion.delay, 0.5);
        assert_eq!(component.motion.seconds, 1.3);
    }
    let calls = tool.run.lock_calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.error.is_none()));
    assert_eq!(calls[0].write_receipt.as_ref().unwrap()["project_id"], 1);
    assert!(calls[1].inspection.is_some());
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
async fn danmu_search_returns_only_the_first_matching_keyword_per_message() {
    let (_dir, state) = short_recording().await;
    let result = execute_bsr_read_tool(
        &state,
        "search_danmu_keywords",
        json!({
            "platform":"bilibili", "room_id":"123", "live_id":"100000",
            "keywords":["absent", "oo", "good"], "context_seconds":1
        }),
    )
    .await
    .unwrap();
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["content"], "good");
    assert_eq!(matches[0]["keyword"], "oo");
}

#[tokio::test]
async fn archive_selection_rejects_chat_only_guesses_and_padded_ranges_before_writing() {
    let (_dir, state) = short_recording().await;
    let tool = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let definition = |name: &str| {
        tools::agent_definitions(false)
            .find(|d| d.name == name)
            .unwrap()
    };
    let archive = json!({"platform":"bilibili","room_id":"123","live_id":"100000"});
    let query = definition("find_clip_candidates");
    let mut params = archive.clone();
    params["title"] = json!("通关");
    params["ranges"] = json!([{"start":0.3,"end":0.9}]);
    let cut = definition("generate_materials");
    let mut args = json!({"clip_range_params":params,"create_project":true});
    let blocked = |result: Value| {
        assert_eq!(result["started"], false, "{result}");
        assert_eq!(result["subtitle_evidence_required"], true);
    };
    let chat = tool
        .call_action(&definition("get_danmu_record"), archive.clone())
        .await
        .unwrap();
    assert_eq!(chat["danmu_record"][0]["content"], "GG");
    blocked(tool.call_action(&cut, args.clone()).await.unwrap());
    blocked(
        tool.call_action(
            &definition("clip_range"),
            json!({"clip_range_params":params}),
        )
        .await
        .unwrap(),
    );

    let mut topic = archive.clone();
    topic["keywords"] = json!(["GG"]);
    let result = tool.call_action(&query, topic.clone()).await.unwrap();
    assert_eq!(result["status"], "no_match");
    assert_eq!(result["candidates"], json!([]));
    assert_eq!(result["subtitle_count"], 2);
    // Dropping the topic to get any subtitle cannot authorize the cut.
    tool.call_action(&query, archive.clone()).await.unwrap();
    blocked(tool.call_action(&cut, args.clone()).await.unwrap());

    topic["keywords"] = json!(["通关"]);
    let result = tool.call_action(&query, topic.clone()).await.unwrap();
    assert_eq!(result["status"], "ready");
    assert_eq!(result["candidates"][0]["subtitles"][0]["text"], "通关了");
    for ranges in [
        json!([{"start":0.3,"end":0.9},{"start":0.0,"end":0.1}]),
        json!([{"start":0.3,"end":0.9},{"start":0.3,"end":0.9}]),
        json!([{"start":0.0,"end":1.1}]),
        json!([{"start":0.4,"end":0.9}]),
    ] {
        args["clip_range_params"]["ranges"] = ranges;
        blocked(tool.call_action(&cut, args.clone()).await.unwrap());
    }
    args["clip_range_params"] = params;
    args["clip_range_params"]["live_id"] = json!("other");
    blocked(tool.call_action(&cut, args.clone()).await.unwrap());
    args["clip_range_params"]["live_id"] = archive["live_id"].clone();

    let mut invalid = topic.clone();
    invalid["keywords"] = json!(["  "]);
    assert!(tool.call_action(&query, invalid).await.is_err());
    blocked(tool.call_action(&cut, args.clone()).await.unwrap());

    let storage = tool
        .state
        .recorder_manager
        .recording_storage(PlatformType::BiliBili, "123", "100000")
        .await
        .unwrap();
    storage.write("subtitle.srt", b"not an SRT").await.unwrap();
    let result = tool.call_action(&query, topic).await.unwrap();
    assert_eq!(result["status"], "subtitle_required");
    assert_eq!(result["candidates"], json!([]));
    assert!(result["comment_count"].is_null());
    blocked(tool.call_action(&cut, args).await.unwrap());
    assert!(tool.state.db.get_projects().await.unwrap().is_empty());
    assert!(tool.state.db.get_all_videos().await.unwrap().is_empty());
    assert!(tool.state.db.get_tasks().await.unwrap().is_empty());
}

#[tokio::test]
async fn archive_inspection_is_bounded_read_only_and_uses_recording_time() {
    let (_dir, mut state) = short_recording().await;
    state.readonly = true;
    let definition = tools::agent_definitions(true)
        .find(|tool| tool.name == "inspect_archive_range")
        .unwrap();
    let tool = BsrTool {
        state,
        run: Arc::default(),
        frames: None,
    };
    let request = |start: f64, end: f64, count: i64| {
        json!({"platform":"bilibili","room_id":"123","live_id":"100000",
            "start":start,"end":end,"count":count})
    };
    for invalid in [
        request(0., 1., 9),
        request(0., 1.2, 1),
        request(0.8, 0.4, 1),
        request(-1., 0.4, 1),
    ] {
        assert!(tools::call(&tool.state, &definition.name, invalid)
            .await
            .is_err());
    }
    let result = tool
        .call_action(&definition, request(0.25, 0.75, 2))
        .await
        .unwrap();
    assert_eq!(result["response"]["timestamps"], json!([0.375, 0.625]));
    assert_eq!(result["parts"].as_array().unwrap().len(), 2);
    for part in result["parts"].as_array().unwrap() {
        assert_eq!(part["mimeType"], "image/jpeg");
        assert!(part["data"].as_str().unwrap().starts_with("/9j/"));
    }
    assert!(tool.state.db.get_all_videos().await.unwrap().is_empty());
    assert!(tool.state.db.get_tasks().await.unwrap().is_empty());
    // Concurrent requests share the same per-run limit, even if the model
    // received all of the tool definitions before the first inspection.
    let results = futures::future::join_all(
        (0..4).map(|_| tool.call_action(&definition, request(0.25, 0.75, 1))),
    )
    .await;
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        archive_frames::RUN_LIMIT - 1
    );
}

// Only the model is scripted. Feed it real provider messages including
// the runtime-generated preview_id, revisions and attached JPEGs.
async fn scripted_edit(
    state: &State,
    prompt: &str,
    script: impl Fn(&Value, &[Value]) -> Option<(&'static str, Value)> + Clone + Send + Sync + 'static,
) -> (AgentResponse, tokio::sync::mpsc::Receiver<AgentFrame>) {
    let app = Router::new().fallback(post(move |Json(body): Json<Value>| async move {
        let messages = body["messages"].as_array().unwrap();
        let results: Vec<Value> = messages.iter().filter(|m| m["role"] == "tool")
            .map(|m| {
                let text = m["content"].as_str().unwrap();
                serde_json::from_str(text).unwrap_or_else(|_| panic!("unexpected tool error: {text}"))
            }).collect();
        let step = results.len();
        let (delta, finish) = match script(&body, &results) {
            Some((name, args)) => (json!({"tool_calls":[{"index":0,"id":format!("call-{step}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}]}), "tool_calls"),
            None => (json!({"content":"切片已保存"}), "stop"),
        };
        let chunk = |delta, finish| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        ([("content-type", "text/event-stream")],
            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", chunk(delta, Value::Null), chunk(json!({}), json!(finish))))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let request =
        serde_json::from_value(json!({"messages":[{"role":"user","content":prompt}]})).unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    let response = run_chat_with_model(
        state,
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
    (response, rx)
}

#[tokio::test]
async fn scripted_visual_repair_compares_the_same_frames_before_saving_one_revision() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let project = tools::call(&state, "create_project", json!({
        "material_ids":[], "title":"Review", "story":{"theme":"orbit","resolution":"1080p",
            "scenes":[
                {"layout":"focus","seconds":2,"art":"none","title":"One"},
                {"layout":"focus","seconds":2,"art":"none","title":"Two","body":"Take the long way home"},
                {"layout":"focus","seconds":2,"art":"none","title":"Three"}
            ]}
    })).await.unwrap();
    let id = project["project"]["id"].as_i64().unwrap();
    let view = tools::call(&state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    let body_id = &view["quality_checks"]["editorial"]["hard_to_read_examples"][0];
    // An existing, poorly placed body, not a new project created in the chat.
    let initial = tools::call(
        &state,
        "edit_project_composition",
        json!({
            "id":id, "revision":view["revision"], "dry_run":false,
            "edits":[{"op":"update","id":body_id,"item":{"kind":"text","position":{"x":20}}}]
        }),
    )
    .await
    .unwrap();
    let prompt = format!("审片并修复工程 {id} 第二幕越界且太长的正文，其余保留。");
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (response, _) = scripted_edit(&state, &prompt, move |request, results| {
        let frames = [59, 60, 61, 95];
        let step = results.len();
        if matches!(step, 2 | 4 | 6) {
            let meta = &results[step - 1];
            assert_eq!(meta["frames"], json!(frames));
            let messages = request["messages"].as_array().unwrap();
            let content = messages.last().unwrap()["content"].as_array().unwrap();
            assert_eq!(content.len(), frames.len() + 1);
            let jpeg = content.last().unwrap()["image_url"]["url"].as_str().unwrap();
            assert!(jpeg.starts_with("data:image/jpeg;base64,"));
            received.lock().unwrap().push(jpeg.to_owned());
        }
        match step {
            0 => Some(("get_project_composition", json!({"id":id}))),
            1 => Some(("preview_project_frames", json!({"id":id,"frames":frames}))),
            2 => {
                let review = &results[1]["layout_review"];
                let story = review["story_flags"].as_array().unwrap();
                let issue = |name: &str| story.iter().find(|f| f["issue"] == name).unwrap();
                for name in ["repeated_layout", "repeated_pacing"] {
                    let run = issue(name);
                    assert_eq!(run["suggested_frames"], json!([30,90,150]));
                    assert_eq!(run["clip_ids"][1], results[0]["clips"][1]["id"]);
                }
                let reading = issue("short_reading_time");
                assert_eq!(reading["suggested_frames"], json!([95]));
                let flag = review["artwork_flags"].as_array().unwrap().iter()
                    .find(|f| f["issue"] == "outside_canvas").unwrap();
                assert_eq!(flag["frame"], 95);
                assert_eq!(flag["id"], reading["item_ids"][0]);
                assert!(flag["advice"].is_string());
                Some(("edit_project_composition", json!({
                    "id":id,"revision":results[0]["revision"],"dry_run":true,
                    "edits":[{"op":"update","id":flag["id"],
                        "item":{"kind":"text","text":"Scenic route","position":{"x":960}}}]
                })))
            }
            3 => {
                assert_eq!(results[2]["dry_run"], true);
                Some(("preview_project_frames", json!({"id":id,"preview_id":results[2]["preview_id"],"frames":frames})))
            }
            4 | 6 => {
                let meta = &results[step - 1];
                let review = &meta["layout_review"];
                assert!(!review["artwork_flags"].as_array().unwrap().iter()
                    .any(|f| f["id"] == results[2]["edited_ids"][0]));
                assert!(!review["story_flags"].as_array().unwrap().iter()
                    .any(|f| f["issue"] == "short_reading_time"));
                let images = received.lock().unwrap();
                if step == 6 {
                    assert_eq!(meta["revision"], results[4]["revision"]);
                    assert!(images[2] == images[1], "saved image differs from the reviewed draft");
                    return None;
                }
                assert!(images[0] != images[1], "draft image did not change");
                assert_eq!(meta["preview_id"], results[2]["preview_id"]);
                assert_eq!(meta["base_revision"], results[0]["revision"]);
                Some(("edit_project_composition", json!({
                    "id":id, "revision":meta["base_revision"], "preview_id":meta["preview_id"], "dry_run":false
                })))
            }
            5 => {
                assert_eq!(results[4]["dry_run"], false);
                assert_ne!(results[4]["revision"], results[0]["revision"]);
                Some(("preview_project_frames", json!({"id":id,"frames":frames})))
            }
            _ => panic!("unexpected extra review round"),
        }
    }).await;
    let calls = response.tool_calls;
    assert_eq!(calls.len(), 6);
    assert!(calls.iter().all(|c| c.executed && c.error.is_none()));
    assert_eq!(
        calls.iter().filter(|c| c.write_receipt.is_some()).count(),
        1
    );
    assert!(calls[3].inspection.is_none(), "draft is not saved evidence");
    assert_eq!(calls[4].args["edits"], calls[2].args["edits"]);
    assert_eq!(calls[4].args["revision"], initial["revision"]);
    let saved = tools::call(&state, "get_project_composition", json!({"id":id}))
        .await
        .unwrap();
    let item = saved["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == *body_id)
        .unwrap();
    assert_eq!(item["element"]["content"], "Scenic route");
    assert_eq!(saved["clips"], view["clips"]);
}

#[tokio::test]
async fn one_streamed_request_cuts_inspects_edits_and_verifies_a_real_project() {
    let (_dir, state) = short_recording().await;
    let (response, mut rx) = scripted_edit(&state, "把这场通关的片段剪成新工程，加上 GG 标题。", |body, results| {
        let messages = body["messages"].as_array().unwrap();
        let archive = json!({"platform":"bilibili","room_id":"123","live_id":"100000"});
        let project = &results.get(2).unwrap_or(&Value::Null)["result"];
        let step = results.len();
        let offers = |name: &str| body["tools"].as_array().unwrap().iter()
            .any(|tool| tool["function"]["name"] == name);
        assert_eq!(offers("edit_project_composition"), step > 0);
        assert!(!offers("generate_archive_subtitle"));
        match step {
            0 => {
                let mut search=archive;
                search["keywords"]=json!(["通关"]);
                Some(("find_clip_candidates",search))
            }
            1 => {
                assert_eq!(results[0]["candidates"][0]["comments"][0]["time"], 0.4);
                assert_eq!(results[0]["candidates"][0]["anchor"], 0.3);
                assert_eq!(results[0]["candidates"][0]["keyword_hits"], 1);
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
        }
    }).await;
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
