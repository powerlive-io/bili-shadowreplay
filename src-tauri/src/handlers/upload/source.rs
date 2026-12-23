//! A saved web draft owns a durable copy, not a path into the HTTP session.
use std::{path::Path, path::PathBuf, sync::Arc};
use tokio::sync::OwnedRwLockReadGuard;

use crate::handlers::utils::{output_subdir, remove_regular_file};
#[cfg(test)]
use crate::material::output_change;
pub(super) use crate::material::output_operation as source_operation;
use crate::{database::upload::UploadRow, database::Database, temp_storage::TempStorage};

const SOURCES: &str = "uploads/sources";

fn source_root(output: &Path) -> PathBuf {
    output.join(SOURCES)
}

fn owned_directory<'a>(upload: &'a UploadRow, root: &Path) -> Option<&'a Path> {
    let directory = Path::new(&upload.file).parent()?;
    (upload.source == "file"
        && directory.parent() == Some(root)
        && directory
            .file_name()?
            .to_string_lossy()
            .starts_with("source-"))
    .then_some(directory)
}

fn copy_source(file: &Path, root: &Path) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    std::fs::create_dir_all(root)?;
    let directory = tempfile::Builder::new()
        .prefix("source-")
        .tempdir_in(root.canonicalize()?)?;
    let target = directory.path().join(
        file.file_name()
            .ok_or_else(|| std::io::Error::other("投稿源文件没有文件名"))?,
    );
    std::fs::copy(file, &target)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&target)?
        .sync_all()?;
    Ok((directory, target))
}

/// Copy before inserting the row, without holding a SQLite transaction over
/// large file I/O. Each draft gets its own directory, including repeated picks.
/// The task owns the session and staged copy through the DB acknowledgement.
pub(super) async fn save_draft(
    db: Arc<Database>,
    session: TempStorage,
    output: PathBuf,
    mut upload: UploadRow,
    operation: Arc<OwnedRwLockReadGuard<()>>,
) -> Result<UploadRow, String> {
    tokio::spawn(async move {
        let _operation = operation;
        let staged = stage_source(&mut upload, session, &output).await?;
        let saved = db.add_upload(&upload).await?;
        if let Some(directory) = staged {
            let _ = directory.keep();
        }
        Ok(saved)
    })
    .await
    .map_err(|error| format!("保存投稿草稿失败: {error}"))?
}

pub(super) async fn stage_source(
    upload: &mut UploadRow,
    session: TempStorage,
    output: &Path,
) -> Result<Option<tempfile::TempDir>, String> {
    if upload.source == "file" {
        let file = PathBuf::from(&upload.file);
        let root = source_root(output);
        let staged = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            let file = file.canonicalize()?;
            let session_root = session.root().canonicalize()?;
            let owned_root = root.canonicalize().ok();
            if !file.starts_with(session_root)
                && !owned_root.is_some_and(|root| file.starts_with(root))
            {
                // Desktop-selected user files remain external references.
                return Ok(None);
            }
            copy_source(&file, &root).map(Some)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("保存投稿源文件失败: {error}"))?;
        if let Some((dir, target)) = staged {
            upload.file = target.to_string_lossy().into_owned();
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// Copy first and keep originals until every row has been atomically rebound.
/// The caller holds output_change() through config publication and cleanup.
pub(crate) struct SourceRelocation {
    staged: Vec<tempfile::TempDir>,
    rows: Vec<(UploadRow, UploadRow)>,
    // Covers are relative to output, even for external files and projects.
    // Keep the same keys across the config save and the upload transaction so
    // either version of the row can read them after an interrupted switch.
    pub(crate) covers: Vec<String>,
}

pub(crate) async fn prepare_relocation(
    db: &Database,
    old_output: &Path,
    new_output: &Path,
) -> Result<SourceRelocation, String> {
    let uploads = db.get_uploads().await?;
    // A posting worker can still be reading a video, rendering a project or
    // rebuilding a cover even after the request that claimed it has returned.
    if uploads.iter().any(UploadRow::is_active) {
        return Err("投稿进行中，请结束后再切换素材目录".into());
    }
    let old_output = old_output.to_path_buf();
    let new_output = new_output.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<_, String> {
        let mut relocation = SourceRelocation {
            staged: Vec::new(),
            rows: Vec::new(),
            covers: uploads
                .iter()
                .flat_map(|row| [&row.cover, &row.cover43, &row.cover_project])
                .filter(|key| !key.is_empty())
                .cloned()
                .collect(),
        };
        if !uploads.iter().any(|upload| upload.source == "file") {
            return Ok(relocation);
        }
        let old_root = match source_root(&old_output).canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(relocation),
            Err(error) => return Err(error.to_string()),
        };
        for upload in uploads {
            let Some(directory) = owned_directory(&upload, &old_root) else {
                continue;
            };
            let file = Path::new(&upload.file);
            for output in [&old_output, &new_output] {
                crate::handlers::migrate::check_directory(output, Path::new(SOURCES))
                    .map_err(|error| error.to_string())?;
            }
            if !directory.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                || !file.symlink_metadata().is_ok_and(|meta| meta.is_file())
            {
                return Err(format!("无效的投稿源文件: {}", file.display()));
            }
            let (staged, target) = copy_source(file, &source_root(&new_output))
                .map_err(|error| format!("迁移投稿源文件失败: {error}"))?;
            let mut next = upload.clone();
            next.file = target.to_string_lossy().into_owned();
            relocation.staged.push(staged);
            relocation.rows.push((upload, next));
        }
        Ok(relocation)
    })
    .await
    .map_err(|error| error.to_string())?
}

