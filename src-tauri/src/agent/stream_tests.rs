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
        db: state.db,
        recorder_manager: state.recorder_manager,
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
            result.unwrap_or_else(|error| panic!("{provider:?}: {error}")),
            "收到"
        );
    }
    server.abort();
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
        state.config.write().await.llm = LlmConfig {
            provider: provider.into(),
            model: "fixture".into(),
            api_key: "fixture".into(),
            endpoint,
        };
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
