use super::*;
use crate::database::{credentials::CredentialCipher, task::TaskRow, video::VideoRow};

async fn database() -> Database {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE videos (
            id INTEGER PRIMARY KEY, room_id TEXT, cover TEXT, file TEXT,
            note TEXT, length INTEGER, size INTEGER, status INTEGER, bvid TEXT,
            title TEXT, desc TEXT, tags TEXT, area INTEGER, created_at TEXT, platform TEXT,
            live_id TEXT, source TEXT, duration REAL, needs_project INTEGER DEFAULT 0,
            danmu_embedded INTEGER DEFAULT 0
        );
        CREATE TABLE tasks (
            id TEXT PRIMARY KEY, type TEXT, status TEXT, message TEXT,
            metadata TEXT, created_at TEXT
        );
        CREATE TABLE records (
            platform TEXT, parent_id TEXT, live_id TEXT PRIMARY KEY, room_id TEXT,
            title TEXT, length REAL, size INTEGER, created_at TEXT, cover TEXT
        );",
    )
    .execute(&pool)
    .await
    .unwrap();
    Database::new(
        pool,
        CredentialCipher::new(&[0; 32]).unwrap(),
        EventBus::new(),
    )
}

#[tokio::test]
async fn room_records_filter_platform_and_room_with_stable_pagination() {
    use ::recorder::platforms::PlatformType;

    let db = database().await;
    for (platform, room_id, live_id) in [
        (PlatformType::BiliBili, "same", "1000"),
        (PlatformType::BiliBili, "same", "2000"),
        (PlatformType::Douyin, "same", "3000"),
        (PlatformType::BiliBili, "other", "4000"),
    ] {
        db.add_record(platform, "parent", live_id, room_id, "title", None)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE records SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&db.pool)
        .await
        .unwrap();
    let first = db.get_room_records("bilibili", "same", 0, 1).await.unwrap();
    let second = db.get_room_records("bilibili", "same", 1, 1).await.unwrap();
    assert_eq!(first[0].live_id, "2000");
    assert_eq!(second[0].live_id, "1000");
    assert!(db
        .get_room_records("bilibili", "same", 2, 1)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.get_room_records("douyin", "same", 0, 20).await.unwrap()[0].live_id,
        "3000"
    );
    assert!(db.get_record("bilibili", "same", "3000").await.is_err());
    let group = db
        .get_archives_by_parent_id("douyin", "same", "parent")
        .await
        .unwrap();
    assert_eq!(group.len(), 1);
    assert_eq!(group[0].live_id, "3000");
}

