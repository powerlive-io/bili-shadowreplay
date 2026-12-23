use sqlx::query::Query;
use sqlx::sqlite::SqliteArguments;
use sqlx::Sqlite;

use super::Database;
use super::DatabaseError;
use crate::events::DataChange;

/// An upload (投稿): a Bilibili submission of a material, a project or any
/// video file, kept as a draft until posted and as history afterwards.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct UploadRow {
    pub id: i64,
    /// `material`, `project` or `file`.
    pub source: String,
    /// Material or project id; 0 for files.
    pub source_id: i64,
    /// Absolute path of a `file` source.
    pub file: String,
    pub room_id: String,
    /// Bilibili account that posts it.
    pub uid: String,
    /// Cover relative to the output directory; empty to use the source's.
    pub cover: String,
    /// 4:3 cover for the homepage feed, relative to the output directory;
    /// empty to let Bilibili crop `cover`.
    pub cover43: String,
    /// Self-contained editable source for this exact pair of JPEGs, relative to output.
    #[serde(default)]
    pub cover_project: String,
    /// Bilibili `Profile` JSON.
    pub profile: String,
    /// Burn a material's danmaku into the posted video. A project keeps this
    /// setting in its own timeline.
    pub danmu: bool,
    /// Material compression policy, independent of the upload form.
    #[serde(skip)]
    pub render_settings_json: String,
    /// `posting` prepares the media; only `submitting` can have sent the
    /// non-idempotent request. `unconfirmed` requires manual verification.
    pub status: String,
    /// Why the last attempt failed, or a warning after publication.
    pub message: String,
    pub bvid: String,
    pub created_at: String,
    pub updated_at: String,
}

impl UploadRow {
    /// Exporting or posting right now.
    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "exporting" | "posting" | "submitting")
    }
}

/// Uploads that can still be edited and posted.
const EDITABLE: &str = "status IN ('draft', 'failed')";
/// Uploads being exported or posted.
const ACTIVE: &str = "status IN ('exporting', 'posting', 'submitting')";
pub(crate) const UNCONFIRMED: &str = "投稿结果待确认，请到 B 站创作中心核实，切勿重复投稿";

pub(super) fn insert_upload(upload: &UploadRow) -> Query<'_, Sqlite, SqliteArguments<'_>> {
    sqlx::query(
        "INSERT INTO uploads (source, source_id, file, room_id, uid, cover, cover43, profile, danmu, status, message, bvid, created_at, updated_at, render_settings_json, cover_project) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
    )
    .bind(&upload.source)
    .bind(upload.source_id)
    .bind(&upload.file)
    .bind(&upload.room_id)
    .bind(&upload.uid)
    .bind(&upload.cover)
    .bind(&upload.cover43)
    .bind(&upload.profile)
    .bind(upload.danmu)
    .bind(&upload.status)
    .bind(&upload.message)
    .bind(&upload.bvid)
    .bind(&upload.created_at)
    .bind(&upload.updated_at)
    .bind(&upload.render_settings_json)
    .bind(&upload.cover_project)
}

impl Database {
    /// Reserve the row inside an uncommitted transaction. The caller uses its
    /// ID for new cover files; nothing is published until those files are ready.
    pub(crate) async fn begin_upload_edit(
        &self,
        row: &UploadRow,
        expected_at: Option<&str>,
        project: Option<(&str, &str)>,
    ) -> Result<(sqlx::Transaction<'_, Sqlite>, i64), String> {
        let mut tx = self.pool.begin().await.map_err(DatabaseError::from)?;
        let id = if row.id == 0 {
            insert_upload(row)
                .execute(&mut *tx)
                .await
                .map_err(DatabaseError::from)?
                .last_insert_rowid()
        } else {
            let updated = sqlx::query(&format!(
                "UPDATE uploads SET uid=?,profile=?,danmu=?,render_settings_json=?,updated_at=?
                 WHERE id=? AND updated_at=? AND {EDITABLE}"
            ))
            .bind(&row.uid)
            .bind(&row.profile)
            .bind(row.danmu)
            .bind(&row.render_settings_json)
            .bind(&row.updated_at)
            .bind(row.id)
            .bind(expected_at)
            .execute(&mut *tx)
            .await
            .map_err(DatabaseError::from)?;
            if updated.rows_affected() != 1 {
                return Err("投稿已在其他窗口修改，请重新打开草稿。".into());
            }
            row.id
        };
        if let Some((base, next)) = project {
            let result = sqlx::query(
                "UPDATE projects SET timeline=?,updated_at=? WHERE id=? AND timeline=?",
            )
            .bind(next)
            .bind(&row.updated_at)
            .bind(row.source_id)
            .bind(base)
            .execute(&mut *tx)
            .await
            .map_err(DatabaseError::from)?;
            if result.rows_affected() != 1 {
                return Err("切片已发生变化，请重试。".into());
            }
        }
        Ok((tx, id))
    }

