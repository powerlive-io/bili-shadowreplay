use super::*;
use crate::database::credentials::CredentialCipher;
use crate::events::EventBus;
use serde_json::Value;

const SRT: &str = "\
1
00:00:01,000 --> 00:00:03,000
Before

2
00:00:03,250 --> 00:00:04,000
First

3
00:00:06,500 --> 00:00:07,500
Last

4
00:00:08,000 --> 00:00:09,000
After
";

fn saved() -> Value {
    json!({
        "clips":[
            {"id":"intro","material_id":2,"start":0,"end":2},
            {"id":"cut","material_id":1,"start":3,"end":7,"volume":1.0},
            {"id":"repeat","material_id":1,"start":0,"end":3},
            {"id":"human","material_id":1,"start":3,"end":7}
        ],
        "subtitles":[{"id":"edited","clip_id":"human","start":0,"end":1,"text":"Hidden","extra":1}],
        "subtitle_style":{"fontSize":48}, "danmu":true, "render_settings":{"quality":"high"},
        "tracks":[], "audio_tracks":[], "editor_only":true
    })
}

#[test]
fn a_three_second_trim_and_preceding_clip_are_applied_exactly_once() {
    let mut timeline = Timeline::parse(&saved().to_string()).unwrap();
    let selected = targets(&timeline, Some("cut")).unwrap();
    assert_eq!(selected.len(), 1);
    let clip = &selected[0];
    let cues = clip_cues(clip, &srt_cues(SRT));
    assert_eq!(
        cues,
        [(3.25, 4.0, "First".into()), (6.5, 7.5, "Last".into())]
    );
    timeline.set_clip_subtitles(&clip.id, cues);
    assert_eq!(
        timeline.subtitle_span(&timeline.subtitles[1]),
        Some((2.25, 3.0))
    );
    assert_eq!(
        timeline.subtitle_span(&timeline.subtitles[2]),
        Some((5.5, 6.0))
    );
    assert!(clip_cues(clip, &[(7.0, 8.0, "after".into()), (4.0, 5.0, " ".into())]).is_empty());
}

#[test]
fn a_bad_selector_or_ambiguous_clip_never_broadens_the_import() {
    let mut timeline = Timeline::parse(&saved().to_string()).unwrap();
    assert!(targets(&timeline, Some("unknown")).is_err());
    timeline.clips[0].id = "cut".into();
    assert!(targets(&timeline, Some("cut")).is_err());
    assert!(targets(&timeline, None).is_err());
}

#[test]
fn only_accepted_whole_lines_replace_visible_drafts_on_their_own_anchor() {
    let mut timeline = Timeline::parse(&saved().to_string()).unwrap();
    let clip = timeline.clips[1].clone(); // [3, 7)
    let mut right = clip.clone();
    right.id = "right".into();
    right.start = 7.;
    right.end = 9.;
    timeline.clips.push(right.clone());
    for (id, anchor, start, end, text) in [
        ("hidden", "cut", 2., 3., "outside"),
        ("blocked", "cut", 3., 4., "keep"),
        ("blank", "cut", 5., 5.5, " "),
        ("untouched", "cut", 5.5, 6., "keep"),
        ("split", "right", 6.5, 8., "same source"),
        ("repeat", "human", 6.5, 8., "same source"),
        ("first", "cut", 6., 6.5, "replace"),
        ("split", "cut", 6.5, 8., "replace"),
    ] {
        timeline.subtitles.push(TimelineSubtitle {
            id: id.into(),
            clip_id: anchor.into(),
            start,
            end,
            text: text.into(),
            emphasis: None,
            local_asr: Some(crate::project::LocalAsr::Unscored),
        });
    }
    timeline.subtitles.last_mut().unwrap().local_asr =
        Some(crate::project::LocalAsr::TokenFiltered);
    add(
        &mut timeline.subtitles,
        &clip,
        vec![(4., 4.5, "edited".into())],
    );
    let mut cues = vec![
        (2.5, 3.5, "overlaps hidden".into()),
        (3.5, 4.1, "overlaps edit".into()),
        (5., 5.5, "overlaps blank".into()),
        (5.5, 6., " ".into()),
        (5.9, 5.8, "invalid".into()),
        (7., 8., "only on right".into()),
    ];
    let original = timeline.subtitles.clone();
    assert_eq!(merge_recognized(&mut timeline, &clip, vec![]), (0, 0));
    assert_eq!(merge_recognized(&mut timeline, &clip, cues.clone()), (0, 0));
    assert_eq!(timeline.subtitles, original);
    cues.extend([(6., 7.5, "whole".into()), (4.5, 5., "gap".into())]);
    assert_eq!(merge_recognized(&mut timeline, &clip, cues.clone()), (2, 2));
    let mut kept = original;
    kept.retain(|s| s.text != "replace");
    let (retained, added) = timeline.subtitles.split_at(kept.len());
    assert_eq!(retained, kept);
    assert_eq!(added[0].end, 7.5);
    assert_eq!(added[1].text, "gap");
    assert!(added
        .iter()
        .all(|s| s.local_asr.is_none() && s.clip_id == "cut"));
    let once = timeline.subtitles.clone();
    assert_eq!(merge_recognized(&mut timeline, &clip, cues), (0, 0));
    assert_eq!(timeline.subtitles, once);
    assert_eq!(
        merge_recognized(&mut timeline, &right, vec![(6., 7.5, "whole".into())]),
        (1, 1)
    );
    assert_eq!(timeline.subtitles.last().unwrap().start, 6.);
}

