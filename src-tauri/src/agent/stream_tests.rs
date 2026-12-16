use super::*;
use axum::{body::Body, http::HeaderMap, routing::post, Json, Router};
use futures::stream;
use std::{convert::Infallible, time::Duration};
use tokio::sync::Notify;

#[tokio::test]
async fn named_tools_share_trace_state_and_do_not_bypass_confirmation() {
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
    // Invalid nested options cannot become actionable proposals or be
    // smuggled into a replay of a previously approved operation.
    let invalid = json!({"id":1,"clips":[{"material_id":2,"path":"other.mp4"}]});
    assert!(tools["set_project_clips"]
        .call(invalid.to_string())
        .await
        .is_err());
    let error = confirm_agent_tool(backend.state.clone(), "set_project_clips".into(), invalid)
        .await
        .unwrap_err();
    assert!(error.contains("unknown argument path"), "{error}");
    let proposal = tools["delete_video"]
        .call(r#"{"id":123}"#.into())
        .await
        .unwrap();
    let proposal: Value = serde_json::from_str(&proposal).unwrap();
    assert_eq!(proposal["confirmation_required"], true);
    assert_eq!(proposal["args"], json!({"id":123}));
    let traces = backend.lock_calls();
    assert_eq!(traces.len(), 2);
    assert_eq!(traces[0].name, "get_accounts");
    assert!(traces[0].executed);
    assert_eq!(traces[1].name, "delete_video");
    assert_eq!(proposal["tool_call_id"], traces[1].id);
    assert!(!traces[1].executed);
}

#[tokio::test]
async fn project_tools_propose_then_commit_and_read_the_same_timeline() {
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
    let proposal: Value = serde_json::from_str(
        &tools["create_project"]
            .call(r#"{"materialIds":[],"title":"Test"}"#.into())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(proposal["confirmation_required"], true);
    assert!(backend.state.db.get_projects().await.unwrap().is_empty());
    let created = confirm_agent_tool(
        backend.state.clone(),
        "create_project".into(),
        proposal["args"].clone(),
    )
    .await
    .unwrap();
    let id = &created["project"]["id"];
    assert!(id.is_number());
    let query = json!({"id": id});
    let read: Value =
        serde_json::from_str(&tools["get_project"].call(query.to_string()).await.unwrap()).unwrap();
    assert_eq!(read, created);
    assert_eq!(read["project"]["timeline"]["clips"], json!([]));
    assert!(tools["get_archives"]
        .call(r#"{"room_id":"1","platform":"bilibili","limit":9999,"offset":0}"#.into())
        .await
        .is_err());

    backend.state.readonly = true;
    assert!(!backend
        .named_tools()
        .iter()
        .any(|tool| tool.name() == "delete_project"));
    assert!(
        confirm_agent_tool(backend.state.clone(), "delete_project".into(), query)
            .await
            .is_err()
    );
    assert_eq!(backend.state.db.get_projects().await.unwrap().len(), 1);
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
async fn thinking_presets_replay_original_tool_turns_after_confirmation() {
    for provider in [LlmProvider::Glm, LlmProvider::Kimi] {
        for streaming in [true, false] {
            let decision = if streaming {
                r#"{"deleted":123}"#
            } else {
                r#"{"rejected":true}"#
            };
            let counter = Arc::new(AtomicU64::new(0));
            let calls = counter.clone();
            let app = Router::new().fallback(post(move |Json(body): Json<Value>| {
                let call = calls.fetch_add(1, Ordering::Relaxed);
                async move {
                    assert_eq!(body["stream"].as_bool().unwrap_or(false), streaming);
                    let messages = body["messages"].as_array().unwrap();
                    if (1..=3).contains(&call) {
                        let prior = &messages[2];
                        assert_eq!(prior["role"], "assistant");
                        assert_eq!(prior["reasoning_content"], "private rationale for the call");
                        assert_eq!(prior["tool_calls"][0]["id"], "provider-call");
                        assert_eq!(messages[3]["role"], "tool");
                        assert_eq!(messages[3]["tool_call_id"], "provider-call");
                        let content = messages[3]["content"].as_str().unwrap();
                        if call == 1 {
                            assert_eq!(serde_json::from_str::<Value>(content).unwrap()["confirmation_required"], true);
                        } else {
                            assert_eq!(content, decision);
                            assert!(!messages.iter().any(|m| m["reasoning_content"] == "private waiting rationale"));
                        }
                    }
                    if call == 3 {
                        assert_eq!(messages[4]["reasoning_content"], "private result rationale");
                        assert_eq!(messages[5]["role"], "user");
                    }
                    if call == 4 {
                        // A different credential must not receive the previous
                        // session's reasoning, even for the same model name.
                        assert!(!messages.iter().any(|m| m["reasoning_content"].is_string() || m["role"] == "tool"));
                        let key = if streaming { "deleted" } else { "rejected" };
                        assert!(messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains(key)));
                    }
                    let (message, finish) = match call {
                        0 => (json!({
                            "role":"assistant", "content":"",
                            "reasoning_content":"private rationale for the call",
                            "tool_calls":[{"index":0,"id":"provider-call","type":"function","function":{"name":"delete_video","arguments":"{\"id\":123}"}}]
                        }), "tool_calls"),
                        1 => (json!({"role":"assistant","content":"等待确认","reasoning_content":"private waiting rationale"}), "stop"),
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
            let mut history = vec![json!({"role":"user","content":"删除素材 123"})];
            let proposed = chat(history.clone(), "fixture-key").await;
            assert_eq!(proposed.content, "等待确认");
            assert_eq!(proposed.tool_calls.len(), 1);
            let pending = &proposed.tool_calls[0];
            assert!(!pending.executed);
            assert_ne!(pending.id, "provider-call");
            history.extend([
                json!({"role":"assistant","content":proposed.content,
                    "continuationId":proposed.continuation_id.unwrap(),
                    "toolCalls":[{"id":pending.id,"name":pending.name,"args":pending.args}]}),
                json!({"role":"tool","toolCallId":pending.id,"content":decision}),
            ]);
            let resolved = chat(history.clone(), "fixture-key").await;
            assert_eq!(resolved.content, "已处理");
            history.extend([
                json!({"role":"assistant","content":resolved.content,"continuationId":resolved.continuation_id.unwrap()}),
                json!({"role":"user","content":"下一步呢？"}),
            ]);
            assert_eq!(
                chat(history.clone(), "fixture-key").await.content,
                "可以继续"
            );
            assert_eq!(chat(history, "different-key").await.content, "可以继续");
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
