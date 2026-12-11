use super::*;
use recorder::traits::RecorderBasicTrait;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

async fn manager(dir: &Path) -> (RecorderManager, RecorderEventReceiver) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for migration in crate::get_migrations() {
        sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
    }
    let events = EventBus::new();
    let db = Arc::new(Database::new(
        pool,
        crate::database::credentials::CredentialCipher::new(&[0; 32]).unwrap(),
        events.clone(),
    ));
    let mut config = Config::load(
        &dir.join("config.toml"),
        &dir.join("cache"),
        &dir.join("output"),
    )
    .unwrap();
    config.storage.backends.insert(
        "other".into(),
        crate::config::RecordingBackendConfig {
            kind: "local".into(),
            root: dir.join("other").to_string_lossy().into_owned(),
            s3: None,
            webdav: None,
        },
    );
    let config = Arc::new(RwLock::new(config));
    let archive_storage = Arc::new(ArchiveStorage::new(db.clone(), config.clone()));
    archive_storage.start_catalogs(false).await.unwrap();
    let (event_tx, event_rx) = recorder_event_channel(1);
    (
        RecorderManager {
            events,
            db,
            config,
            archive_storage,
            event_tx,
            task_manager: Arc::new(TaskManager::new()),
            resource_dir: dir.into(),
            recorders: Arc::new(RwLock::new(HashMap::new())),
            to_remove: Default::default(),
            webhook_poster: WebhookPoster::new(crate::webhook::poster::WebhookConfig::default())
                .unwrap(),
            material_hook: Arc::new(std::sync::OnceLock::new()),
            archive_timing: Arc::new(ArchiveTimingCache::default()),
        },
        event_rx,
    )
}

async fn create(manager: &RecorderManager, platform: PlatformType, alias: &str, live: &str) {
    let scope = manager
        .archive_storage
        .selected_store(Some(alias))
        .await
        .unwrap()
        .recording(platform.as_str(), "room", live)
        .unwrap();
    scope.prepare().await.unwrap();
    scope.write("video.ts", b"preserve media").await.unwrap();
    manager
        .db
        .add_record(platform, "parent", live, "room", "Title", None)
        .await
        .unwrap();
    manager.db.update_record_delta(live, 1.0, 14).await.unwrap();
}

struct Stopped(Arc<AtomicBool>);
impl Drop for Stopped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[tokio::test]
async fn room_removal_requires_a_tombstone_and_retries_failed_media_cleanup() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, _rx) = manager(directory.path()).await;
    let platform = PlatformType::BiliBili;
    manager
        .db
        .add_recorder_with_storage(platform, "room", "", Some("other"))
        .await
        .unwrap();
    create(&manager, platform, "other", "live").await;
    manager.db.finish_catalog_recording("live").await.unwrap();
    let room = directory.path().join("other/bilibili/room");
    let media = room.join("live/video.ts");
    std::fs::create_dir(room.join("unindexed")).unwrap();
    std::fs::write(room.join("unindexed/video.ts"), b"not in catalog").unwrap();
    std::fs::write(room.join("cover.jpg"), b"room cover").unwrap();

    let runtime = manager.db.catalogs.get().unwrap();
    let writer = runtime.handles.lock().await["other"]
        .writer
        .clone()
        .unwrap();
    writer.close().await.unwrap();
    assert!(manager.remove_recorder(platform, "room").await.is_err());
    assert!(manager.db.has_recorder("bilibili", "room").await.unwrap());
    assert_eq!(std::fs::read(&media).unwrap(), b"preserve media");
    manager
        .archive_storage
        .refresh_catalogs(true)
        .await
        .unwrap();
    let writer = runtime.handles.lock().await["other"]
        .writer
        .clone()
        .unwrap();
    assert!(writer
        .find_recording("bilibili", "room", "live")
        .await
        .unwrap()
        .is_some());

    // A non-directory ancestor prevents listing media without breaking the catalog.
    let saved = room.with_file_name("saved");
    std::fs::rename(&room, &saved).unwrap();
    std::fs::write(&room, b"not a directory").unwrap();
    assert!(manager.remove_recorder(platform, "room").await.is_err());
    let pending = writer.pending_deletions().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].live_id, "live");
    assert!(manager
        .db
        .get_record(platform.as_str(), "room", "live")
        .await
        .is_ok());
    assert!(manager.db.has_recorder("bilibili", "room").await.unwrap());
    std::fs::remove_file(&room).unwrap();
    std::fs::rename(saved, &room).unwrap();

    manager.remove_recorder(platform, "room").await.unwrap();
    assert!(writer.pending_deletions().await.unwrap().is_empty());
    assert!(!media.exists());
    assert!(!room.join("cover.jpg").exists());
    assert_eq!(
        std::fs::read(room.join("unindexed/video.ts")).unwrap(),
        b"not in catalog"
    );
    assert!(!manager.db.has_recorder("bilibili", "room").await.unwrap());
    assert!(manager
        .db
        .get_record(platform.as_str(), "room", "live")
        .await
        .is_err());
}

