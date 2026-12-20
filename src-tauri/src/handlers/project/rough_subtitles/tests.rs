use super::*;

#[test]
fn dense_local_drafts_stay_flagged_when_prepared_again() {
    use crate::project::LocalAsr;

    let mut timeline = Timeline::from_materials(&[(1, 4.)]);
    let id = timeline.clips[0].id.clone();
    timeline.set_clip_subtitles(
        &id,
        vec![
            (0., 1., "手动校对".into()),
            (1., 2., "中午成了前边".into()),
            (2., 3., "那个什么在说".into()),
            (3., 4., "没事的可是".into()),
            (5., 6., "隐藏".into()),
        ],
    );
    timeline.subtitles[1].local_asr = Some(LocalAsr::TokenFiltered);
    for cue in &mut timeline.subtitles[2..] {
        cue.local_asr = Some(LocalAsr::Unscored);
    }
    let saved = Timeline::parse(&timeline.to_json()).unwrap();
    assert_eq!(saved, timeline);
    let report = Report::default().summary(1, &saved, 0);
    assert_eq!(report["local_cues"], 0); // Nothing newly recognized.
    assert_eq!(report["visible_cues"], 4);
    assert_eq!(report["segments"][0]["captioned_seconds"], 4.);
    assert_eq!(report["local_asr_cues"], 3);
    assert_eq!(report["segments"][0]["local_asr_cues"], 3);
    assert!(report["cues"][0]["local_asr"].is_null());
    assert_eq!(report["cues"][1]["local_asr"], "token_filtered");
    assert_eq!(report["cues"][2]["local_asr"], "unscored");
}

#[test]
fn preview_is_bounded_but_coverage_and_editor_text_are_not_truncated() {
    let mut timeline = Timeline::from_materials(&[(1, 100.), (2, 4.), (2, 1.)]);
    let first = timeline.clips[0].clone();
    let cues = (0..80)
        .rev()
        .map(|n| (n as f64, n as f64 + 1., "声".repeat(150)))
        .collect();
    add(&mut timeline.subtitles, &first, cues);
    let report = Report::default().summary(1, &timeline, 80);
    assert_eq!(report["visible_cues"], 80);
    assert_eq!(report["coverage"]["covered_clips"], 1);
    assert_eq!(report["missing_material_ids"], json!([2]));
    assert_eq!(report["cues_truncated"], true);
    assert_eq!(report["cues"].as_array().unwrap().len(), MAX_PREVIEW);
    assert_eq!(report["cues"][0]["start"], 0.);
    assert_eq!(report["cues"][0]["text"], "声".repeat(120));
    assert_eq!(timeline.subtitles[0].text, "声".repeat(150));
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn existing_then_srt_then_offline_miss_without_overwriting_anything() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    state.config.write().await.whisper_model.clear();
    let output = output_dir(&state).await;
    std::fs::create_dir_all(&output).unwrap();
    let srt = "1\n00:00:05,000 --> 00:00:09,000\nOriginal\n\n";
    std::fs::write(output.join("cut.srt"), srt).unwrap();
    let video = serde_json::from_value(json!({
        "id":0, "room_id":"1", "cover":"", "file":"cut.mp4", "note":"", "length":20,
        "size":1, "status":0, "bvid":"", "title":"Cut", "desc":"", "tags":"",
        "area":0, "created_at":"", "platform":"bilibili"
    }))
    .unwrap();
    let m = state.db.add_video(&video).await.unwrap().id;
    let saved = json!({
        "clips":[
            {"id":"manual","material_id":m,"start":5,"end":9},
            {"id":"trim","material_id":m,"start":6,"end":7},
            {"id":"other","material_id":m,"start":10,"end":15}
        ],
        "subtitles":[
            {"id":"user","clip_id":"manual","start":6,"end":7,"text":"Edited","extra":1},
            {"id":"hidden","clip_id":"trim","start":0,"end":2,"text":"Keep"}
        ],
        "editor_only":true
    });
    let row = serde_json::from_value(json!({
        "id":0,"room_id":"1","platform":"bilibili","title":"Cut","note":"","cover":"",
        "timeline":saved.to_string(),"profile":"","status":0,"bvid":"","created_at":"","updated_at":""
    }))
    .unwrap();
    let id = state.db.add_project(&row).await.unwrap().id;
    let result = prepare_rough_subtitles(&state, id).await.unwrap();
    assert_eq!(result["visible_cues"], 2);
    assert_eq!(result["local_asr_cues"], 0);
    assert_eq!(result["imported_cues"], 1);
    assert_eq!(result["missing_material_ids"], json!([m]));
    assert!(result["local_engine"].is_null());
    assert_eq!(result["cues"][0]["text"], "Edited");
    assert_eq!(result["cues"][1]["start"], 5.);
    assert_eq!(result["cues"][1]["end"], 9.);
    let mut actual: Value =
        serde_json::from_str(&state.db.get_project(id).await.unwrap().timeline).unwrap();
    let cue = actual["subtitles"].as_array_mut().unwrap().pop().unwrap();
    assert_eq!(cue["clip_id"], "trim");
    assert_eq!(actual, saved);
    let retry = prepare_rough_subtitles(&state, id).await.unwrap();
    assert_eq!(retry["imported_cues"], 0);
    assert_eq!(
        std::fs::read_to_string(output.join("cut.srt")).unwrap(),
        srt
    );
}