async fn add_video(db: &Database) -> VideoRow {
    db.add_video(&VideoRow {
        id: 0,
        room_id: "1".into(),
        cover: "cover.jpg".into(),
        file: "clip.mp4".into(),
        note: "".into(),
        length: 10,
        size: 100,
        status: 0,
        bvid: "".into(),
        title: "clip".into(),
        desc: "".into(),
        tags: "".into(),
        area: 0,
        created_at: "2026-10-11".into(),
        platform: "bilibili".into(),
        live_id: "".into(),
        source: "".into(),
        duration: 10.0,
        danmu_embedded: false,
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn video_notifications_follow_committed_mutations() {
    let db = database().await;
    let mut changes = db.events.subscribe();
    let video = add_video(&db).await;
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "videos-changed"
    );
    assert_eq!(db.get_all_videos().await.unwrap()[0].id, video.id);
    assert!(db.get_videos("douyin", "1").await.unwrap().is_empty());
    assert_eq!(
        db.get_videos("bilibili", "1").await.unwrap()[0].id,
        video.id
    );

    db.update_video_note(video.id, "updated").await.unwrap();
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "videos-changed"
    );
    assert_eq!(db.get_video(video.id).await.unwrap().note, "updated");

    db.update_video_cover(video.id, "new.jpg").await.unwrap();
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "videos-changed"
    );
    assert_eq!(db.get_video(video.id).await.unwrap().cover, "new.jpg");

    db.delete_video(video.id).await.unwrap();
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "videos-changed"
    );
    assert!(db.get_all_videos().await.unwrap().is_empty());
    assert!(matches!(
        db.update_video_note(video.id, "gone").await,
        Err(DatabaseError::DB(sqlx::Error::RowNotFound))
    ));
    assert!(matches!(
        db.mark_video_posted(video.id, "BVgone", None).await,
        Err(DatabaseError::DB(sqlx::Error::RowNotFound))
    ));
    assert!(matches!(
        db.update_video_cover(video.id, "gone.jpg").await,
        Err(DatabaseError::DB(sqlx::Error::RowNotFound))
    ));

    sqlx::query("DROP TABLE videos")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(db.add_video(&video).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), changes.recv())
            .await
            .is_err()
    );
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn cover_edits_publish_complete_files_before_updating_the_video() {
    use crate::handlers::video::update_video_cover;
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let video = add_video(&state.db).await;
    let output = root.path().join("output");
    fs::create_dir_all(&output).unwrap();
    let path = output.join("clip.jpg");
    let mut changes = state.events.subscribe();
    let edit = |data: &str| update_video_cover(state.clone(), video.id, data.to_owned());

    fs::create_dir(&path).unwrap();
    assert!(edit("data:image/jpeg;base64,bmV3").await.is_err());
    assert_eq!(
        state.db.get_video_cover(video.id).await.unwrap(),
        video.cover
    );
    fs::remove_dir(&path).unwrap();

    fs::write(&path, b"original").unwrap();
    assert!(edit("data:image/jpeg;base64,").await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"original");
    let previous = fs::File::open(&path).unwrap();
    edit("data:image/jpeg;base64,bmV3").await.unwrap();
    assert_eq!(std::io::read_to_string(previous).unwrap(), "original");
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(
        state.db.get_video_cover(video.id).await.unwrap(),
        "clip.jpg"
    );
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.client_event().name, "videos-changed");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), changes.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn material_notes_and_posting_update_only_their_own_fields() {
    use ::recorder::platforms::bilibili::profile::Profile;

    let db = database().await;
    let id = add_video(&db).await.id;
    let mut changes = db.events.subscribe();
    let profile = Profile {
        title: "legacy title".into(),
        desc: "description".into(),
        tag: "tags".into(),
        tid: 42,
        ..Default::default()
    };
    let (note, posted) = tokio::join!(
        db.update_video_note(id, " new note "),
        db.mark_video_posted(id, "BVfirst", Some(&profile)),
    );
    note.unwrap();
    posted.unwrap();
    let first = db.get_video(id).await.unwrap();
    assert_eq!(first.note, " new note ");
    assert_eq!((first.status, first.bvid.as_str()), (1, "BVfirst"));
    assert_eq!(first.title, profile.title);
    assert_eq!(first.desc, profile.desc);
    assert_eq!(first.tags, profile.tag);
    assert_eq!(first.area, 42);

    db.mark_video_posted(id, "BVsecond", None).await.unwrap();
    db.update_video_note(id, "").await.unwrap();
    let second = db.get_video(id).await.unwrap();
    assert!(second.note.is_empty());
    assert_eq!((second.status, second.bvid.as_str()), (1, "BVsecond"));
    assert_eq!(second.title, first.title);
    assert_eq!(second.desc, first.desc);
    assert_eq!(second.tags, first.tags);
    assert_eq!(second.area, first.area);
    for _ in 0..4 {
        let event = tokio::time::timeout(std::time::Duration::from_secs(1), changes.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.client_event().name, "videos-changed");
    }
}

#[tokio::test]
async fn tasks_notify_on_creation_progress_completion_and_deletion() {
    let db = database().await;
    let mut changes = db.events.subscribe();
    let task = TaskRow::pending("test", "clip_range", "waiting", r#"{"ranges":[]}"#);
    db.add_task(&task).await.unwrap();
    let stored = db.get_task("test").await.unwrap();
    assert_eq!(stored.task_type, "clip_range");
    assert_eq!(stored.status, "pending");
    assert_eq!(stored.message, "waiting");
    assert_eq!(stored.metadata, r#"{"ranges":[]}"#);
    let created = chrono::DateTime::parse_from_rfc3339(&stored.created_at).unwrap();
    assert_eq!(created.offset().local_minus_utc(), 0);
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "tasks-changed"
    );
    // A failed duplicate insert must not advertise a successful change.
    assert!(db.add_task(&task).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), changes.recv())
            .await
            .is_err()
    );
    for status in ["processing", "success"] {
        for _ in 0..if status == "processing" { 100 } else { 1 } {
            db.update_task(&task.id, status, status, None)
                .await
                .unwrap();
        }
        assert_eq!(
            changes.recv().await.unwrap().client_event().name,
            "tasks-changed"
        );
        assert_eq!(db.get_task(&task.id).await.unwrap().status, status);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), changes.recv())
                .await
                .is_err()
        );
    }
    db.delete_task(&task.id).await.unwrap();
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "tasks-changed"
    );
    assert!(db.get_tasks().await.unwrap().is_empty());
}