#[tokio::test]
async fn room_removal_without_archives_cannot_clean_a_read_only_mount() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, _rx) = manager(directory.path()).await;
    let platform = PlatformType::BiliBili;
    manager
        .db
        .add_recorder_with_storage(platform, "room", "", Some("other"))
        .await
        .unwrap();
    let room = directory.path().join("other/bilibili/room");
    std::fs::create_dir_all(room.join("unindexed")).unwrap();
    std::fs::write(room.join("cover.jpg"), b"room cover").unwrap();
    std::fs::write(room.join("unindexed/video.ts"), b"not in catalog").unwrap();
    manager.archive_storage.start_catalogs(true).await.unwrap();
    manager
        .archive_storage
        .refresh_catalogs(true)
        .await
        .unwrap();
    assert!(manager
        .db
        .catalog_status()
        .await
        .unwrap()
        .iter()
        .all(|s| s.ready && !s.writable));

    assert!(manager.remove_recorder(platform, "room").await.is_err());
    assert!(manager.db.has_recorder("bilibili", "room").await.unwrap());
    assert_eq!(
        std::fs::read(room.join("cover.jpg")).unwrap(),
        b"room cover"
    );
    assert_eq!(
        std::fs::read(room.join("unindexed/video.ts")).unwrap(),
        b"not in catalog"
    );
}

#[tokio::test]
async fn room_removal_after_sqlite_failure_does_not_redelete_completed_media() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, _rx) = manager(directory.path()).await;
    let platform = PlatformType::BiliBili;
    manager
        .db
        .add_recorder_with_storage(platform, "room", "", Some("other"))
        .await
        .unwrap();
    create(&manager, platform, "other", "live").await;
    manager.db.finish_catalog_recording("live").await.unwrap();
    let runtime = manager.db.catalogs.get().unwrap();
    let writer = runtime.handles.lock().await["other"]
        .writer
        .clone()
        .unwrap();
    sqlx::query("CREATE TRIGGER fail_forget BEFORE INSERT ON recording_storage_deletions BEGIN SELECT RAISE(ABORT, 'injected'); END")
        .execute(&runtime.pool).await.unwrap();
    assert!(manager.remove_recorder(platform, "room").await.is_err());
    assert!(manager.db.has_recorder("bilibili", "room").await.unwrap());
    assert!(manager
        .db
        .get_record(platform.as_str(), "room", "live")
        .await
        .is_ok());
    assert!(writer.pending_deletions().await.unwrap().is_empty());
    let media = directory.path().join("other/bilibili/room/live/video.ts");
    assert!(!media.exists());
    std::fs::write(&media, b"new unindexed data").unwrap();
    sqlx::query("DROP TRIGGER fail_forget")
        .execute(&runtime.pool)
        .await
        .unwrap();
    manager.remove_recorder(platform, "room").await.unwrap();
    manager
        .archive_storage
        .refresh_catalogs(true)
        .await
        .unwrap();
    assert_eq!(std::fs::read(media).unwrap(), b"new unindexed data");
    assert!(manager
        .db
        .get_record(platform.as_str(), "room", "live")
        .await
        .is_err());
}

