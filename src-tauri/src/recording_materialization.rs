//! Snapshot archive inputs into an owned workspace for local-only media tools.
//!
//! Keep the original manifest: trimming it would change range offsets and lose
//! inherited initialization maps. Only the selected media dependencies are copied.
use std::collections::BTreeSet;
use std::io;
use std::time::{Duration, Instant};

use m3u8_rs::MediaPlaylist;
use recording_storage::{validate_key, LocalAssets, RecordingStorage};

use crate::ffmpeg::Range;
use crate::progress::progress_reporter::{ProgressReporter, ProgressReporterTrait};
use crate::recorder_manager::RecorderManagerError;

fn dependency_keys(playlist: &MediaPlaylist, ranges: &[Range]) -> io::Result<Vec<String>> {
    let mut keys = BTreeSet::new();
    let mut active_map = None;
    let mut active_key = None;
    let mut duration = 0.0;
    for segment in &playlist.segments {
        validate_key(&segment.uri)?;
        let map_uri = segment.map.as_ref().map(|map| map.uri.clone()).or_else(|| {
            // Older archives recorded this tag without m3u8-rs parsing it.
            segment
                .unknown_tags
                .iter()
                .find(|tag| tag.tag == "X-MAP")
                .and_then(|tag| tag.rest.as_deref())
                .and_then(|rest| rest.split_once('='))
                .map(|(_, value)| {
                    value
                        .trim()
                        .replace("\\\"", "\"")
                        .trim_matches('"')
                        .to_string()
                })
        });
        if let Some(uri) = map_uri {
            validate_key(&uri)?;
            active_map = Some(uri);
        }
        if let Some(key) = &segment.key {
            if let Some(uri) = &key.uri {
                validate_key(uri)?;
            }
            active_key = key.uri.clone();
        }
        let end = duration + segment.duration as f64;
        if ranges.is_empty()
            || ranges
                .iter()
                .any(|range| range.intersects_segment(duration, end))
        {
            keys.insert(segment.uri.clone());
            keys.extend(active_map.iter().cloned());
            keys.extend(active_key.iter().cloned());
        }
        duration = end;
    }
    Ok(keys.into_iter().collect())
}

pub(crate) async fn materialize(
    storage: &RecordingStorage,
    ranges: &[Range],
) -> Result<LocalAssets, RecorderManagerError> {
    materialize_with_progress::<ProgressReporter>(storage, ranges, None, "准备录播").await
}

