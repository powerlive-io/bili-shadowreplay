use sqlx::query::Query;
use sqlx::sqlite::SqliteArguments;
use sqlx::types::Json;
use sqlx::Sqlite;

use super::audio::AudioRow;
use super::upload::{insert_upload, UploadRow};
use super::video::VideoRow;
use super::Database;
use super::DatabaseError;
use crate::events::DataChange;

/// A project (切片): an edit of one or more materials that is exported and
/// uploaded. `timeline` holds [`crate::project::Timeline`] JSON and `profile`
/// the upload form carried over from before uploads existed.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct ProjectRow {
    pub id: i64,
    pub room_id: String,
    pub platform: String,
    pub title: String,
    pub note: String,
    /// Upload cover relative to the output directory; empty to use the first
    /// material's thumbnail.
    pub cover: String,
    pub timeline: String,
    pub profile: String,
    /// 0 = not posted, 1 = posted.
    pub status: i64,
    pub bvid: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct ProjectIndexRow {
    pub id: i64,
    pub room_id: String,
    pub platform: String,
    pub title: String,
    pub note: String,
    pub updated_at: String,
}

fn insert_project(project: &ProjectRow) -> Query<'_, Sqlite, SqliteArguments<'_>> {
    sqlx::query(
        "INSERT INTO projects (room_id, platform, title, note, cover, timeline, profile, status, bvid, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&project.room_id)
    .bind(&project.platform)
    .bind(&project.title)
    .bind(&project.note)
    .bind(&project.cover)
    .bind(&project.timeline)
    .bind(&project.profile)
    .bind(project.status)
    .bind(&project.bvid)
    .bind(&project.created_at)
    .bind(&project.updated_at)
}

impl Database {
    // A single bound array keeps the statement stable and avoids SQLite's
    // parameter limit. IN returns each existing asset once, not in clip order.
    pub(crate) async fn project_videos(&self, ids: &[i64]) -> Result<Vec<VideoRow>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(
            sqlx::query_as("SELECT * FROM videos WHERE id IN (SELECT value FROM json_each(?))")
                .bind(Json(ids))
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn project_audio_files(
        &self,
        ids: &[i64],
    ) -> Result<Vec<AudioRow>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(
            sqlx::query_as(
                "SELECT * FROM audio_files WHERE id IN (SELECT value FROM json_each(?))",
            )
            .bind(Json(ids))
            .fetch_all(&self.pool)
            .await?,
        )
    }

    pub(crate) async fn project_material_covers(
        &self,
        ids: &[i64],
    ) -> Result<Vec<(i64, String)>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_as(
            "SELECT id, cover FROM videos WHERE id IN (SELECT value FROM json_each(?))",
        )
        .bind(Json(ids))
        .fetch_all(&self.pool)
        .await?)
    }

    pub(crate) async fn missing_project_materials(&self, ids: &[i64]) -> Vec<i64> {
        self.missing_project_ids(
            ids,
            "SELECT value FROM json_each(?) WHERE value NOT IN (SELECT id FROM videos) ORDER BY key",
            |id| self.get_video(id),
        )
        .await
    }

    pub(crate) async fn missing_project_audio_files(&self, ids: &[i64]) -> Vec<i64> {
        self.missing_project_ids(
            ids,
            "SELECT value FROM json_each(?) WHERE value NOT IN (SELECT id FROM audio_files) ORDER BY key",
            |id| self.get_audio_file(id),
        )
        .await
    }

    // Replay deletions in timeline order: removing a clip can reanchor audio.
    // Only absence authorizes removal, not a failed query or unreadable metadata.
    async fn missing_project_ids<T, F>(
        &self,
        ids: &[i64],
        query: &str,
        lookup: impl Fn(i64) -> F,
    ) -> Vec<i64>
    where
        F: std::future::Future<Output = Result<T, DatabaseError>>,
    {
        if ids.is_empty() {
            return Vec::new();
        }
        if let Ok(missing) = sqlx::query_scalar(query)
            .bind(Json(ids))
            .fetch_all(&self.pool)
            .await
        {
            return missing;
        }
        let mut missing = Vec::new();
        for &id in ids {
            if let Err(DatabaseError::DB(sqlx::Error::RowNotFound)) = lookup(id).await {
                missing.push(id);
            }
        }
        missing
    }

    /// Paged discovery for the assistant; upload profiles and edit timelines never enter model context.
    pub async fn project_index(
        &self,
        room: Option<(&str, &str)>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ProjectIndexRow>, DatabaseError> {
        let (platform, room_id) = room.map_or((None, None), |(p, id)| (Some(p), Some(id)));
        Ok(sqlx::query_as(
            "SELECT id, room_id, platform, title, note, updated_at FROM projects
             WHERE (?1 IS NULL OR (platform = ?1 AND room_id = ?2))
             ORDER BY updated_at DESC, id DESC LIMIT ?3 OFFSET ?4",
        )
        .bind(platform)
        .bind(room_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_projects(&self) -> Result<Vec<ProjectRow>, DatabaseError> {
        Ok(
            sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects ORDER BY updated_at DESC;")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn get_project(&self, id: i64) -> Result<ProjectRow, DatabaseError> {
        Ok(
            sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn add_project(&self, project: &ProjectRow) -> Result<ProjectRow, DatabaseError> {
        let result = insert_project(project).execute(&self.pool).await?;
        self.notify_change(DataChange::Projects);
        Ok(ProjectRow {
            id: result.last_insert_rowid(),
            ..project.clone()
        })
    }

    /// Give a video from before projects its project, the record of its upload
    /// when it was posted, and mark it migrated, all at once: a failure or crash
    /// must not create a second project for it on the next start.
    pub async fn add_legacy_project(
        &self,
        video_id: i64,
        project: &ProjectRow,
        upload: Option<UploadRow>,
    ) -> Result<ProjectRow, DatabaseError> {
        let mut transaction = self.pool.begin().await?;
        let id = insert_project(project)
            .execute(&mut *transaction)
            .await?
            .last_insert_rowid();
        if let Some(upload) = upload {
            let upload = UploadRow {
                source_id: id,
                ..upload
            };
            insert_upload(&upload).execute(&mut *transaction).await?;
        }
        sqlx::query("UPDATE videos SET needs_project = 0 WHERE id = $1")
            .bind(video_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.notify_change(DataChange::Projects);
        self.notify_change(DataChange::Uploads);
        Ok(ProjectRow {
            id,
            ..project.clone()
        })
    }

    // Each update writes only its own columns: a whole-row write from a stale
    // read would undo a concurrent change to another column, such as the
    // editor saving the timeline while the title is saved.

    /// Save the title, the note or both; `None` keeps a column as it is.
    /// A guarded rename returns the current title if the editor's base is stale.
    pub async fn update_project_info(
        &self,
        id: i64,
        title: Option<&str>,
        note: Option<&str>,
        expected_title: Option<&str>,
        updated_at: &str,
    ) -> Result<Option<String>, DatabaseError> {
        let updated = sqlx::query(
            "UPDATE projects SET title = COALESCE($1, title), note = COALESCE($2, note), updated_at = $3
             WHERE id = $4 AND ($5 IS NULL OR title = $5)",
        )
        .bind(title)
        .bind(note)
        .bind(updated_at)
        .bind(id)
        .bind(expected_title)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(Some(self.get_project(id).await?.title));
        }
        self.notify_change(DataChange::Projects);
        Ok(None)
    }

    /// Replace the timeline only if it is still `expected`. False when it
    /// changed since it was read.
    pub async fn replace_project_timeline(
        &self,
        id: i64,
        expected: &str,
        timeline: &str,
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        let replaced = sqlx::query(
            "UPDATE projects SET timeline = $1, updated_at = $2 WHERE id = $3 AND timeline = $4",
        )
        .bind(timeline)
        .bind(updated_at)
        .bind(id)
        .bind(expected)
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1;
        if replaced {
            self.notify_change(DataChange::Projects);
        }
        Ok(replaced)
    }

    pub async fn set_project_cover(&self, id: i64, cover: &str) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE projects SET cover = $1 WHERE id = $2")
            .bind(cover)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Projects);
        Ok(())
    }

    pub async fn mark_project_posted(&self, id: i64, bvid: &str) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE projects SET status = 1, bvid = $1 WHERE id = $2")
            .bind(bvid)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Projects);
        Ok(())
    }

    pub async fn delete_project(&self, id: i64) -> Result<(), DatabaseError> {
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Projects);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;

    async fn database() -> Database {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for migration in crate::get_migrations() {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        )
    }

    fn project() -> ProjectRow {
        ProjectRow {
            id: 0,
            room_id: "1".into(),
            platform: "bilibili".into(),
            title: "old title".into(),
            note: String::new(),
            cover: String::new(),
            timeline: "old timeline".into(),
            profile: String::new(),
            status: 0,
            bvid: String::new(),
            created_at: "2026-10-18".into(),
            updated_at: "2026-10-18".into(),
        }
    }

    async fn seed_assets(db: &Database) {
        sqlx::raw_sql(
            "INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES (1, '1', '', 'a.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili'),
                    (2, '1', '', 'b.mp4', '', 20, 1, 0, '', '', '', '', 0, '', 'bilibili');
             INSERT INTO audio_files (id, file, created_at)
             VALUES (1, 'audio/a.wav', ''), (9007199254740993, 'audio/b.wav', '');",
        )
        .execute(&db.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn project_assets_are_filtered_and_deduplicated_without_a_bind_per_clip() {
        let db = database().await;
        seed_assets(&db).await;
        assert!(db.project_videos(&[]).await.unwrap().is_empty());
        assert!(db.project_audio_files(&[]).await.unwrap().is_empty());

        let mut ids = vec![404; 33_000];
        ids.extend([2, 2, 9_007_199_254_740_993, 9_007_199_254_740_993]);
        let videos = db.project_videos(&ids).await.unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].file, "b.mp4");
        let audio = db.project_audio_files(&ids).await.unwrap();
        assert_eq!(audio.len(), 1);
        assert_eq!(audio[0].file, "audio/b.wav");
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn project_upload_uses_first_clip_for_frames_but_all_materials_for_danmu() {
        use crate::handlers::upload::{create_upload, get_uploads};

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        seed_assets(db).await;
        sqlx::raw_sql(
            "UPDATE videos SET duration = length, cover = 'a.jpg';
             UPDATE videos SET cover = 'b.jpg', danmu_embedded = 1 WHERE id = 2;",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let mut timeline =
            crate::project::Timeline::from_materials(&[(2, 3.0), (1, 2.0), (2, 1.0)]);
        timeline.danmu = true;
        timeline.render_settings.bitrate_kbps = 5000;
        let row = db
            .add_project(&ProjectRow {
                timeline: timeline.to_json(),
                ..project()
            })
            .await
            .unwrap();
        let view = create_upload(
            state.clone(),
            "project".into(),
            row.id,
            String::new(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(view.source_state, "render");
        assert_eq!(view.render_settings, timeline.render_settings);
        assert_eq!(view.display_cover, "b.jpg");
        assert_eq!(view.video.unwrap().path, "b.mp4");
        assert!(view.danmu && view.danmu_embedded && !view.danmu_available);

        let output = root.path().join("output");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("a.danmu.json"), "[]").unwrap();
        let view = get_uploads(state.clone()).await.unwrap().pop().unwrap();
        assert!(view.danmu_available && !view.danmu_embedded);

        sqlx::query("DELETE FROM videos WHERE id = 2")
            .execute(&db.pool)
            .await
            .unwrap();
        let view = get_uploads(state).await.unwrap().pop().unwrap();
        assert!(view.video.is_none() && view.display_cover.is_empty());
        assert!(view.danmu_available);
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn project_list_uses_only_first_clip_covers_and_preserves_list_order() {
        use crate::handlers::project::{
            get_media_list_item, get_projects, MediaKind, MediaListItem,
        };

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        seed_assets(db).await;
        sqlx::raw_sql(
            "UPDATE videos SET cover = 'first.jpg' WHERE id = 1;
             UPDATE videos SET cover = 'other.jpg', length = 'invalid' WHERE id = 2;",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let clips = |id| crate::project::Timeline::from_materials(&[(id, 2.0), (2, 3.0)]).to_json();
        for (updated, cover, timeline) in [
            ("1", "", clips(1)),
            ("2", "", clips(404)),
            ("3", "custom.jpg", clips(2)),
            ("4", "", "invalid".into()),
            ("5", "", clips(1)),
            ("6", "", clips(2)),
        ] {
            db.add_project(&ProjectRow {
                updated_at: updated.into(),
                cover: cover.into(),
                timeline,
                ..project()
            })
            .await
            .unwrap();
        }
        let views = get_projects(state.clone()).await.unwrap();
        let summaries: Vec<_> = views
            .iter()
            .map(|v| {
                (
                    v.project.updated_at.as_str(),
                    v.display_cover.as_str(),
                    v.clip_count,
                    v.duration,
                )
            })
            .collect();
        assert_eq!(
            summaries,
            [
                ("6", "other.jpg", 2, 5.0),
                ("5", "first.jpg", 2, 5.0),
                ("4", "", 0, 0.0),
                ("3", "custom.jpg", 2, 5.0),
                ("2", "", 2, 5.0),
                ("1", "first.jpg", 2, 5.0),
            ]
        );
        // A malformed length must not hide an otherwise readable thumbnail.
        for view in views {
            let card = get_media_list_item(state.clone(), MediaKind::Project, view.project.id)
                .await
                .unwrap();
            let MediaListItem::Project { cover, .. } = card else {
                panic!("expected a project card");
            };
            assert_eq!(cover, view.display_cover);
        }
        assert_eq!(db.get_video_cover(2).await.unwrap(), "other.jpg");
        assert!(matches!(
            db.get_video_cover(404).await,
            Err(DatabaseError::DB(sqlx::Error::RowNotFound))
        ));
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn project_creation_keeps_clip_order_repeats_and_readable_legacy_rows() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        seed_assets(&state.db).await;
        let create = async || {
            let view = crate::handlers::project::create_project(
                state.clone(),
                "test".into(),
                "1".into(),
                "bilibili".into(),
                vec![2, 404, 1, 2],
            )
            .await
            .unwrap();
            let timeline = crate::project::Timeline::parse(&view.project.timeline).unwrap();
            assert_eq!(timeline.clips[0].end, 20.0);
            timeline
                .clips
                .iter()
                .map(|clip| clip.material_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(create().await, [2, 1, 2]);
        sqlx::query("UPDATE videos SET length = 'invalid' WHERE id = 1")
            .execute(&state.db.pool)
            .await
            .unwrap();
        assert_eq!(create().await, [2, 2]);
    }

    #[tokio::test]
    async fn editor_checks_report_only_absent_ids_in_request_order() {
        let db = database().await;
        seed_assets(&db).await;
        sqlx::raw_sql(
            "UPDATE videos SET length = 'invalid' WHERE id = 1;
             UPDATE audio_files SET size = 'invalid' WHERE id = 1;",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let large = 9_007_199_254_740_993;
        let ids = [17, 1, large, 2, 4];
        assert_eq!(db.missing_project_materials(&ids).await, [17, large, 4]);
        assert_eq!(db.missing_project_audio_files(&ids).await, [17, 2, 4]);

        db.pool.close().await;
        assert!(db.missing_project_materials(&ids).await.is_empty());
        assert!(db.missing_project_audio_files(&ids).await.is_empty());
    }

    #[tokio::test]
    async fn saving_one_part_of_a_project_keeps_the_others() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;

        // The editor saves the timeline and title while the list saves a note.
        assert!(db
            .replace_project_timeline(id, "old timeline", "new timeline", "t1")
            .await
            .unwrap());
        db.update_project_info(id, Some("new title"), None, None, "t2")
            .await
            .unwrap();
        db.update_project_info(id, None, Some("note"), None, "t3")
            .await
            .unwrap();
        db.mark_project_posted(id, "BV1xx").await.unwrap();

        let saved = db.get_project(id).await.unwrap();
        assert_eq!(
            (
                saved.title.as_str(),
                saved.note.as_str(),
                saved.timeline.as_str()
            ),
            ("new title", "note", "new timeline")
        );
        assert_eq!((saved.status, saved.bvid.as_str()), (1, "BV1xx"));
    }

    #[tokio::test]
    async fn stale_rename_reports_current_title_without_writing() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;
        let rename =
            |title, base, time| db.update_project_info(id, Some(title), None, Some(base), time);
        assert_eq!(rename("remote", "old title", "t1").await.unwrap(), None);
        assert_eq!(
            rename("draft", "old title", "t2").await.unwrap().as_deref(),
            Some("remote")
        );
        let saved = db.get_project(id).await.unwrap();
        assert_eq!(
            (saved.title.as_str(), saved.updated_at.as_str()),
            ("remote", "t1")
        );
        assert_eq!(rename("draft", "remote", "t3").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_timeline_edit_from_a_stale_read_is_refused() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;
        assert!(db
            .replace_project_timeline(id, "old timeline", "saved by the editor", "t1")
            .await
            .unwrap());

        assert!(!db
            .replace_project_timeline(id, "old timeline", "edited", "t2")
            .await
            .unwrap());
        assert!(db
            .replace_project_timeline(id, "saved by the editor", "edited", "t2")
            .await
            .unwrap());
        assert_eq!(db.get_project(id).await.unwrap().timeline, "edited");
    }
}