#[tokio::test]
async fn competing_removal_cannot_release_an_aborted_recordings_claim() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, rx) = manager(directory.path()).await;
    let consumer = manager.clone();
    let events = tokio::spawn(async move { consumer.handle_events(rx).await });

    // Let the actual abort path drain its events, but park its final map write.
    let map_reader = manager.recorders.read().await;
    manager
        .abort_failed_recording(PlatformType::BiliBili, "room", "failed")
        .await;
    assert!(matches!(
        manager
            .remove_recorder(PlatformType::BiliBili, "room")
            .await,
        Err(RecorderManagerError::Removing { .. })
    ));
    // This is the guard insert_recorder retains while waiting to insert.
    let removing = manager.to_remove.read().await;
    assert!(removing.contains("bilibili:room"));
    tokio::time::timeout(Duration::from_secs(5), async {
        // Tokio's writer preference makes try_read fail once cleanup is queued.
        while manager.recorders.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(map_reader);

    // Cleanup must release its claim even with an insertion guard held.
    let map_writer = tokio::time::timeout(Duration::from_secs(5), manager.recorders.write())
        .await
        .expect("failed-recording cleanup must not deadlock recorder insertion");
    drop(map_writer);
    drop(removing);
    let markers = tokio::time::timeout(Duration::from_secs(5), manager.to_remove.read())
        .await
        .unwrap();
    assert!(!markers.contains("bilibili:room"));
    events.abort();
    let _ = events.await;
}

async fn zero_size_record(manager: &RecorderManager, live: &str) -> RecordingStorage {
    let storage = manager
        .archive_storage
        .selected_store(Some("default"))
        .await
        .unwrap()
        .recording("bilibili", "room", live)
        .unwrap();
    storage.prepare().await.unwrap();
    manager
        .db
        .add_record(
            PlatformType::BiliBili,
            "parent",
            live,
            "room",
            "Title",
            None,
        )
        .await
        .unwrap();
    storage
}

async fn end_recording(manager: &RecorderManager, live: &str) {
    manager
        .event_tx
        .send(RecorderEvent::RecordEnd {
            recorder: RecorderInfo {
                audio_only: false,
                room_info: RoomInfo {
                    platform: "bilibili".into(),
                    room_id: "room".into(),
                    ..Default::default()
                },
                user_info: UserInfo::default(),
                platform_live_id: "parent".into(),
                live_id: live.into(),
                recording: false,
                enabled: true,
                storage_id: Some("default".into()),
            },
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        manager.event_tx.drain_recording(live),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test]
async fn record_end_only_deletes_confirmed_empty_archives() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, rx) = manager(directory.path()).await;
    let consumer = manager.clone();
    let events = tokio::spawn(async move { consumer.handle_events(rx).await });
    for (live, key, bytes) in [
        ("empty", "events.jsonl", b"".as_slice()),
        ("orphan", "segment.ts", b"unreported media".as_slice()),
        ("events", "events.jsonl", b"recoverable events".as_slice()),
        ("legacy", "entries.log", b"damaged legacy log".as_slice()),
        (
            "unknown",
            "future-format.bin",
            b"preserve unknown assets".as_slice(),
        ),
        ("corrupt", "playlist.m3u8", b"invalid playlist".as_slice()),
        (
            "referenced",
            "playlist.m3u8",
            b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nmissing.ts\n".as_slice(),
        ),
    ] {
        let storage = zero_size_record(&manager, live).await;
        storage
            .write("playlist.m3u8", b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n")
            .await
            .unwrap();
        storage.write("cover.jpg", b"setup cover").await.unwrap();
        storage.write(".sequence", b"0").await.unwrap();
        storage.write(key, bytes).await.unwrap();
        end_recording(&manager, live).await;
        assert!(!manager
            .db
            .catalog_recording_active("default")
            .await
            .unwrap());
        if live == "empty" {
            assert!(manager
                .db
                .get_record("bilibili", "room", live)
                .await
                .is_err());
            assert!(storage.list("", None, 10).await.unwrap().keys.is_empty());
        } else {
            assert_eq!(
                manager
                    .db
                    .get_record("bilibili", "room", live)
                    .await
                    .unwrap()
                    .size,
                0
            );
            assert_eq!(storage.read(key).await.unwrap(), bytes);
            // Only automatic cleanup is conservative; explicit deletion works.
            manager
                .delete_archive(PlatformType::BiliBili, "room", live)
                .await
                .unwrap();
            assert!(storage.list("", None, 10).await.unwrap().keys.is_empty());
        }
    }
    events.abort();
    let _ = events.await;
}

struct FailingBackend {
    local: recording_storage::LocalBackend,
    media_stat: bool,
    listing: bool,
    playlist_read: bool,
}

#[async_trait::async_trait]
impl recording_storage::StorageBackend for FailingBackend {
    async fn read_range(&self, key: &str, range: std::ops::Range<u64>) -> std::io::Result<Vec<u8>> {
        self.local.read_range(key, range).await
    }

    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> std::io::Result<recording_storage::ObjectPage> {
        if self.listing {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.local.list(prefix, cursor, limit).await
    }

    async fn read(&self, key: &str) -> std::io::Result<Vec<u8>> {
        self.local.read(key).await
    }

    async fn read_bounded(&self, key: &str, max: usize) -> std::io::Result<Vec<u8>> {
        if self.playlist_read && key == "playlist.m3u8" {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.local.read_bounded(key, max).await
    }

    async fn write(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.local.write(key, bytes).await
    }

    async fn remove(&self, key: &str) -> std::io::Result<()> {
        self.local.remove(key).await
    }

    async fn stat(&self, key: &str) -> std::io::Result<recording_storage::ObjectMetadata> {
        if self.media_stat && key.ends_with(".ts") {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.local.stat(key).await
    }
}

#[tokio::test]
async fn record_end_cleans_only_verified_empty_object_logs() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, rx) = manager(directory.path()).await;
    let consumer = manager.clone();
    let events = tokio::spawn(async move { consumer.handle_events(rx).await });
    for live in [
        "empty-object-log",
        "committed-log",
        "orphan-chunk",
        "empty-orphan-chunk",
        "orphan-without-head",
        "invalid-head",
        "missing-chunk",
        "legacy-base",
        "media",
    ] {
        let storage = zero_size_record(&manager, live).await;
        let root = directory.path().join("cache/bilibili/room").join(live);
        // This adapter leaves open_log/append_log at their object-only defaults,
        // exactly like S3/WebDAV; LocalBackend's optimized log would miss the bug.
        let objects = RecordingStorage::with_backend(
            Arc::new(FailingBackend {
                local: recording_storage::LocalBackend::new(&root),
                media_stat: false,
                listing: false,
                playlist_read: false,
            }),
            recording_storage::LocalWorkspace::new(&root),
        );
        let writer = recorder::danmu::DanmuWriter::from_storage(&objects, "events.jsonl")
            .await
            .unwrap();
        writer.close().await.unwrap();
        let head = objects
            .empty_log_head("events.jsonl")
            .await
            .unwrap()
            .unwrap();
        let chunk = format!(
            "{}/00000000000000000000",
            head.strip_suffix("/head").unwrap()
        );
        let (key, bytes) = match live {
            "committed-log" => {
                objects
                    .open_log("events.jsonl")
                    .await
                    .unwrap()
                    .append(b"event\n")
                    .await
                    .unwrap();
                (chunk, b"event\n".to_vec())
            }
            "orphan-chunk" => (chunk, b"uncommitted event".to_vec()),
            "empty-orphan-chunk" => (chunk, Vec::new()),
            "orphan-without-head" => {
                objects.remove(&head).await.unwrap();
                (chunk, Vec::new())
            }
            "invalid-head" => (head, vec![0; 7]),
            "missing-chunk" => (head, 1u64.to_le_bytes().to_vec()),
            "legacy-base" => ("events.jsonl".into(), b"legacy event".to_vec()),
            "media" => ("segment.ts".into(), b"unreported media".to_vec()),
            _ => (head, 0u64.to_le_bytes().to_vec()),
        };
        objects.write(&key, &bytes).await.unwrap();
        objects
            .write("playlist.m3u8", b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n")
            .await
            .unwrap();
        end_recording(&manager, live).await;
        if live == "empty-object-log" {
            assert!(manager
                .db
                .get_record("bilibili", "room", live)
                .await
                .is_err());
            assert!(storage.list("", None, 10).await.unwrap().keys.is_empty());
        } else {
            assert_eq!(
                manager
                    .db
                    .get_record("bilibili", "room", live)
                    .await
                    .unwrap()
                    .size,
                0
            );
            assert_eq!(storage.read(&key).await.unwrap(), bytes);
        }
    }
    events.abort();
    let _ = events.await;
}

#[tokio::test]
async fn empty_recording_probe_propagates_storage_failures() {
    let directory = tempfile::tempdir().unwrap();
    let storage = RecordingStorage::local(directory.path());
    storage
        .write("playlist.m3u8", b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n")
        .await
        .unwrap();
    storage.write("segment.ts", b"media").await.unwrap();
    for (media_stat, listing, playlist_read) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let failing = RecordingStorage::with_backend(
            Arc::new(FailingBackend {
                local: recording_storage::LocalBackend::new(directory.path()),
                media_stat,
                listing,
                playlist_read,
            }),
            recording_storage::LocalWorkspace::new(directory.path()),
        );
        assert!(empty_recording::confirmed_empty(&failing).await.is_err());
        assert_eq!(storage.read("segment.ts").await.unwrap(), b"media");
    }
}

#[tokio::test]
async fn record_end_preserves_native_media_when_progress_stat_fails() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, rx) = manager(directory.path()).await;
    let live = "failed-stat";
    let storage = zero_size_record(&manager, live).await;
    let root = directory.path().join("cache/bilibili/room").join(live);
    let failing = RecordingStorage::with_backend(
        Arc::new(FailingBackend {
            local: recording_storage::LocalBackend::new(&root),
            media_stat: true,
            listing: false,
            playlist_read: false,
        }),
        recording_storage::LocalWorkspace::new(&root),
    );
    let recorder = recorder::core::flv_recorder::FlvRecorder::new(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/hls/fixtures/live.flv")
            .to_string_lossy()
            .into_owned(),
        None,
        Vec::new(),
        failing,
        Arc::new(AtomicBool::new(true)),
        manager.event_tx.clone(),
        live.into(),
    );
    assert!(matches!(
        recorder.start().await,
        Err(RecorderError::IoError(_))
    ));
    let bytes = storage.read("playlist.m3u8").await.unwrap();
    let (_, playlist) = m3u8_rs::parse_media_playlist(&bytes).unwrap();
    assert!(!playlist.segments.is_empty());
    let consumer = manager.clone();
    let events = tokio::spawn(async move { consumer.handle_events(rx).await });
    end_recording(&manager, live).await;
    let record = manager
        .db
        .get_record("bilibili", "room", live)
        .await
        .unwrap();
    assert_eq!(record.size, 0, "failed stat did not report media progress");
    assert!(record.storage_available);
    assert!(!manager
        .db
        .catalog_recording_active("default")
        .await
        .unwrap());
    assert_eq!(storage.read("playlist.m3u8").await.unwrap(), bytes);
    for segment in playlist.segments {
        assert!(!storage.read(&segment.uri).await.unwrap().is_empty());
    }
    manager
        .archive_storage
        .refresh_catalogs(true)
        .await
        .unwrap();
    assert!(manager
        .db
        .get_record("bilibili", "room", live)
        .await
        .is_ok());
    events.abort();
    let _ = events.await;
}

#[tokio::test]
async fn failed_catalog_update_retires_aborted_attempts_and_reconnects_without_restart() {
    for (next_attempt_queued, manual_first, disconnect) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let (manager, rx) = manager(directory.path()).await;
        manager
            .db
            .add_recorder_with_storage(PlatformType::BiliBili, "room", "", Some("default"))
            .await
            .unwrap();
        create(&manager, PlatformType::BiliBili, "default", "failed").await;
        create(&manager, PlatformType::Twitch, "other", "unrelated").await;
        if next_attempt_queued {
            create(&manager, PlatformType::BiliBili, "default", "next").await;
        }
        let live = if next_attempt_queued {
            "next"
        } else {
            "failed"
        };
        let recorder = Arc::new(
            BiliRecorder::new(
                "room",
                &Account::default(),
                manager.archive_storage.recording_writer(),
                manager.event_tx.clone(),
                Arc::new(AtomicU64::new(30)),
                true,
                manager.db.clone(),
            )
            .unwrap(),
        );
        *recorder.live_id().write().await = live.into();
        recorder.is_recording().store(true, Ordering::Relaxed);
        let lease = recorder.recording_storage(live).await.unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let started = Arc::new(tokio::sync::Notify::new());
        let signal = started.clone();
        *recorder.record_task().lock().await = Some(tokio::spawn(async move {
            let _lease = lease;
            let _stopped = Stopped(flag);
            signal.notify_one();
            std::future::pending::<()>().await;
        }));
        started.notified().await;
        manager
            .recorders
            .write()
            .await
            .insert("bilibili:room".into(), recorder.clone());

        // A closed writer rejects metadata writes just like an unavailable
        // object store. The persisted JSON and media remain available to reopen.
        let runtime = manager.db.catalogs.get().unwrap().clone();
        let writer = runtime.handles.lock().await["default"]
            .writer
            .clone()
            .unwrap();
        writer.close().await.unwrap();
        assert!(manager
            .db
            .catalog_recording_active("default")
            .await
            .unwrap());
        manager
            .event_tx
            .send(RecorderEvent::RecordUpdate {
                live_id: "failed".into(),
                duration_secs: 0.5,
                cached_size_bytes: 5,
            })
            .await
            .unwrap();
        manager
            .event_tx
            .send(RecorderEvent::RecordUpdate {
                live_id: "unrelated".into(),
                duration_secs: 2.0,
                cached_size_bytes: 20,
            })
            .await
            .unwrap();
        if next_attempt_queued {
            // Fill the control queue with a later attempt. It fails before the
            // older delta, and must not make the older active marker immortal.
            manager
                .event_tx
                .send(RecorderEvent::RecordStart {
                    recorder: recorder.info().await,
                })
                .await
                .unwrap();
        }
        // Hold stop() mid-flight. Process the failed writes only after manual
        // removal owns the claim, including when its HTTP caller goes away.
        let record_task = recorder.record_task();
        let stop_gate = record_task.lock().await;
        let removal = if manual_first {
            let removing = manager.clone();
            let request = tokio::spawn(async move {
                removing
                    .remove_recorder(PlatformType::BiliBili, "room")
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !recorder.quit().load(Ordering::Relaxed) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            Some(request)
        } else {
            None
        };
        let consumer = manager.clone();
        let events = tokio::spawn(async move { consumer.handle_events(rx).await });
        if let Some(request) = removal {
            tokio::time::timeout(
                Duration::from_secs(5),
                manager.event_tx.drain_recording("failed"),
            )
            .await
            .expect("cleanup must not block the event consumer")
            .unwrap();
            if disconnect {
                request.abort();
                assert!(request.await.unwrap_err().is_cancelled());
                assert!(manager.to_remove.read().await.contains("bilibili:room"));
                drop(stop_gate);
            } else {
                drop(stop_gate);
                let err = request.await.unwrap().unwrap_err();
                assert!(err.to_string().contains("不能修改录播资产"), "{err}");
            }
        } else {
            drop(stop_gate);
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if !manager.recorders.read().await.contains_key("bilibili:room")
                    && !manager.to_remove.read().await.contains("bilibili:room")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            stopped.load(Ordering::Acquire),
            "producer must finish before retirement"
        );
        assert!(!manager
            .db
            .catalog_recording_active("default")
            .await
            .unwrap());
        assert!(manager.db.catalog_recording_active("other").await.unwrap());
        assert!(
            !manager
                .db
                .catalog_status()
                .await
                .unwrap()
                .into_iter()
                .find(|status| status.alias == "default")
                .unwrap()
                .ready
        );

        manager
            .archive_storage
            .refresh_catalogs(true)
            .await
            .unwrap();
        assert!(manager.db.has_recorder("bilibili", "room").await.unwrap());
        assert!(
            manager
                .db
                .catalog_status()
                .await
                .unwrap()
                .into_iter()
                .find(|status| status.alias == "default")
                .unwrap()
                .ready
        );
        create(&manager, PlatformType::BiliBili, "default", "recovered").await;
        let old = manager
            .recording_storage(PlatformType::BiliBili, "room", "failed")
            .await
            .unwrap();
        assert_eq!(old.read("video.ts").await.unwrap(), b"preserve media");
        // Complete the consumer frontier before checking the unrelated update.
        manager.event_tx.drain_recording("unrelated").await.unwrap();
        assert_eq!(
            manager
                .db
                .get_record("twitch", "room", "unrelated")
                .await
                .unwrap()
                .size,
            34
        );
        assert!(
            manager
                .db
                .catalog_recording_active("default")
                .await
                .unwrap(),
            "new recordings can start again"
        );
        events.abort();
        let _ = events.await;
        for alias in ["default", "other"] {
            runtime.detach(alias).await.unwrap();
        }
    }
}