    pub async fn get_uploads(&self) -> Result<Vec<UploadRow>, DatabaseError> {
        Ok(
            sqlx::query_as::<_, UploadRow>("SELECT * FROM uploads ORDER BY updated_at DESC;")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn get_upload(&self, id: i64) -> Result<UploadRow, DatabaseError> {
        Ok(
            sqlx::query_as::<_, UploadRow>("SELECT * FROM uploads WHERE id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn add_upload(&self, upload: &UploadRow) -> Result<UploadRow, DatabaseError> {
        let result = insert_upload(upload).execute(&self.pool).await?;
        self.notify_change(DataChange::Uploads);
        Ok(UploadRow {
            id: result.last_insert_rowid(),
            ..upload.clone()
        })
    }

    pub async fn upload_file_in_use(&self, file: &str) -> Result<bool, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM uploads WHERE source = 'file' AND file = ?)",
        )
        .bind(file)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Relocation is all-or-nothing and must not race a claim to post, deletion,
    /// or a cover edit. Unrelated form edits do not invalidate the source snapshot.
    pub async fn relocate_upload_sources(
        &self,
        rows: &[(UploadRow, UploadRow)],
    ) -> Result<bool, DatabaseError> {
        let mut tx = self.pool.begin().await?;
        for (old, next) in rows {
            let updated = sqlx::query(&format!(
                "UPDATE uploads SET file=?,cover=?,cover43=?,cover_project=? WHERE id=? AND source='file' \
                 AND file=? AND cover=? AND cover43=? AND cover_project=? AND NOT {ACTIVE}",
            ))
            .bind(&next.file)
            .bind(&next.cover)
            .bind(&next.cover43)
            .bind(&next.cover_project)
            .bind(old.id)
            .bind(&old.file)
            .bind(&old.cover)
            .bind(&old.cover43)
            .bind(&old.cover_project)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated != 1 {
                return Ok(false);
            }
        }
        tx.commit().await?;
        self.notify_change(DataChange::Uploads);
        Ok(true)
    }

    // Each update writes only its own columns. Edits of a draft only apply
    // while it is still a draft or failed, and its status only moves through
    // the posting job, so a save in flight cannot undo a claim to post it.

    /// Run `query`, which updates one upload, and tell whether it applied.
    async fn apply_upload_update<'q>(
        &self,
        query: Query<'q, Sqlite, SqliteArguments<'q>>,
    ) -> Result<bool, DatabaseError> {
        let applied = query.execute(&self.pool).await?.rows_affected() == 1;
        if applied {
            self.notify_change(DataChange::Uploads);
        }
        Ok(applied)
    }

    /// Save a draft's account and form over `base`, the account and form the
    /// edit started from. False when it is no longer editable, or when another
    /// editor saved it since.
    pub async fn update_upload_form(
        &self,
        id: i64,
        (uid, profile): (&str, &str),
        (base_uid, base_profile): (&str, &str),
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET uid = $1, profile = $2, updated_at = $3
                 WHERE id = $4 AND uid = $5 AND profile = $6 AND {EDITABLE}"
            ))
            .bind(uid)
            .bind(profile)
            .bind(updated_at)
            .bind(id)
            .bind(base_uid)
            .bind(base_profile),
        )
        .await
    }

    /// Store the material render policy only while the draft remains editable.
    pub async fn set_upload_render_settings(
        &self,
        id: i64,
        settings: &str,
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET render_settings_json = $1, updated_at = $2 WHERE id = $3 AND source = 'material' AND {EDITABLE}"
            ))
            .bind(settings)
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// False when the upload is no longer editable.
    pub async fn set_upload_cover(
        &self,
        id: i64,
        cover: &str,
        cover43: &str,
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET cover = $1, cover43 = $2, cover_project = '', updated_at = $3 WHERE id = $4 AND {EDITABLE}"
            ))
            .bind(cover)
            .bind(cover43)
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// False when the upload is no longer editable.
    pub async fn set_upload_danmu(
        &self,
        id: i64,
        danmu: bool,
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET danmu = $1, updated_at = $2 WHERE id = $3 AND {EDITABLE}"
            ))
            .bind(danmu)
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// Move a running upload between `exporting` and `posting`.
    pub async fn set_upload_progress(
        &self,
        id: i64,
        status: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = $1, updated_at = $2 WHERE id = $3 AND status IN ('posting','exporting')",
            )
            .bind(status)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Do not send unless this exact transition has committed.
    pub async fn begin_submission(&self, id: i64, updated_at: &str) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status='submitting', updated_at=? WHERE id=? AND status='posting'",
            )
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// A submission can be retried only if the caller has a definite rejection
    /// (including a failed connection before sending).
    pub async fn mark_submission_error(
        &self,
        id: i64,
        rejection: Option<&str>,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status=?, message=?, updated_at=? WHERE id=? AND status='submitting'",
            )
            .bind(if rejection.is_some() { "failed" } else { "unconfirmed" })
            .bind(rejection.unwrap_or(UNCONFIRMED))
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Record a running upload's submission with the form Bilibili accepted.
    pub async fn mark_upload_posted(
        &self,
        id: i64,
        bvid: &str,
        profile: &str,
        warning: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        let applied = self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = 'posted', message = $1, bvid = $2, profile = $3, updated_at = $4 WHERE id = $5 AND status = 'submitting'",
            )
            .bind(warning)
            .bind(bvid)
            .bind(profile)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        if !applied {
            return Err(DatabaseError::NotFound);
        }
        Ok(())
    }

    /// A stale preparation failure must never release a submission in flight.
    pub async fn mark_upload_failed(
        &self,
        id: i64,
        message: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = 'failed', message = $1, updated_at = $2 WHERE id = $3 AND status IN ('posting','exporting')"
            )
            .bind(message)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Mark a draft or failed upload as posting, unless another request did so
    /// first. True when this call claimed it.
    pub async fn claim_upload(&self, id: i64, updated_at: &str) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET status = 'posting', message = '', updated_at = $1 WHERE id = $2 AND {EDITABLE}
                 AND NOT EXISTS (SELECT 1 FROM uploads other
                    WHERE other.source=uploads.source AND other.source_id=uploads.source_id
                    AND other.file=uploads.file AND other.uid=uploads.uid
                    AND (other.{ACTIVE} OR other.status='unconfirmed'))"
            ))
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// The legacy command has no draft id. Reserve history before doing any
    /// work, and serialize the check with claims from either entry point.
    pub async fn claim_legacy_upload(&self, mut row: UploadRow) -> Result<UploadRow, String> {
        let mut tx = self.pool.begin().await.map_err(DatabaseError::from)?;
        row.status = "posting".into();
        row.id = insert_upload(&row)
            .execute(&mut *tx)
            .await
            .map_err(DatabaseError::from)?
            .last_insert_rowid();
        let blocked: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM uploads WHERE source='material' AND source_id=? AND uid=?
             AND id!=? AND ({ACTIVE} OR status IN ('unconfirmed','posted')))"
        ))
        .bind(row.source_id)
        .bind(&row.uid)
        .bind(row.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(DatabaseError::from)?;
        if blocked {
            return Err("该账号已有此素材的投稿，请先核实投稿记录，切勿重复投稿".into());
        }
        tx.commit().await.map_err(DatabaseError::from)?;
        self.notify_change(DataChange::Uploads);
        Ok(row)
    }

    /// False while the upload is running, when it is kept.
    pub async fn delete_upload(&self, id: i64) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "DELETE FROM uploads WHERE id = $1 AND NOT {ACTIVE}"
            ))
            .bind(id),
        )
        .await
    }

    /// Point a `file` source to where the file has moved.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub async fn set_upload_file(&self, id: i64, file: &str) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query("UPDATE uploads SET file = $1 WHERE id = $2 AND source = 'file'")
                .bind(file)
                .bind(id),
        )
        .await
    }

    /// Only pre-submit work is safe to repeat after a crash.
    pub async fn fail_interrupted_uploads(&self) -> Result<(), DatabaseError> {
        sqlx::query(&format!(
            "UPDATE uploads SET
                status = CASE status WHEN 'submitting' THEN 'unconfirmed' ELSE 'failed' END,
                message = CASE status WHEN 'submitting' THEN ? ELSE '应用重启，投稿已中断' END
             WHERE {ACTIVE}"
        ))
        .bind(UNCONFIRMED)
        .execute(&self.pool)
        .await?;
        self.notify_change(DataChange::Uploads);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;

    /// A database migrated up to uploads, and the SQL of the later migrations.
    async fn database_before_uploads() -> (Database, Vec<&'static str>) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let (before, after): (Vec<_>, Vec<_>) = crate::get_migrations()
            .into_iter()
            .partition(|m| m.version < 19);
        for migration in before {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        );
        (db, after.into_iter().map(|m| m.sql).collect())
    }

    fn draft(status: &str) -> UploadRow {
        UploadRow {
            id: 0,
            source: "file".into(),
            source_id: 0,
            file: "/videos/a.mp4".into(),
            room_id: String::new(),
            uid: "1".into(),
            cover: String::new(),
            cover43: String::new(),
            cover_project: String::new(),
            profile: "{}".into(),
            danmu: false,
            render_settings_json: "{}".to_string(),
            status: status.into(),
            message: String::new(),
            bvid: String::new(),
            created_at: "2026-10-18T00:00:00+08:00".into(),
            updated_at: "2026-10-18T00:00:00+08:00".into(),
        }
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn upload_list_matches_single_views_with_shared_and_unreadable_materials() {
        use crate::handlers::upload::{get_upload, get_uploads};

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        sqlx::raw_sql(
            "INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES (1, '1', 'a.jpg', 'a.mp4', '', 10, 1, 0, '', 'A', '', '', 0, '', 'bilibili'),
                    (2, '1', 'b.jpg', 'b.mp4', '', 20, 1, 0, '', '', '', '', 0, '', 'bilibili');",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        for (updated, source, source_id, cover) in [
            ("1", "material", 2, ""),
            ("2", "material", 404, ""),
            ("3", "project", 1, ""),
            ("4", "material", 1, ""),
            ("5", "material", 2, "custom.jpg"),
        ] {
            db.add_upload(&UploadRow {
                source: source.into(),
                source_id,
                cover: cover.into(),
                updated_at: updated.into(),
                ..draft("draft")
            })
            .await
            .unwrap();
        }
        let mut expected = Vec::new();
        for row in db.get_uploads().await.unwrap() {
            expected.push(get_upload(state.clone(), row.id).await.unwrap());
        }
        let views = get_uploads(state.clone()).await.unwrap();
        assert_eq!(serde_json::json!(views), serde_json::json!(expected));
        assert_eq!(views[0].display_cover, "custom.jpg");
        assert_eq!(views[4].display_cover, "b.jpg");

        sqlx::query("UPDATE videos SET length = 'invalid' WHERE id = 1")
            .execute(&db.pool)
            .await
            .unwrap();
        let views = get_uploads(state).await.unwrap();
        assert_eq!(views[1].source_state, "missing");
        assert_eq!(views[0].source_title, "b");
        assert_eq!(views[4].source_title, "b");
    }

    #[tokio::test]
    async fn posted_projects_keep_their_submission_as_an_upload() {
        let (db, after) = database_before_uploads().await;
        sqlx::raw_sql(
            "INSERT INTO projects (room_id, title, profile, bvid, status, created_at, updated_at)
             VALUES ('1', 'Posted', '{\"title\":\"Posted\"}', 'BV1xx', 1, '2026-01-01', '2026-01-02'),
                    ('1', 'Draft', '', '', 0, '2026-01-01', '2026-01-03');",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }

        let uploads = db.get_uploads().await.unwrap();
        assert_eq!(uploads.len(), 1);
        let upload = &uploads[0];
        assert_eq!(
            (
                upload.source.as_str(),
                upload.source_id,
                upload.status.as_str()
            ),
            ("project", 1, "posted")
        );
        assert_eq!(
            (
                upload.bvid.as_str(),
                upload.profile.as_str(),
                upload.room_id.as_str()
            ),
            ("BV1xx", "{\"title\":\"Posted\"}", "1")
        );
    }

    #[tokio::test]
    async fn only_one_request_claims_an_upload_for_posting() {
        let (db, after) = database_before_uploads().await;
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }
        let unposted = db.add_upload(&draft("draft")).await.unwrap();
        let posted = db.add_upload(&draft("posted")).await.unwrap();

        assert!(db.claim_upload(unposted.id, "later").await.unwrap());
        assert!(!db.claim_upload(unposted.id, "later").await.unwrap());
        assert!(!db.claim_upload(posted.id, "later").await.unwrap());
        let claimed = db.get_upload(unposted.id).await.unwrap();
        assert_eq!(
            (claimed.status.as_str(), claimed.updated_at.as_str()),
            ("posting", "later")
        );
    }

    #[tokio::test]
    async fn saves_keep_each_others_columns_and_cannot_undo_a_claim() {
        let (db, after) = database_before_uploads().await;
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }
        let id = db.add_upload(&draft("draft")).await.unwrap().id;

        // A debounced form save landing after the danmaku switch keeps it.
        assert!(db.set_upload_danmu(id, true, "t1").await.unwrap());
        assert!(db
            .update_upload_form(id, ("2", "{\"title\":\"t\"}"), ("1", "{}"), "t2")
            .await
            .unwrap());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!((saved.danmu, saved.uid.as_str()), (true, "2"));

        // A save from a form loaded before that one is refused, not applied
        // over it.
        assert!(!db
            .update_upload_form(id, ("3", "{}"), ("1", "{}"), "t2")
            .await
            .unwrap());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!(
            (saved.uid.as_str(), saved.profile.as_str()),
            ("2", "{\"title\":\"t\"}")
        );

        // Both covers are saved together, without touching the form.
        assert!(db
            .set_upload_cover(id, "uploads/1/c.jpg", "uploads/1/c43.jpg", "t2")
            .await
            .unwrap());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!(
            (
                saved.cover.as_str(),
                saved.cover43.as_str(),
                saved.uid.as_str()
            ),
            ("uploads/1/c.jpg", "uploads/1/c43.jpg", "2")
        );

        // Once claimed, late saves and deletion are refused and it stays posting.
        assert!(db.claim_upload(id, "t3").await.unwrap());
        assert!(!db
            .update_upload_form(id, ("3", "{}"), ("2", "{\"title\":\"t\"}"), "t4")
            .await
            .unwrap());
        assert!(!db.set_upload_danmu(id, false, "t4").await.unwrap());
        assert!(!db
            .set_upload_cover(id, "c.jpg", "c43.jpg", "t4")
            .await
            .unwrap());
        assert!(!db.delete_upload(id).await.unwrap());
        let running = db.get_upload(id).await.unwrap();
        assert_eq!(
            (running.status.as_str(), running.uid.as_str(), running.danmu),
            ("posting", "2", true)
        );

        assert!(db.begin_submission(id, "t4").await.unwrap());
        assert!(!db.begin_submission(id, "t4").await.unwrap());
        assert!(!db.delete_upload(id).await.unwrap());
        db.mark_upload_posted(id, "BV1xx", "{}", "未能确认加入合集", "t5")
            .await
            .unwrap();
        let posted = db.get_upload(id).await.unwrap();
        assert_eq!(posted.message, "未能确认加入合集");
        assert!(!db.claim_upload(id, "t6").await.unwrap());
        assert_eq!(
            (posted.status.as_str(), posted.bvid.as_str()),
            ("posted", "BV1xx")
        );
        assert!(db.delete_upload(id).await.unwrap());
    }

    #[tokio::test]
    async fn material_encoding_is_persisted_and_frozen_when_posting_starts() {
        let (db, after) = database_before_uploads().await;
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }
        let mut upload = draft("draft");
        upload.source = "material".into();
        let id = db.add_upload(&upload).await.unwrap().id;
        let settings = crate::project::RenderSettings {
            resolution: crate::project::RenderResolution::Original,
            ..crate::project::RenderSettings::default()
        };
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(db
            .set_upload_render_settings(id, &saved, "t1")
            .await
            .unwrap());
        assert!(db
            .update_upload_form(id, ("2", "{}"), ("1", "{}"), "t2")
            .await
            .unwrap());
        assert_eq!(db.get_upload(id).await.unwrap().render_settings_json, saved);
        assert!(db.claim_upload(id, "t3").await.unwrap());
        assert!(!db.set_upload_render_settings(id, "{}", "t4").await.unwrap());
        assert_eq!(db.get_upload(id).await.unwrap().render_settings_json, saved);
    }

    #[tokio::test]
    async fn restart_only_retries_pre_submit_work() {
        let (db, after) = database_before_uploads().await;
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }
        let mut ids = Vec::new();
        for status in ["draft", "exporting", "posting", "posted", "submitting"] {
            ids.push(db.add_upload(&draft(status)).await.unwrap().id);
        }

        let task = db
            .generate_task("upload", "", &format!(r#"{{"upload_id":{}}}"#, ids[4]))
            .await
            .unwrap();
        db.finish_pending_tasks().await.unwrap();
        db.fail_interrupted_uploads().await.unwrap();
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "unconfirmed");
        db.delete_task(&task.id).await.unwrap();
        assert!(!db.claim_upload(ids[4], "t").await.unwrap());
        assert!(!db.set_upload_cover(ids[4], "cover", "", "t").await.unwrap());

        let mut statuses = Vec::new();
        for id in ids {
            let upload = db.get_upload(id).await.unwrap();
            assert!(!upload.is_active());
            statuses.push(upload.status);
        }
        assert_eq!(
            statuses,
            ["draft", "failed", "failed", "posted", "unconfirmed"]
        );
    }

    #[tokio::test]
    async fn legacy_and_draft_claims_share_duplicate_protection() {
        let (db, after) = database_before_uploads().await;
        for sql in after {
            sqlx::raw_sql(sql).execute(&db.pool).await.unwrap();
        }
        let mut material = draft("draft");
        material.source = "material".into();
        material.source_id = 42;
        material.file.clear();
        let id = db.add_upload(&material).await.unwrap().id;
        assert!(db.claim_upload(id, "t1").await.unwrap());
        assert!(db.claim_legacy_upload(material.clone()).await.is_err());
        db.mark_upload_failed(id, "disk", "t2").await.unwrap();
        assert!(db.claim_upload(id, "t3").await.unwrap());
        db.mark_upload_failed(id, "disk", "t4").await.unwrap();
        let legacy = db.claim_legacy_upload(material.clone()).await.unwrap();
        assert!(db.begin_submission(legacy.id, "t5").await.unwrap());
        db.mark_upload_failed(legacy.id, "stale", "t6")
            .await
            .unwrap();
        assert_eq!(db.get_upload(legacy.id).await.unwrap().status, "submitting");
        db.mark_submission_error(legacy.id, None, "t6")
            .await
            .unwrap();
        assert!(!db.claim_upload(id, "t7").await.unwrap());
        assert!(db.claim_legacy_upload(material.clone()).await.is_err());
        assert_eq!(db.get_uploads().await.unwrap().len(), 2);
        assert!(db.delete_upload(legacy.id).await.unwrap());
        let posted = db.claim_legacy_upload(material.clone()).await.unwrap();
        assert!(db.begin_submission(posted.id, "t8").await.unwrap());
        db.mark_submission_error(posted.id, Some("rejected"), "t8")
            .await
            .unwrap();
        assert!(db.claim_upload(posted.id, "t8").await.unwrap());
        assert!(db.begin_submission(posted.id, "t8").await.unwrap());
        db.mark_upload_posted(posted.id, "BV123", "{}", "", "t9")
            .await
            .unwrap();
        assert!(db.claim_legacy_upload(material).await.is_err());
    }
}