pub(crate) async fn materialize_with_progress<R: ProgressReporterTrait>(
    storage: &RecordingStorage,
    ranges: &[Range],
    reporter: Option<&R>,
    stage: &str,
) -> Result<LocalAssets, RecorderManagerError> {
    if let Some(reporter) = reporter {
        reporter.update(&format!("{stage}：读取播放列表")).await;
    }
    let mut bytes = storage.read("playlist.m3u8").await?;
    let (_, mut playlist) = m3u8_rs::parse_media_playlist(&bytes).map_err(|_| {
        RecorderManagerError::M3u8ParseFailed {
            content: String::from_utf8_lossy(&bytes).into_owned(),
        }
    })?;
    if !crate::ffmpeg::playlist::clock_repair::repair(storage, &mut playlist, ranges)
        .await?
        .is_empty()
    {
        bytes.clear();
        playlist.write_to(&mut bytes)?;
    }
    let keys = dependency_keys(&playlist, ranges)?;
    let mut last_update: Option<Instant> = None;
    let assets = storage
        .materialize_with_progress(&keys, |progress| {
            let publish = last_update
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(500))
                || progress.completed_files == progress.total_files;
            if publish {
                last_update = Some(Instant::now());
            }
            async move {
                if let Some(reporter) = reporter.filter(|_| publish) {
                    reporter
                        .update(&format!(
                            "{stage}：{}/{} 文件，已读取 {:.1} MiB",
                            progress.completed_files,
                            progress.total_files,
                            progress.copied_bytes as f64 / (1024.0 * 1024.0)
                        ))
                        .await;
                }
            }
        })
        .await?;
    // Do not re-read the manifest after copying: a live recording may advance.
    assets.write("playlist.m3u8", &bytes).await?;
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYLIST: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2,\nfirst.m4s\n#EXTINF:2,\nsecond.m4s\n#EXT-X-MAP:URI=\"next.mp4\"\n#EXTINF:2,\nthird.m4s\n#EXT-X-ENDLIST\n";

    #[derive(Clone, Default)]
    struct Messages(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl ProgressReporterTrait for Messages {
        async fn update(&self, content: &str) {
            self.0.lock().unwrap().push(content.to_owned());
        }

        async fn finish(&self, _: bool, _: &str) {}
    }

    #[tokio::test]
    async fn preparation_reports_before_io_and_keeps_the_final_counts() {
        let directory = tempfile::tempdir().unwrap();
        let storage = RecordingStorage::local(directory.path());
        let reporter = Messages::default();
        assert!(
            materialize_with_progress(&storage, &[], Some(&reporter), "准备录播 1/2")
                .await
                .is_err()
        );
        assert_eq!(*reporter.0.lock().unwrap(), ["准备录播 1/2：读取播放列表"]);
        storage
            .write(
                "playlist.m3u8",
                b"#EXTM3U\n#EXTINF:2,\na.ts\n#EXTINF:2,\nb.ts\n",
            )
            .await
            .unwrap();
        storage.write("a.ts", &vec![0; 1024 * 1024]).await.unwrap();
        storage.write("b.ts", &vec![0; 1024 * 1024]).await.unwrap();
        let assets = materialize_with_progress(&storage, &[], Some(&reporter), "准备录播 2/2")
            .await
            .unwrap();
        assert_eq!(assets.read("b.ts").await.unwrap().len(), 1024 * 1024);
        let messages = reporter.0.lock().unwrap();
        assert!(messages.contains(&"准备录播 2/2：0/2 文件，已读取 0.0 MiB".into()));
        assert_eq!(
            messages.last().unwrap(),
            "准备录播 2/2：2/2 文件，已读取 2.0 MiB"
        );
    }

    #[tokio::test]
    async fn preparation_persists_processing_even_before_the_manifest_is_read() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE tasks (
                id TEXT PRIMARY KEY, type TEXT, status TEXT, message TEXT,
                metadata TEXT, created_at TEXT
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        let events = crate::events::EventBus::new();
        let db = std::sync::Arc::new(crate::database::Database::new(
            pool,
            crate::database::credentials::CredentialCipher::new(&[0; 32]).unwrap(),
            events.clone(),
        ));
        let task = db
            .generate_task("generate_whole_clip", "", "{}")
            .await
            .unwrap();
        let reporter = ProgressReporter::new(db.clone(), &events, &task.id)
            .await
            .unwrap();
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "pending");
        let directory = tempfile::tempdir().unwrap();
        let storage = RecordingStorage::local(directory.path());
        assert!(
            materialize_with_progress(&storage, &[], Some(&reporter), "准备录播 1/1")
                .await
                .is_err()
        );
        let task = db.get_task(&task.id).await.unwrap();
        assert_eq!(task.status, "processing");
        assert_eq!(task.message, "准备录播 1/1：读取播放列表");
    }

    #[test]
    fn range_dependencies_include_inherited_init_without_changing_timeline() {
        let (_, playlist) = m3u8_rs::parse_media_playlist(PLAYLIST.as_bytes()).unwrap();
        assert_eq!(
            dependency_keys(
                &playlist,
                &[Range {
                    start: 2.5,
                    end: 3.0
                }]
            )
            .unwrap(),
            vec!["init.mp4", "second.m4s"]
        );
        assert_eq!(
            dependency_keys(
                &playlist,
                &[Range {
                    start: 2.1,
                    end: 4.1
                }]
            )
            .unwrap(),
            vec!["init.mp4", "next.mp4", "second.m4s", "third.m4s"]
        );
        assert_eq!(
            dependency_keys(&playlist, &[]).unwrap(),
            vec![
                "first.m4s",
                "init.mp4",
                "next.mp4",
                "second.m4s",
                "third.m4s"
            ]
        );
    }

    #[test]
    fn rejects_external_and_traversing_dependencies_even_outside_selected_range() {
        for uri in [
            "https://example.com/video.ts",
            "../video.ts",
            "/video.ts",
            "file:video.ts",
            "dir\\video.ts",
        ] {
            let text = PLAYLIST.replace("first.m4s", uri);
            let (_, playlist) = m3u8_rs::parse_media_playlist(text.as_bytes()).unwrap();
            assert!(dependency_keys(
                &playlist,
                &[Range {
                    start: 2.1,
                    end: 3.9
                }]
            )
            .is_err());
        }
        let text = PLAYLIST.replace("init.mp4", "https://example.com/init.mp4");
        let (_, playlist) = m3u8_rs::parse_media_playlist(text.as_bytes()).unwrap();
        assert!(dependency_keys(&playlist, &[]).is_err());
    }

    #[tokio::test]
    async fn bounded_export_does_not_repair_missing_segments_after_the_last_range() {
        let dir = tempfile::tempdir().unwrap();
        let storage = RecordingStorage::local(dir.path());
        let manifest = b"#EXTM3U\n#EXTINF:4,\n0.ts\n#EXTINF:4290647.296,\n1.ts\n#EXT-X-ENDLIST\n";
        storage.write("playlist.m3u8", manifest).await.unwrap();
        storage.write("0.ts", b"selected").await.unwrap();
        let ranges = [
            Range {
                start: 1.0,
                end: 2.0,
            },
            Range {
                start: 0.0,
                end: 0.5,
            },
        ];
        let assets = materialize(&storage, &ranges).await.unwrap();
        assert_eq!(assets.read("0.ts").await.unwrap(), b"selected");
        assert_eq!(assets.read("playlist.m3u8").await.unwrap(), manifest);

        // A touching boundary is inclusive, even if a later range ends earlier.
        let mut touching = ranges;
        touching[0].end = 4.0;
        assert!(materialize(&storage, &touching).await.is_err());
        assert!(materialize(&storage, &[]).await.is_err());
    }

    #[tokio::test]
    async fn snapshot_copies_only_dependencies_and_owns_their_lifetime() {
        let dir = tempfile::tempdir().unwrap();
        let storage = RecordingStorage::local(dir.path());
        storage
            .write("playlist.m3u8", PLAYLIST.as_bytes())
            .await
            .unwrap();
        storage.write("init.mp4", b"init").await.unwrap();
        storage.write("next.mp4", b"next init").await.unwrap();
        storage.write("second.m4s", b"media").await.unwrap();
        storage.write("third.m4s", b"more media").await.unwrap();
        // Unselected segments intentionally do not exist in storage.
        let assets = materialize(
            &storage,
            &[Range {
                start: 2.1,
                end: 4.1,
            }],
        )
        .await
        .unwrap();
        let playlist_path = assets.path("playlist.m3u8").unwrap();
        assert_eq!(
            assets.read("playlist.m3u8").await.unwrap(),
            PLAYLIST.as_bytes()
        );
        assert_eq!(assets.read("init.mp4").await.unwrap(), b"init");
        assert_eq!(assets.read("second.m4s").await.unwrap(), b"media");
        assert!(!assets.path("first.m4s").unwrap().exists());
        storage.write("playlist.m3u8", b"changed").await.unwrap();
        assert_eq!(
            assets.read("playlist.m3u8").await.unwrap(),
            PLAYLIST.as_bytes()
        );
        drop(assets);
        assert!(!playlist_path.exists());
        assert_eq!(storage.read("second.m4s").await.unwrap(), b"media");
    }
}
