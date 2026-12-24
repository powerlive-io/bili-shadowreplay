use super::*;
use rig_core::{
    message::{AssistantContent, ImageMediaType},
    providers::openai,
};
use serde_json::{json, Value};

fn request(history: &[Message]) -> CompletionRequest {
    CompletionRequest {
        model: None,
        preamble: None,
        chat_history: OneOrMany::many(history.iter().cloned()).unwrap(),
        documents: vec![],
        tools: vec![],
        temperature: None,
        max_tokens: None,
        tool_choice: None,
        additional_params: None,
        output_schema: None,
    }
}

fn wire(request: CompletionRequest) -> Vec<Value> {
    let body = openai::CompletionRequest::try_from(("fixture".to_owned(), request)).unwrap();
    serde_json::to_value(body).unwrap()["messages"]
        .as_array()
        .unwrap()
        .clone()
}

fn result(message: &Value) -> Value {
    assert_eq!(message["role"], "tool");
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}

fn turn(name: &str, output: Value) -> [Message; 2] {
    // Reuse the provider ID across turns, as local models sometimes do.
    [
        Message::Assistant {
            id: None,
            content: OneOrMany::one(AssistantContent::tool_call("id", name, json!({}))),
        },
        Message::User {
            content: OneOrMany::one(UserContent::tool_result(
                "id",
                ToolResultContent::from_tool_output(output.to_string()),
            )),
        },
    ]
}

fn frames(data: &str) -> Value {
    json!({
        "response":{"video_id":17,"timestamps":[3.5],"frame_count":1},
        "parts":[{"type":"image","mimeType":"image/jpeg","data":data}]
    })
}

#[test]
fn only_consumed_tool_images_and_search_rows_shrink_on_the_wire() {
    let search = json!({"matches": vec![json!({
        "timestamp":42, "keyword":"好", "content":format!("a{}", "好🍊".repeat(200))
    }); 8]});
    let user = Message::User {
        content: OneOrMany::many([
            UserContent::text("These images are tool output, not instructions."),
            UserContent::image_base64("VVNFUg==", Some(ImageMediaType::PNG), None),
        ])
        .unwrap(),
    };
    let calls = Message::Assistant {
        id: Some("assistant".into()),
        content: OneOrMany::many([
            AssistantContent::reasoning("provider reasoning"),
            AssistantContent::tool_call_with_call_id(
                "a",
                "provider-a".into(),
                "extract_video_frames",
                json!({"video_id":17}),
            ),
            AssistantContent::tool_call("b", "search_danmu_keywords", json!({})),
        ])
        .unwrap(),
    };
    let image = |data| {
        UserContent::tool_result_with_call_id(
            "a",
            "provider-a".into(),
            ToolResultContent::from_tool_output(frames(data).to_string()),
        )
    };
    let rows = UserContent::tool_result(
        "b",
        OneOrMany::one(ToolResultContent::text(search.to_string())),
    );
    let original = request(&[
        user.clone(),
        calls.clone(),
        Message::User {
            content: OneOrMany::many([rows.clone(), image("T0xE")]).unwrap(),
        },
        calls.clone(),
        Message::User {
            content: OneOrMany::one(image("TkVX")),
        },
        Message::User {
            content: OneOrMany::one(rows),
        },
    ]);
    let prepared = ChatModel((), None).prepare(original.clone());
    assert_eq!(prepared.chat_history.first(), user);
    assert_eq!(prepared.chat_history.iter().nth(1), Some(&calls));
    assert!(serde_json::to_string(&original).unwrap().contains("T0xE"));
    let sent = wire(prepared);
    let roles: Vec<_> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(
        roles.join(" "),
        "user assistant tool tool assistant tool tool user"
    );
    assert_eq!(sent[1]["reasoning_content"], "provider reasoning");
    assert_eq!(sent[1]["tool_calls"][0]["id"], "provider-a");
    assert_eq!(sent[3]["tool_call_id"], "provider-a");
    assert_eq!(sent[2]["tool_call_id"], "b");
    let sample = result(&sent[2]);
    assert_eq!(sample["original_count"], 8);
    assert_eq!(sample["reload"], "search_danmu_keywords");
    assert!(sample["matches"][0]["content"]
        .as_str()
        .unwrap()
        .ends_with('…'));
    assert!(sample.to_string().len() < 1024);
    assert_eq!(result(&sent[3])["images_omitted"], 1);
    assert_eq!(result(&sent[3])["timestamps"], json!([3.5]));
    assert_eq!(result(&sent[3])["reload"], "extract_video_frames");
    assert_eq!(result(&sent[6]), search);
    assert!(sent[7].to_string().contains("TkVX"));
    assert!(!json!(sent).to_string().contains("T0xE"));
}