impl SourceRelocation {
    pub(crate) async fn commit(self, db: &Database) -> Result<Vec<(UploadRow, UploadRow)>, String> {
        if !db.relocate_upload_sources(&self.rows).await? {
            return Err("投稿已发生变化，请重试素材目录切换".into());
        }
        for directory in self.staged {
            let _ = directory.keep();
        }
        Ok(self.rows)
    }
}

/// The snapshot was checked by prepare_relocation and rebound by the DB.
/// Remove only that file: the cover keys were handled by the manifest and
/// unrelated siblings must not be swept up in directory cleanup.
pub(crate) async fn cleanup_relocated_source(
    db: &Database,
    output: &Path,
    upload: &UploadRow,
    next: &UploadRow,
) -> Result<(), String> {
    let Ok(root) = source_root(output).canonicalize() else {
        return Ok(());
    };
    let Some(directory) = owned_directory(upload, &root) else {
        return Ok(());
    };
    if db.upload_file_in_use(&upload.file).await?
        || !tokio::fs::symlink_metadata(directory)
            .await
            .is_ok_and(|meta| meta.is_dir())
    {
        return Ok(());
    }
    let file = PathBuf::from(&upload.file);
    let target = PathBuf::from(&next.file);
    tokio::task::spawn_blocking(move || {
        crate::handlers::migrate::remove_if_identical(&file, &target)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("{}: {error}", upload.file))?;
    let _ = tokio::fs::remove_dir(directory).await;
    Ok(())
}

/// Remove only the recorded copy and relocated covers, never a user-selected
/// file or unrelated siblings. Preserve copies still referenced by another row.
pub(crate) async fn remove_owned_source(
    db: &Database,
    output: &Path,
    upload: &UploadRow,
) -> Result<(), String> {
    let Ok(root) = output_subdir(output, Path::new(SOURCES), false).and_then(|p| p.canonicalize())
    else {
        return Ok(());
    };
    let Some(directory) = owned_directory(upload, &root) else {
        return Ok(());
    };
    let Some(name) = directory.file_name() else {
        return Ok(());
    };
    if !std::fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir())
        || db.upload_file_in_use(&upload.file).await?
    {
        return Ok(());
    }
    remove_regular_file(Path::new(&upload.file)).await;
    let covers = directory.join("covers");
    if std::fs::symlink_metadata(&covers).is_ok_and(|m| m.is_dir()) {
        let relative = Path::new(SOURCES).join(name).join("covers");
        for (cover, name) in [
            (&upload.cover, "cover.jpg"),
            (&upload.cover43, "cover43.jpg"),
            (&upload.cover_project, "cover-project.json"),
        ] {
            let expected = format!("{}-{name}", upload.id);
            if relative.join(&expected) == Path::new(cover) {
                remove_regular_file(&covers.join(expected)).await;
            }
        }
        let _ = tokio::fs::remove_dir(covers).await;
    }
    let _ = tokio::fs::remove_dir(directory).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{database::credentials::CredentialCipher, events::EventBus};

    async fn save_draft(
        db: Arc<Database>,
        session: TempStorage,
        output: PathBuf,
        upload: UploadRow,
    ) -> Result<UploadRow, String> {
        super::save_draft(db, session, output, upload, source_operation().await).await
    }

    async fn database() -> (Arc<Database>, sqlx::SqlitePool) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for migration in crate::get_migrations() {
            sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
        }
        let db = Arc::new(Database::new(
            pool.clone(),
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        ));
        (db, pool)
    }

    fn draft(file: &Path) -> UploadRow {
        UploadRow {
            id: 0,
            source: "file".into(),
            source_id: 0,
            file: file.to_string_lossy().into_owned(),
            room_id: String::new(),
            uid: String::new(),
            cover: String::new(),
            cover43: String::new(),
            cover_project: String::new(),
            profile: "{}".into(),
            danmu: false,
            render_settings_json: "{}".into(),
            status: "draft".into(),
            message: String::new(),
            bvid: String::new(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn uploaded(session: &TempStorage) -> PathBuf {
        let path = session.root().join("uploads").join("视频.mp4");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"uploaded video").unwrap();
        path
    }

    #[cfg(feature = "headless")]
    async fn test_app() -> (tempfile::TempDir, crate::state::State, sqlx::SqlitePool) {
        use crate::{
            config::Config,
            recorder_manager::RecorderManager,
            state::State,
            task::TaskManager,
            webhook::poster::{WebhookConfig, WebhookPoster},
        };
        use tokio::sync::RwLock;

        let (db, pool) = database().await;
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("output");
        let config = Arc::new(RwLock::new(
            Config::load(
                &root.path().join("config.toml"),
                &root.path().join("cache"),
                &output,
            )
            .unwrap(),
        ));
        let events = EventBus::new();
        let task_manager = Arc::new(TaskManager::new());
        let webhook_poster = WebhookPoster::new(WebhookConfig::default()).unwrap();
        let manager = Arc::new(RecorderManager::new(
            events.clone(),
            db.clone(),
            config.clone(),
            task_manager.clone(),
            root.path().into(),
            webhook_poster.clone(),
        ));
        let state = State {
            mcp_server: Arc::new(crate::mcp::McpServer::default()),
            agent: Default::default(),
            temp_storage: TempStorage::new().unwrap(),
            db,
            config,
            webhook_poster,
            recorder_manager: manager,
            task_manager,
            events,
            resource_dir: root.path().into(),
            readonly: false,
        };
        (root, state, pool)
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn output_changes_block_material_and_project_mutations_before_row_lookup() {
        use crate::handlers::{project, video};

        let (_root, state, _) = test_app().await;
        let change = output_change().await;
        // Missing ids fail immediately once a command reaches the DB. Until
        // publication completes, even those commands must wait at the gate.
        let deadline = std::time::Duration::from_millis(30);
        assert!(
            tokio::time::timeout(deadline, video::delete_video(state.clone(), 1))
                .await
                .is_err()
        );
        assert!(tokio::time::timeout(
            deadline,
            video::update_video_cover(state.clone(), 1, String::new())
        )
        .await
        .is_err());
        assert!(
            tokio::time::timeout(deadline, project::delete_project(state.clone(), 1))
                .await
                .is_err()
        );
        assert!(tokio::time::timeout(
            deadline,
            video::upload_procedure(
                state.clone(),
                "legacy".into(),
                "user".into(),
                "room".into(),
                1,
                Default::default(),
            )
        )
        .await
        .is_err());
        drop(change);
        assert!(project::delete_project(state, 1).await.is_err());
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn empty_cover_payloads_leave_the_saved_pair_and_draft_untouched() {
        use super::super::{draft::save_upload_draft, update_upload_cover};

        let (root, state, _) = test_app().await;
        let row = state
            .db
            .add_upload(&draft(Path::new("movie.mp4")))
            .await
            .unwrap();
        let valid = "data:image/jpeg;base64,YQ==";
        let empty = "data:image/jpeg;base64,";
        let saved = update_upload_cover(state.clone(), row.id, valid.into(), Some(valid.into()))
            .await
            .unwrap()
            .upload;
        for (wide, home) in [(empty, valid), (valid, empty)] {
            assert!(
                update_upload_cover(state.clone(), row.id, wide.into(), Some(home.into()))
                    .await
                    .is_err()
            );
            let edit = serde_json::json!({
                "id": row.id, "expectedAt": saved.updated_at, "uid": "", "profile": {"title":"changed"},
                "covers": {"cover": wide, "cover43": home}
            });
            assert!(
                save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
                    .await
                    .is_err()
            );
        }
        let current = state.db.get_upload(row.id).await.unwrap();
        assert_eq!(current.profile, saved.profile);
        assert_eq!(current.updated_at, saved.updated_at);
        assert_eq!(current.cover, saved.cover);
        assert_eq!(current.cover43, saved.cover43);
        let output = root.path().join("output");
        for path in [saved.cover, saved.cover43] {
            assert_eq!(std::fs::read(output.join(path)).unwrap(), b"a");
        }
        let dir = output.join(super::super::upload_dir(row.id));
        assert_eq!(dir.read_dir().unwrap().count(), 2);
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn saved_web_upload_keeps_preview_cover_and_deletion_after_session_change() {
        use crate::config::Config;
        let (root, mut state, pool) = test_app().await;
        let output = root.path().join("output");
        let input = uploaded(&state.temp_storage);
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("crates/ffmpeg_utils/src/hls/fixtures/live.flv"),
            &input,
        )
        .unwrap();
        // Opening the editor only previews the session file. A failed cover
        // write rolls back its row and durable copy along with the form.
        let draft_source = serde_json::json!({ "source": "file", "file": input });
        let preview = super::super::draft::preview_upload(
            state.clone(),
            serde_json::from_value(draft_source.clone()).unwrap(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(preview.upload.id, 0);
        assert!(preview.display_cover.starts_with("data:image/jpeg;base64,"));
        assert!(state.db.get_uploads().await.unwrap().is_empty());
        let mut edit = serde_json::json!({
            "id": 0, "source": draft_source, "uid": "", "profile": {"title":"new"},
            "covers": {"cover": preview.display_cover, "cover43": "invalid"}
        });
        assert!(super::super::draft::save_upload_draft(
            state.clone(),
            serde_json::from_value(edit.clone()).unwrap(),
        )
        .await
        .is_err());
        assert!(state.db.get_uploads().await.unwrap().is_empty());
        edit["covers"]["cover43"] = serde_json::Value::Null;
        let saved = super::super::draft::save_upload_draft(
            state.clone(),
            serde_json::from_value(edit.clone()).unwrap(),
        )
        .await
        .unwrap();
        assert!(output.join(&saved.upload.cover).is_file());
        edit["id"] = saved.upload.id.into();
        edit["expectedAt"] = "stale".into();
        assert!(super::super::draft::save_upload_draft(
            state.clone(),
            serde_json::from_value(edit).unwrap(),
        )
        .await
        .is_err());
        super::super::delete_upload(state.clone(), saved.upload.id)
            .await
            .unwrap();
        let created = super::super::create_upload(
            state.clone(),
            "file".into(),
            0,
            input.to_string_lossy().into_owned(),
            serde_json::json!({"title": "persistent source"}),
        )
        .await
        .unwrap();
        assert!(!created.display_cover.is_empty());
        let mut cover = output.join(&created.display_cover);
        assert!(cover.is_file());
        state.temp_storage = TempStorage::new().unwrap();
        assert!(!input.exists());
        {
            // Cover writes and posting claims must wait before reading any
            // paths or changing a row while output relocation owns the gate.
            let _change = output_change().await;
            let deadline = std::time::Duration::from_millis(30);
            assert!(tokio::time::timeout(
                deadline,
                super::super::update_upload_cover(
                    state.clone(),
                    created.upload.id,
                    "invalid".into(),
                    None,
                )
            )
            .await
            .is_err());
            assert!(tokio::time::timeout(
                deadline,
                super::super::post_upload(
                    state.clone(),
                    "not-submitted".into(),
                    created.upload.id,
                    None,
                    None,
                )
            )
            .await
            .is_err());
        }
        sqlx::query(
            "INSERT INTO videos (room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES ('1', '', 'clip.mp4', '', 10, 1, 0, '', '', '', '', 0, '', 'bilibili')",
        )
        .execute(&pool)
        .await
        .unwrap();
        std::fs::write(output.join("clip.mp4"), b"original clip").unwrap();
        std::fs::write(output.join("clip.srt"), b"original subtitle").unwrap();
        let rejected_output = root.path().join("rejected-output");
        // Exercise the complete setter, including the staged clip and cover.
        sqlx::raw_sql("CREATE TRIGGER reject_relocation BEFORE UPDATE OF file ON uploads BEGIN SELECT RAISE(FAIL, 'injected'); END")
            .execute(&pool).await.unwrap();
        assert!(crate::handlers::config::set_output_path(
            state.clone(),
            rejected_output.to_string_lossy().into_owned(),
        )
        .await
        .is_err());
        sqlx::raw_sql("DROP TRIGGER reject_relocation")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(state.config.read().await.output, output.to_string_lossy());
        assert_eq!(
            state.db.get_upload(created.upload.id).await.unwrap().file,
            created.upload.file
        );
        assert!(Path::new(&created.upload.file).is_file());
        assert!(cover.is_file());
        assert_eq!(
            std::fs::read(output.join("clip.mp4")).unwrap(),
            b"original clip"
        );
        assert_eq!(
            std::fs::read(output.join("clip.srt")).unwrap(),
            b"original subtitle"
        );
        assert!(!rejected_output.join("clip.mp4").exists());
        assert!(!rejected_output.join("clip.srt").exists());
        assert!(!rejected_output.join(&created.upload.cover).exists());
        let saved_config = Config::load(
            &root.path().join("config.toml"),
            &root.path().join("cache"),
            &output,
        )
        .unwrap();
        assert_eq!(saved_config.output, output.to_string_lossy());
        // A failed settings-file write must discard the staged copies.
        let config_path = state.config.read().await.config_path.clone();
        state.config.write().await.config_path = root
            .path()
            .join("missing/config.toml")
            .to_string_lossy()
            .into_owned();
        assert!(crate::handlers::config::set_output_path(
            state.clone(),
            rejected_output.to_string_lossy().into_owned(),
        )
        .await
        .is_err());
        state.config.write().await.config_path = config_path;
        assert!(output.join("clip.mp4").is_file());
        assert!(output.join("clip.srt").is_file());
        assert!(!rejected_output.join("clip.mp4").exists());
        assert!(Path::new(&created.upload.file).is_file());
        let mut output = output;
        // Switching twice must preserve cover keys and unrelated files.
        for next_output in [
            root.path().join("next-output"),
            root.path().join("third-output"),
        ] {
            let previous = state.db.get_upload(created.upload.id).await.unwrap();
            let sibling = output.join(format!("uploads/{}/notes.txt", previous.id));
            std::fs::write(&sibling, b"keep").unwrap();
            let private_sibling = Path::new(&previous.file).with_file_name("notes.txt");
            std::fs::write(&private_sibling, b"keep").unwrap();
            std::fs::create_dir_all(next_output.join("uploads/sources")).unwrap();
            let unrelated = next_output.join("uploads/sources/user-file.txt");
            std::fs::write(&unrelated, b"keep").unwrap();
            crate::handlers::config::set_output_path(
                state.clone(),
                next_output.to_string_lossy().into_owned(),
            )
            .await
            .unwrap();
            assert!(!output.join("clip.mp4").exists());
            assert!(!output.join("clip.srt").exists());
            assert_eq!(
                std::fs::read(next_output.join("clip.mp4")).unwrap(),
                b"original clip"
            );
            assert_eq!(
                std::fs::read(next_output.join("clip.srt")).unwrap(),
                b"original subtitle"
            );
            assert!(!Path::new(&previous.file).exists());
            assert!(!cover.exists());
            let next = state.db.get_upload(created.upload.id).await.unwrap();
            assert_eq!(next.cover, previous.cover);
            assert_eq!(std::fs::read(sibling).unwrap(), b"keep");
            assert_eq!(std::fs::read(private_sibling).unwrap(), b"keep");
            output = next_output;
            cover = output.join(&next.cover);
            assert!(cover.is_file());
            assert_eq!(std::fs::read(unrelated).unwrap(), b"keep");
        }
        let loaded = super::super::get_upload(state.clone(), created.upload.id)
            .await
            .unwrap();
        assert_eq!(loaded.source_state, "file");
        let video = loaded.video.unwrap();
        assert_eq!(video.base, "output");
        assert!(output.join(video.path).is_file());
        assert!(super::super::frame_video_path(&state, &loaded.upload)
            .await
            .is_some());
        super::super::delete_upload(state, loaded.upload.id)
            .await
            .unwrap();
        assert!(!Path::new(&loaded.upload.file).exists());
        assert!(!cover.exists());
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn active_project_upload_blocks_output_switch_without_private_sources() {
        let (root, state, _) = test_app().await;
        let output = root.path().join("output");
        let mut upload = draft(Path::new(""));
        upload.source = "project".into();
        upload.status = "exporting".into();
        state.db.add_upload(&upload).await.unwrap();
        let result = prepare_relocation(&state.db, &output, &root.path().join("next")).await;
        assert!(matches!(result, Err(error) if error.contains("投稿进行中")));
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn output_switch_uses_database_assets_without_claiming_neighbors() {
        let (root, state, pool) = test_app().await;
        let output = root.path().join("output");
        let next = root.path().join("next");
        sqlx::raw_sql(
            "INSERT INTO videos (room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
             VALUES ('1', 'preview.jpg', 'import.mov', '', 10, 1, 0, '', '', '', '', 0, '', 'imported');
             INSERT INTO projects (room_id, platform, title, note, cover, timeline, profile, status, bvid, created_at, updated_at)
             VALUES ('1', 'bilibili', '', '', 'projects/1/cover.jpg', '{}', '{}', 0, '', '', '');
             INSERT INTO audio_files (name, file, duration, size, created_at)
             VALUES ('song', 'audio/song.flac', 1.0, 1, '');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let external = output.join("unrelated.mp4");
        let mut owned = vec![
            "import.mov".to_string(),
            "import.srt".into(),
            "preview.jpg".into(),
            "projects/1/cover.jpg".into(),
            "audio/song.flac".into(),
            "audio/song.peaks.json".into(),
            "cover_stickers/123-ab.png".into(),
            "screenshots/user.png".into(),
        ];
        for (id, source) in [(1, "material"), (2, "project"), (3, "file")] {
            let mut upload = draft(&external);
            upload.source = source.into();
            upload.cover = format!("uploads/{id}/wide.jpg");
            upload.cover43 = format!("uploads/{id}/home.jpg");
            upload.cover_project = format!("uploads/{id}/design.json");
            state.db.add_upload(&upload).await.unwrap();
            owned.extend([upload.cover, upload.cover43, upload.cover_project]);
        }
        let unrelated = [
            "unrelated.mp4",
            "unrelated.srt",
            "projects/1/notes.txt",
            "audio/other.flac",
            "uploads/3/other.jpg",
            "cover_stickers/sketch.png",
        ];
        for key in owned.iter().map(String::as_str).chain(unrelated) {
            let path = output.join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, key).unwrap();
        }
        crate::handlers::config::set_output_path(state, next.to_string_lossy().into_owned())
            .await
            .unwrap();
        for key in owned {
            assert_eq!(std::fs::read(next.join(&key)).unwrap(), key.as_bytes());
            assert!(!output.join(&key).exists());
        }
        for key in unrelated {
            assert!(output.join(key).is_file());
            assert!(!next.join(key).exists());
        }
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn headless_cover_design_round_trip() {
        use super::super::{draft::save_upload_draft, ensure_cover_exports};
        use crate::handlers::cover_ai::design_upload_cover;
        use serde_json::{from_value, json, Value};

        let (root, state, _) = test_app().await;
        let output = root.path().join("output");
        let video = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4");
        let source = json!({"source":"file", "file":video});
        let profile = json!({"title":"直播高光回顾：最后一刻的精彩瞬间"});
        // Only the model is stubbed. Frame extraction, layout, save and re-render use production code.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        state.config.write().await.llm = crate::config::LlmConfig::default()
            .with_settings(
                "openai".into(),
                Some(format!("http://{address}/v1")),
                Some("fixture".into()),
                "fixture".into(),
            )
            .unwrap();
        let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(|axum::Json(request):axum::Json<Value>| async move {
            assert!(request.to_string().contains("data:image/jpeg;base64,"));
            axum::Json(json!({"id":"test","object":"chat.completion","created":1,"model":"fixture",
                "choices":[{"index":0,"message":{"role":"assistant","content":"{\"frame_index\":1,\"style\":\"tag-red\",\"position\":{\"x\":0.5,\"y\":0.8}}"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}))
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let design = design_upload_cover(
            state.clone(),
            0,
            Some(from_value(source.clone()).unwrap()),
            Some(profile.clone()),
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(design.warning, None);
        assert!(state.db.get_uploads().await.unwrap().is_empty());
        // Exercise the wire encoding, rather than widening f32 to f64 via to_value.
        let document: Value =
            serde_json::from_slice(&serde_json::to_vec(&design.project).unwrap()).unwrap();
        let mut edit =
            json!({"id":0,"source":source,"profile":profile,"uid":"","coverProject":document});
        let row = save_upload_draft(state.clone(), from_value(edit.clone()).unwrap())
            .await
            .unwrap()
            .upload;
        let read = |path: &str| std::fs::read(output.join(path)).unwrap();
        let wide = read(&row.cover);
        let home = read(&row.cover43);
        let mut reopened: Value = serde_json::from_slice(&read(&row.cover_project)).unwrap();
        assert_eq!(reopened, edit["coverProject"]);
        assert_eq!(reopened["covers"]["home"][0]["background"], "#FF3B30");
        assert_eq!(reopened["covers"]["wide"][0]["kind"], "text");
        reopened["covers"]["home"][0]["content"] = "手动调整".into();
        reopened["syncCovers"] = false.into();
        edit["id"] = row.id.into();
        edit["expectedAt"] = row.updated_at.into();
        edit["coverProject"] = reopened.clone();
        let saved = save_upload_draft(state.clone(), from_value(edit.clone()).unwrap())
            .await
            .unwrap()
            .upload;
        assert_eq!(read(&saved.cover), wide);
        assert_ne!(read(&saved.cover43), home);
        assert_eq!(
            serde_json::from_slice::<Value>(&read(&saved.cover_project)).unwrap(),
            reopened
        );
        assert!(!output.join(row.cover_project).exists());
        let home = read(&saved.cover43);
        std::fs::remove_file(output.join(&saved.cover43)).unwrap();
        ensure_cover_exports(&output, &saved).await.unwrap();
        assert_eq!(read(&saved.cover43), home);
        edit["expectedAt"] = saved.updated_at.into();
        edit["coverProject"]["version"] = 99.into();
        assert!(save_upload_draft(state.clone(), from_value(edit).unwrap())
            .await
            .is_err());
        assert_eq!(
            state.db.get_upload(saved.id).await.unwrap().cover_project,
            saved.cover_project
        );
        let legacy = super::super::update_upload_cover(state, saved.id, design.cover, None)
            .await
            .unwrap()
            .upload;
        assert!(legacy.cover_project.is_empty());
        assert!(!output.join(saved.cover_project).exists());
    }

    #[tokio::test]
    async fn relocation_conflict_rolls_back_rows_and_cleans_only_staged_copies() {
        let (db, _) = database().await;
        let output = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let session = TempStorage::new().unwrap();
        let input = uploaded(&session);
        let first = save_draft(
            db.clone(),
            session.clone(),
            output.path().into(),
            draft(&input),
        )
        .await
        .unwrap();
        let second = save_draft(db.clone(), session, output.path().into(), draft(&input))
            .await
            .unwrap();
        let _operation = output_change().await;
        let staged = prepare_relocation(&db, output.path(), target.path())
            .await
            .unwrap();
        // Posting may claim a saved row during the copy. No partially rebound
        // set of sources should be acknowledged, even if another row was first.
        assert!(db.claim_upload(second.id, "later").await.unwrap());
        assert!(staged.commit(&db).await.is_err());
        for row in [&first, &second] {
            assert_eq!(db.get_upload(row.id).await.unwrap().file, row.file);
            assert_eq!(std::fs::read(&row.file).unwrap(), b"uploaded video");
        }
        assert_eq!(
            std::fs::read_dir(source_root(target.path()))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn web_drafts_survive_session_cleanup_and_own_independent_sources() {
        let (db, pool) = database().await;
        let output = tempfile::tempdir().unwrap();
        let session = TempStorage::new().unwrap();
        let input = uploaded(&session);
        let first = save_draft(
            db.clone(),
            session.clone(),
            output.path().into(),
            draft(&input),
        )
        .await
        .unwrap();
        let second = save_draft(
            db.clone(),
            session.clone(),
            output.path().into(),
            draft(&input),
        )
        .await
        .unwrap();
        assert_ne!(first.file, second.file);
        drop(session);
        assert!(!input.exists(), "the session really has been cleaned up");
        // Rebuild application ownership around the persisted database rows.
        drop(db);
        let db = Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        );
        let session = TempStorage::new().unwrap();
        for row in [&first, &second] {
            let saved = db.get_upload(row.id).await.unwrap();
            let path = Path::new(&saved.file);
            assert_eq!(std::fs::read(path).unwrap(), b"uploaded video");
            assert!(path.starts_with(output.path().canonicalize().unwrap()));
            assert!(!path.starts_with(session.root()));
        }
        db.delete_upload(first.id).await.unwrap();
        remove_owned_source(&db, output.path(), &first)
            .await
            .unwrap();
        assert!(!Path::new(&first.file).exists());
        assert!(Path::new(&second.file).exists());
        db.delete_upload(second.id).await.unwrap();
        remove_owned_source(&db, output.path(), &second)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_dir(source_root(output.path()))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn upload_cleanup_preserves_unrecorded_covers_render_lookalikes_and_neighbors() {
        let output = tempfile::tempdir().unwrap();
        let directory = output.path().join("uploads/7");
        std::fs::create_dir_all(directory.join("user")).unwrap();
        let mut row = draft(Path::new("external.mp4"));
        row.id = 7;
        row.cover = "uploads/7/cover.jpg".into();
        row.cover43 = "uploads/7/../other.jpg".into();
        row.cover_project = "uploads/7/cover_example.json".into();
        let render = format!(
            "render_{}.mp4",
            crate::project::Timeline::default().render_hash("")
        );
        for name in ["cover.jpg", "cover_example.json", &render] {
            std::fs::write(directory.join(name), b"ours").unwrap();
        }
        let unrelated = [
            "cover_other.jpg",
            "user/file.txt",
            "../other.jpg",
            "render_notes.txt",
            "render_0123456789abcdef.part.mp4",
            "render_0123456789abcdeg.mp4",
        ];
        for name in unrelated {
            std::fs::write(directory.join(name), b"mine").unwrap();
        }
        // Relocation already holds the writer; cleanup must not take another read.
        let change = output_change().await;
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            super::super::remove_upload_directory(output.path(), &row),
        )
        .await
        .unwrap();
        drop(change);
        assert!(!directory.join(render).exists());
        assert!(!output.path().join(row.cover).exists());
        assert!(!output.path().join(row.cover_project).exists());
        for name in unrelated {
            assert_eq!(std::fs::read(directory.join(name)).unwrap(), b"mine");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn upload_cleanup_does_not_follow_a_linked_uploads_tree() {
        let output = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::create_dir(external.path().join("7")).unwrap();
        std::os::unix::fs::symlink(external.path(), output.path().join("uploads")).unwrap();
        let mut row = draft(Path::new("external.mp4"));
        row.id = 7;
        row.cover = "uploads/7/cover.jpg".into();
        let cover = external.path().join("7/cover.jpg");
        let render = external.path().join("7/render_0123456789abcdef.mp4");
        std::fs::write(&cover, b"cover").unwrap();
        std::fs::write(&render, b"render").unwrap();
        super::super::remove_upload_directory(output.path(), &row).await;
        assert!(cover.exists());
        assert!(render.exists());
    }

    #[tokio::test]
    async fn owned_source_cleanup_leaves_unrelated_files_beside_relocated_covers() {
        let (db, _) = database().await;
        let output = tempfile::tempdir().unwrap();
        let session = TempStorage::new().unwrap();
        let input = uploaded(&session);
        let mut row = save_draft(db.clone(), session, output.path().into(), draft(&input))
            .await
            .unwrap();
        let directory = Path::new(&row.file).parent().unwrap();
        let covers = directory.join("covers");
        std::fs::create_dir(&covers).unwrap();
        let cover = covers.join(format!("{}-cover.jpg", row.id));
        row.cover = cover
            .strip_prefix(output.path().canonicalize().unwrap())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let unrelated = covers.join("user.jpg");
        std::fs::write(&cover, b"wide").unwrap();
        std::fs::write(&unrelated, b"user").unwrap();
        db.delete_upload(row.id).await.unwrap();
        remove_owned_source(&db, output.path(), &row).await.unwrap();
        assert!(!Path::new(&row.file).exists());
        assert!(!cover.exists());
        assert_eq!(std::fs::read(unrelated).unwrap(), b"user");
    }

    #[tokio::test]
    async fn external_files_are_not_copied_or_deleted() {
        let (db, _) = database().await;
        let output = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let input = external.path().join("user.mp4");
        std::fs::write(&input, b"user file").unwrap();
        let saved = save_draft(
            db.clone(),
            TempStorage::new().unwrap(),
            output.path().into(),
            draft(&input),
        )
        .await
        .unwrap();
        assert_eq!(saved.file, input.to_string_lossy());
        db.delete_upload(saved.id).await.unwrap();
        remove_owned_source(&db, output.path(), &saved)
            .await
            .unwrap();
        assert_eq!(std::fs::read(input).unwrap(), b"user file");
        assert!(!source_root(output.path()).exists());
    }

    #[tokio::test]
    async fn failed_draft_insert_cleans_copy_but_preserves_uploaded_input() {
        let (db, pool) = database().await;
        sqlx::raw_sql("CREATE TRIGGER reject_upload BEFORE INSERT ON uploads BEGIN SELECT RAISE(FAIL, 'injected'); END")
            .execute(&pool).await.unwrap();
        let output = tempfile::tempdir().unwrap();
        let session = TempStorage::new().unwrap();
        let input = uploaded(&session);
        assert!(save_draft(
            db.clone(),
            session.clone(),
            output.path().into(),
            draft(&input),
        )
        .await
        .is_err());
        assert!(input.exists());
        assert!(db.get_uploads().await.unwrap().is_empty());
        assert_eq!(
            std::fs::read_dir(source_root(output.path()))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn cleanup_preserves_sources_referenced_by_another_saved_row() {
        let (db, _) = database().await;
        let output = tempfile::tempdir().unwrap();
        let session = TempStorage::new().unwrap();
        let input = uploaded(&session);
        let saved = save_draft(db.clone(), session, output.path().into(), draft(&input))
            .await
            .unwrap();
        let other = db.add_upload(&saved).await.unwrap();
        db.delete_upload(saved.id).await.unwrap();
        remove_owned_source(&db, output.path(), &saved)
            .await
            .unwrap();
        assert!(Path::new(&other.file).is_file());
        db.delete_upload(other.id).await.unwrap();
        remove_owned_source(&db, output.path(), &other)
            .await
            .unwrap();
        assert!(!Path::new(&other.file).exists());
    }
}