// No application State, HTTP client, system proxy, media probe or transcription.
async fn fixture(timeline: Value) -> (Database, ProjectRow) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for migration in crate::get_migrations() {
        sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
         VALUES (1, '1', '', 'cut.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili'),
                (2, '1', '', 'intro.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili');",
    )
    .execute(&pool)
    .await
    .unwrap();
    let db = Database::new(
        pool,
        CredentialCipher::new(&[0; 32]).unwrap(),
        EventBus::new(),
    );
    let project = db
        .add_project(&ProjectRow {
            id: 0,
            room_id: "1".into(),
            platform: "bilibili".into(),
            title: "cut".into(),
            note: String::new(),
            cover: String::new(),
            timeline: timeline.to_string(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: "t0".into(),
            updated_at: "t0".into(),
        })
        .await
        .unwrap();
    (db, project)
}

#[tokio::test]
async fn import_saved_only_appends_to_bare_clips_and_rejects_stale_writes() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path();
    let (db, project) = fixture(saved()).await;
    let id = project.id;
    let missing = import_saved(&db, output, &project, None, false, false)
        .await
        .unwrap();
    assert_eq!((missing.skipped_existing, missing.skipped_no_cues), (1, 3));
    assert_eq!(db.get_project(id).await.unwrap().updated_at, "t0");

    std::fs::write(output.join("cut.srt"), SRT).unwrap();
    // A linked sidecar is not a regular local SRT, even when its target exists.
    #[cfg(unix)]
    std::os::unix::fs::symlink(output.join("cut.srt"), output.join("intro.srt")).unwrap();
    let one = import_saved(&db, output, &project, Some("cut"), false, false)
        .await
        .unwrap();
    assert_eq!(
        json!(one),
        json!({
            "project_id":id, "imported_clips":1, "imported_cues":2, "replaced_local_cues":0,
            "skipped_existing":0, "skipped_no_cues":0
        })
    );
    let first = db.get_project(id).await.unwrap();
    let mut actual: Value = serde_json::from_str(&first.timeline).unwrap();
    let added = actual["subtitles"].as_array_mut().unwrap().split_off(1);
    assert_eq!(actual, saved());
    assert_eq!(added.len(), 2);
    assert_eq!(added[0]["clip_id"], "cut");
    assert_eq!(added[0]["start"], 3.25);
    assert_eq!(added[1]["end"], 7.5);
    assert!(import_saved(&db, output, &project, None, false, false)
        .await
        .unwrap_err()
        .contains("changed"));
    assert_eq!(db.get_project(id).await.unwrap().timeline, first.timeline);

    let rest = import_saved(&db, output, &first, None, false, false)
        .await
        .unwrap();
    assert_eq!(
        json!(rest),
        json!({
            "project_id":id, "imported_clips":1, "imported_cues":1, "replaced_local_cues":0,
            "skipped_existing":2, "skipped_no_cues":1
        })
    );
    let second = db.get_project(id).await.unwrap();
    let retry = import_saved(&db, output, &second, None, false, false)
        .await
        .unwrap();
    assert_eq!((retry.imported_cues, retry.skipped_existing), (0, 3));
    let unchanged = db.get_project(id).await.unwrap();
    assert_eq!(unchanged.timeline, second.timeline);
    assert_eq!(unchanged.updated_at, second.updated_at);
    let better = "1\n00:00:03,500 --> 00:00:04,500\nConflict\n\n2\n00:00:04,500 --> 00:00:06,500\nMissing line\n";
    std::fs::write(output.join("cut.srt"), better).unwrap();
    assert!(import_saved(&db, output, &second, None, true, false)
        .await
        .is_err());
    let gap = import_saved(&db, output, &second, Some("cut"), true, false)
        .await
        .unwrap();
    assert_eq!(gap.imported_cues, 1);
    let actual = db.get_project(id).await.unwrap();
    let mut json: Value = serde_json::from_str(&actual.timeline).unwrap();
    let added = json["subtitles"].as_array_mut().unwrap().pop().unwrap();
    assert_eq!(added["text"], "Missing line");
    assert_eq!(
        json,
        serde_json::from_str::<Value>(&second.timeline).unwrap()
    );
    assert_eq!(
        import_saved(&db, output, &actual, Some("cut"), true, false)
            .await
            .unwrap()
            .imported_cues,
        0
    );
}