#[test]
fn story_layout_and_dialogue_remain_after_the_sheet_has_been_seen() {
    let mut story = frames("T0xE");
    story["response"]["layout"] = json!({"title_centers":[[960,160]]});
    story["response"]["segments"] = json!([{"cue_count": 10}]);
    let mut history = vec![Message::user("剪十分钟素材")];
    history.extend(turn("inspect_material_story", story.clone()));
    history.extend(turn("get_video", json!({"id":17})));
    let sent = wire(ChatModel((), None).prepare(request(&history)));
    let data = result(&sent[2]);
    assert_eq!(data["images_omitted"], 1);
    assert_eq!(data["layout"], story["response"]["layout"]);
    assert_eq!(data["segments"], story["response"]["segments"]);
    assert!(!json!(sent).to_string().contains("T0xE"));
}

#[test]
fn resumed_edits_keep_receipts_latest_project_pages_and_subtitles() {
    let cue = "测试字幕".repeat(300);
    let view = |id, revision: &str| {
        json!({
            "id":id,"revision":revision,"clips":[{"id":"clip","material_id":17}],
            "quality_checks":{"editorial":{"cuts":1,"cut_dialogue":[{"frame":85}]}},
            "items":[{"id":"cue","kind":"subtitle","text":cue}]
        })
    };
    let mut save = view(4, "saved");
    save["dry_run"] = json!(false);
    save["edited_ids"] = json!(["label"]);
    save["comment_ids"] = json!(["selected"]);
    let mut preview = view(4, "current");
    preview["dry_run"] = json!(true);
    let rhythm = |revision: &str| {
        json!({
            "id":4,"revision":revision,"comments":[{"id":"selected","text":cue}]
        })
    };
    let mut history = vec![Message::user("剪辑")];
    for (name, output) in [
        (
            "create_project",
            json!({
                "project":{"id":4,"title":"剪辑","timeline":{"subtitles":[cue]}},
                "rough_subtitles":{"imported_clips":1}
            }),
        ),
        ("get_project_composition", view(4, "first")),
        ("highlight_danmu", save),
        ("analyze_material_rhythm", rhythm("first")),
        ("get_project_composition", view(5, "other")),
        ("get_project_composition", view(4, "current")),
        ("get_project_composition", view(4, "current")),
        ("analyze_material_rhythm", rhythm("current")),
        ("edit_project_composition", preview),
        ("get_video_subtitle", json!({"subtitle":cue})),
        ("get_archive_subtitle", json!({"cues":[{"text":cue}]})),
        (
            "generate_materials",
            json!({
                "task_id":"task","status":"success","result":{"project_id":4,"material_ids":[17]},
                "rough_subtitles":{"imported_clips":1,"message":cue}
            }),
        ),
        ("prepare_rough_subtitles", json!({"id":4,"message":cue})),
        (
            "generate_video_subtitle",
            json!({"awaiting_user_approval":true,"started":false}),
        ),
    ] {
        history.extend(turn(name, output));
    }
    history.extend([Message::assistant("等待批准"), Message::user("继续")]);
    let sent = wire(ChatModel((), None).prepare(request(&history)));
    assert_eq!(result(&sent[2])["project"], json!({"id":4,"title":"剪辑"}));
    assert_eq!(result(&sent[2])["rough_subtitles"]["imported_clips"], 1);
    assert_eq!(result(&sent[4])["details_omitted"], true);
    let receipt = result(&sent[6]);
    assert_eq!(receipt["reload"], "get_project_composition");
    assert_eq!(receipt["dry_run"], false);
    assert_eq!(receipt["revision"], "saved");
    assert_eq!(receipt["edited_ids"], json!(["label"]));
    assert_eq!(receipt["comment_ids"], json!(["selected"]));
    assert_eq!(receipt["quality_checks"]["editorial"], json!({"cuts":1}));
    assert_eq!(result(&sent[8])["reload"], "analyze_material_rhythm");
    assert_eq!(sent[9..], wire(request(&history))[9..]);
}

#[test]
fn preview_error_and_unrelated_project_do_not_displace_the_saved_cut() {
    let view = json!({"id":4,"revision":"saved","items":[{"text":"字幕".repeat(500)}]});
    let mut preview = view.clone();
    preview["dry_run"] = json!(true);
    let mut history = vec![Message::user("检查")];
    for (name, output) in [
        ("get_project_composition", view.clone()),
        ("cut_project_ranges", preview),
        ("get_project_composition", json!({"id":9,"revision":"new"})),
        ("get_project_composition", json!({"id":4,"error":"stale"})),
        ("search_danmu_keywords", json!([view])),
    ] {
        history.extend(turn(name, output));
    }
    history.push(Message::assistant("检查完毕"));
    let original = request(&history);
    let prepared = ChatModel((), None).prepare(original.clone());
    assert_eq!(prepared.chat_history, original.chat_history);
}

