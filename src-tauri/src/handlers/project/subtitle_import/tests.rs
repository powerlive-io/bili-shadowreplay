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

// No application State, HTTP client, system proxy, media probe or transcription.
#[tokio::test]
async fn import_saved_only_appends_to_bare_clips_and_rejects_stale_writes() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path();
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
            timeline: saved().to_string(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: "t0".into(),
            updated_at: "t0".into(),
        })
        .await
        .unwrap();
    let id = project.id;
    let missing = import_saved(&db, output, &project, None, false)
        .await
        .unwrap();
    assert_eq!((missing.skipped_existing, missing.skipped_no_cues), (1, 3));
    assert_eq!(db.get_project(id).await.unwrap().updated_at, "t0");

    std::fs::write(output.join("cut.srt"), SRT).unwrap();
    // A linked sidecar is not a regular local SRT, even when its target exists.
    #[cfg(unix)]
    std::os::unix::fs::symlink(output.join("cut.srt"), output.join("intro.srt")).unwrap();
    let one = import_saved(&db, output, &project, Some("cut"), false)
        .await
        .unwrap();
    assert_eq!(
        json!(one),
        json!({
            "project_id":id, "imported_clips":1, "imported_cues":2,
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
    assert!(import_saved(&db, output, &project, None, false)
        .await
        .unwrap_err()
        .contains("changed"));
    assert_eq!(db.get_project(id).await.unwrap().timeline, first.timeline);

    let rest = import_saved(&db, output, &first, None, false)
        .await
        .unwrap();
    assert_eq!(
        json!(rest),
        json!({
            "project_id":id, "imported_clips":1, "imported_cues":1,
            "skipped_existing":2, "skipped_no_cues":1
        })
    );
    let second = db.get_project(id).await.unwrap();
    let retry = import_saved(&db, output, &second, None, false)
        .await
        .unwrap();
    assert_eq!((retry.imported_cues, retry.skipped_existing), (0, 3));
    let unchanged = db.get_project(id).await.unwrap();
    assert_eq!(unchanged.timeline, second.timeline);
    assert_eq!(unchanged.updated_at, second.updated_at);
    let better = "1\n00:00:03,500 --> 00:00:04,500\nConflict\n\n2\n00:00:04,500 --> 00:00:06,500\nMissing line\n";
    std::fs::write(output.join("cut.srt"), better).unwrap();
    assert!(import_saved(&db, output, &second, None, true)
        .await
        .is_err());
    let gap = import_saved(&db, output, &second, Some("cut"), true)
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
        import_saved(&db, output, &actual, Some("cut"), true)
            .await
            .unwrap()
            .imported_cues,
        0
    );
}