#[tokio::test]
async fn replacing_drafts_is_opt_in_scoped_lossless_and_atomic() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path();
    let mut original = saved();
    original["subtitles"].as_array_mut().unwrap().extend([
        json!({"id":"draft","clip_id":"cut","start":3,"end":4,"text":"draft","local_asr":"unscored"}),
        json!({"id":"draft","clip_id":"human","start":3,"end":4,"text":"repeat","local_asr":"token_filtered","extra":"keep"}),
        json!({"id":"final","clip_id":"cut","start":6,"end":7,"text":"final","extra":[1,2]}),
    ]);
    let (db, project) = fixture(original.clone()).await;
    let id = project.id;
    let target = Some("cut");
    let path = output.join("cut.srt");
    std::fs::write(&path, "").unwrap();
    let empty = import_saved(&db, output, &project, target, false, true)
        .await
        .unwrap();
    assert_eq!((empty.imported_cues, empty.replaced_local_cues), (0, 0));
    std::fs::write(&path, [0xff]).unwrap();
    assert!(import_saved(&db, output, &project, target, false, true)
        .await
        .is_err());
    std::fs::write(&path, SRT).unwrap();
    assert!(import_saved(&db, output, &project, target, true, true)
        .await
        .is_err());
    for fill_gaps in [false, true] {
        let result = import_saved(&db, output, &project, target, fill_gaps, false)
            .await
            .unwrap();
        assert_eq!((result.imported_cues, result.replaced_local_cues), (0, 0));
    }
    assert_eq!(db.get_project(id).await.unwrap().updated_at, "t0");

    let result = import_saved(&db, output, &project, target, false, true)
        .await
        .unwrap();
    assert_eq!((result.imported_cues, result.replaced_local_cues), (1, 1));
    let updated = db.get_project(id).await.unwrap();
    let mut actual: Value = serde_json::from_str(&updated.timeline).unwrap();
    let new = actual["subtitles"].as_array_mut().unwrap().pop().unwrap();
    assert_eq!(new["text"], "First");
    assert_eq!(new["clip_id"], "cut");
    assert!(new.get("local_asr").is_none());
    original["subtitles"].as_array_mut().unwrap().remove(1);
    assert_eq!(actual, original);
    assert!(import_saved(&db, output, &project, None, false, true)
        .await
        .unwrap_err()
        .contains("changed"));
    assert_eq!(db.get_project(id).await.unwrap().timeline, updated.timeline);

    let all = import_saved(&db, output, &updated, None, false, true)
        .await
        .unwrap();
    assert_eq!(
        (
            all.imported_clips,
            all.imported_cues,
            all.replaced_local_cues
        ),
        (2, 3, 1)
    );
    let saved = db.get_project(id).await.unwrap();
    let retry = import_saved(&db, output, &saved, None, false, true)
        .await
        .unwrap();
    assert_eq!((retry.imported_cues, retry.replaced_local_cues), (0, 0));
    let unchanged = db.get_project(id).await.unwrap();
    assert_eq!(unchanged.timeline, saved.timeline);
    assert_eq!(unchanged.updated_at, saved.updated_at);
}