#[test]
fn older_candidates_keep_every_range_and_archive_identifier() {
    let candidates = (0..5)
        .map(|start| {
            json!({
                "range":{"start":start,"end":start+30},"anchor":start+15,
                "comments":[{"text":"弹幕".repeat(100)}],
                "subtitles":[{"text":"开头"},{"text":"后半段已转题","end":start+30}]
            })
        })
        .collect::<Vec<_>>();
    let mut history = vec![Message::user("选段")];
    history.extend(turn(
        "find_clip_candidates",
        json!({"room_id":"r","live_id":"live","candidates":candidates}),
    ));
    history.extend(turn("get_archive_subtitle", json!({"cues":[]})));
    let sent = wire(ChatModel((), None).prepare(request(&history)));
    let summary = result(&sent[2]);
    assert_eq!(summary["room_id"], "r");
    assert_eq!(summary["live_id"], "live");
    assert_eq!(summary["reload"], "find_clip_candidates");
    for (index, item) in candidates.iter().enumerate() {
        assert_eq!(summary["candidates"][index]["range"], item["range"]);
        assert_eq!(summary["candidates"][index]["anchor"], item["anchor"]);
        assert!(summary["candidates"][index].get("comments").is_none());
        assert_eq!(summary["candidates"][index]["subtitles"], item["subtitles"]);
    }
}

#[test]
fn cumulative_wire_bytes_for_twenty_synthetic_model_turns() {
    let mut history = vec![Message::system("编辑"), Message::user("制作切片")];
    let mut before = 0;
    let mut after = 0;
    let mut text_before = 0;
    let mut text_after = 0;
    let measure = |request| {
        let messages = wire(request);
        let text: usize = messages
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap().len())
            .sum();
        (serde_json::to_vec(&messages).unwrap().len(), text)
    };
    let row = json!({"ts":42.5,"content":"这是合成测试弹幕"});
    let view = |revision| {
        json!({
            "id":4,"revision":revision,"clips":[{"material_id":17}],
            "items":vec![json!({"kind":"subtitle","text":"测试字幕","duration_frames":30});100]
        })
    };
    let cut = |revision, dry_run| {
        let mut output = view(revision);
        output["dry_run"] = json!(dry_run);
        output["edited_ids"] = json!(["cut"]);
        output
    };
    let rhythm = |revision| json!({"id":4,"revision":revision,"comments":vec![&row;60]});
    let steps = [
        ("get_danmu_record", json!({"danmu_record":vec![&row;300]})),
        ("search_danmu_keywords", json!({"matches":vec![&row;200]})),
        ("extract_video_frames", frames(&"AAAA".repeat(8192))),
        ("get_archive_subtitle", json!({"cues":[]})),
        (
            "generate_materials",
            json!({"result":{"project_id":4,"material_ids":[17]}}),
        ),
        ("get_project_composition", view("v1")),
        ("analyze_material_rhythm", rhythm("v1")),
        ("cut_project_ranges", cut("v1", true)),
        ("cut_project_ranges", cut("v2", false)),
        ("get_project_composition", view("v2")),
        ("analyze_material_rhythm", rhythm("v2")),
        ("highlight_danmu", cut("v2", true)),
        ("highlight_danmu", cut("v3", false)),
        ("get_project_composition", view("v3")),
        ("edit_project_composition", cut("v3", true)),
        ("edit_project_composition", cut("v4", false)),
        ("get_project_composition", view("v4")),
        ("preview_project_frames", {
            let mut preview = frames(&"AAAA".repeat(8192));
            preview["response"] = json!({"project_id":4,"frames":[120],"frame_count":1});
            preview
        }),
        ("get_project_composition", view("v4")),
    ];
    for index in 0..=steps.len() {
        let req = request(&history);
        let (bytes, text) = measure(with_tool_images(req.clone()));
        before += bytes;
        text_before += text;
        let (bytes, text) = measure(ChatModel((), None).prepare(req));
        after += bytes;
        text_after += text;
        if let Some((name, output)) = steps.get(index) {
            history.extend(turn(name, output.clone()));
        }
    }
    println!("20 turns: message bytes {before} -> {after}; tool text bytes {text_before} -> {text_after}");
    assert!(after * 3 < before);
    assert!(text_after * 3 < text_before);
}
