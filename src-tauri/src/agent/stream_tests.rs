use super::*;
use axum::{body::Body, http::HeaderMap, routing::post, Json, Router};
use futures::stream;
use std::{convert::Infallible, time::Duration};
use tokio::sync::Notify;

#[tokio::test]
async fn named_tools_validate_arguments_and_run_reads_without_approval() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(dir.path()).await;
    let backend = BsrTool {
        state,
        calls: Arc::new(Mutex::new(Vec::new())),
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
    let traces = backend.lock_calls();
    assert_eq!(traces.len(), 3);
    assert!(traces.iter().all(|trace| trace.executed));
    assert_eq!(traces[0].name, "get_accounts");
    assert_eq!(traces[1].name, "get_uploads");
    assert_eq!(traces[2].name, "extract_video_frames");
    assert!(traces[2].error.is_some());
    assert!(traces.iter().all(|trace| trace.write_receipt.is_none()));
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
        if let AgentFrame::Tool { call, running } = frame {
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
        calls: Arc::new(Mutex::new(Vec::new())),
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
    assert!(backend.lock_calls().iter().all(|trace| trace.executed));
    assert!(tools["get_archives"]
        .call(r#"{"room_id":"1","platform":"bilibili","limit":9999,"offset":0}"#.into())
        .await
        .is_err());

    backend.state.readonly = true;
    let readonly = backend.named_tools();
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
async fn one_streamed_request_cuts_inspects_edits_and_verifies_a_real_project() {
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
        "1\n00:00:00,000 --> 00:00:00,100\n场外\n\n2\n00:00:00,200 --> 00:00:00,700\n通关了\n\n",
        "通关了", 1.1,
    ).await.unwrap();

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
        let project = &results.get(3).unwrap_or(&Value::Null)["task"]["metadata"]["result"];
        let step = results.len();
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
                    "clip_range_params":params,"create_project":true,"align_project":true
                })))
            }
            3 => Some(("get_task", json!({"id":results[2]["task_id"],"wait_seconds":10}))),
            4 => {
                assert_eq!(results[3]["task"]["status"], "success", "{}", results[3]);
                Some(("extract_video_frames", json!({"video_id":project["material_ids"][0],"timestamps":[0.3]})))
            }
            5 => {
                assert_eq!(results[4]["timestamps"][0], 0.3);
                assert!(messages.last().unwrap()["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
                Some(("get_project_composition", json!({"id":project["project_id"]})))
            }
            6 | 7 => {
                let view = &results[5];
                assert_eq!(view["items"][0]["text"], "通关了");
                assert_eq!(view["items"][0]["from_frame"], 0);
                assert!((view["duration_frames"].as_f64().unwrap() / view["fps"].as_f64().unwrap() - 0.6).abs() < 0.11);
                Some(("edit_project_composition", json!({
                    "id":project["project_id"],"revision":view["revision"],"dry_run":step == 6,
                    "edits":[{"op":"add","from_frame":0,"duration_frames":4,
                        "item":{"kind":"text","text":"GG","position":{"y":100}}}]
                })))
            }
            8 => {
                assert_eq!(results[6]["dry_run"], true);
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
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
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
    assert!(calls[6].write_receipt.is_none(), "preview is not a write");
    assert!(calls[7].write_receipt.as_ref().unwrap()["edited_ids"].is_array());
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
#[tokio::test]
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
                assert!(names.contains("analyze_danmu_highlights"));
                assert!(names.contains("get_danmu_record"));
                assert!(names.contains("delete_video"));
                assert!(names.contains("create_upload_draft"));
                assert!(names.contains("set_project_clips"));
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
                        json!({"role":"assistant","content":"","tool_calls":[{"function":{"name":"get_accounts","arguments":{}}}]})
                    };
                    ("application/x-ndjson", line(message,false), line(json!({"role":"assistant","content":if followup {"回看"} else {""}}),true))
                } else {
                    let chunk = |delta, finish| format!("data: {}\n\n", json!({
                        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
                    }));
                    let delta = if followup { json!({"content":"正在"}) } else {
                        json!({"tool_calls":[{"index":0,"id":"fixture-call","type":"function","function":{"name":"get_accounts","arguments":"{}"}}]})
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
            serde_json::from_value(json!({"messages":[{"role":"user","content":"查询账户"}]}))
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
                AgentFrame::Tool { call, running } => {
                    assert_eq!(call.name, "get_accounts");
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