#[tokio::test]
async fn cancelled_task_cannot_be_revived_by_late_progress_or_completion() {
    let db = database().await;
    let task = db
        .generate_task("encode_video_subtitle", "waiting", "{}")
        .await
        .unwrap();
    db.update_task(&task.id, "cancelled", "任务取消", None)
        .await
        .unwrap();
    for status in ["processing", "success", "failed"] {
        db.update_task(&task.id, status, "late update", Some("{\"late\":true}"))
            .await
            .unwrap();
        let row = db.get_task(&task.id).await.unwrap();
        assert_eq!(row.status, "cancelled");
        assert_eq!(row.message, "任务取消");
        assert_eq!(row.metadata, "{}");
    }
}

#[tokio::test]
async fn completed_task_cannot_be_overwritten_by_cancellation_or_late_progress() {
    let db = database().await;
    for status in ["success", "completed", "failed", "error"] {
        let task = db
            .generate_task("encode_video_subtitle", "waiting", "{}")
            .await
            .unwrap();
        db.update_task(&task.id, status, "finished", Some("{\"finished\":true}"))
            .await
            .unwrap();
        assert!(!db.cancel_task_if_active(&task.id).await.unwrap());
        for late_status in ["pending", "processing"] {
            db.update_task(&task.id, late_status, "late", Some("{}"))
                .await
                .unwrap();
        }
        for metadata in [None, Some("{\"cancelled\":true}")] {
            db.update_task(&task.id, "cancelled", "任务取消", metadata)
                .await
                .unwrap();
            let row = db.get_task(&task.id).await.unwrap();
            assert_eq!(row.status, status);
            assert_eq!(row.message, "finished");
            assert_eq!(row.metadata, "{\"finished\":true}");
        }
    }
}

#[tokio::test]
async fn failed_task_commit_does_not_announce_success() {
    use crate::progress::progress_reporter::ProgressReporter;
    let db = std::sync::Arc::new(database().await);
    let task = db.generate_task("export_project", "", "{}").await.unwrap();
    let reporter = ProgressReporter::new(db.clone(), &db.events, &task.id)
        .await
        .unwrap();
    let mut events = db.events.subscribe();
    db.pool.close().await;
    assert!(reporter.finish_task("导出", &Ok(())).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), events.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cancellation_claim_only_succeeds_once_for_active_tasks() {
    let db = database().await;
    for status in ["pending", "processing"] {
        let task = db
            .generate_task("encode_video_subtitle", "waiting", "{}")
            .await
            .unwrap();
        db.update_task(&task.id, status, "working", None)
            .await
            .unwrap();
        assert!(db.cancel_task_if_active(&task.id).await.unwrap());
        assert!(!db.cancel_task_if_active(&task.id).await.unwrap());
        let row = db.get_task(&task.id).await.unwrap();
        assert_eq!(row.status, "cancelled");
        assert_eq!(row.message, "任务取消");
    }
    assert!(!db.cancel_task_if_active("missing").await.unwrap());
}

#[tokio::test]
async fn recording_statistics_notify_after_committing_and_coalesce_bursts() {
    let db = database().await;
    let mut changes = db.events.subscribe();
    db.add_record(
        ::recorder::platforms::PlatformType::BiliBili,
        "parent",
        "live",
        "1",
        "title",
        None,
    )
    .await
    .unwrap();
    changes.recv().await.unwrap();
    for _ in 0..100 {
        db.update_record_delta("live", 0.5, 10).await.unwrap();
    }
    assert_eq!(
        changes.recv().await.unwrap().client_event().name,
        "records-changed"
    );
    let record = db.get_record("bilibili", "1", "live").await.unwrap();
    assert_eq!(record.length, 50.0);
    assert_eq!(record.size, 1_000);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), changes.recv())
            .await
            .is_err()
    );
    assert!(db.update_record_delta("live", 1.0, u64::MAX).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(1_100), changes.recv())
            .await
            .is_err()
    );
}
