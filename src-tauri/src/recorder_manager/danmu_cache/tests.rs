use super::*;
use crate::ffmpeg::Range;
use crate::recorder_manager::archive_storage_tests::manager;
use recording_storage::{LocalBackend, ObjectMetadata, ObjectPage, RecordingStore, StorageBackend};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

// Use the object append protocol over temporary files, not LocalBackend's
// in-place appends. Count payload GETs separately from revision checks.
struct Backend {
    local: LocalBackend,
    reads: AtomicUsize,
    fail_read: AtomicBool,
}

#[async_trait::async_trait]
impl StorageBackend for Backend {
    async fn read(&self, key: &str) -> io::Result<Vec<u8>> {
        if key.ends_with("/events.jsonl") {
            self.reads.fetch_add(1, Relaxed);
            if self.fail_read.load(Relaxed) {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        self.local.read(key).await
    }

    async fn cache_revision(&self, key: &str) -> io::Result<String> {
        self.local.transfer_revision(key).await
    }

    async fn read_bounded(&self, key: &str, max: usize) -> io::Result<Vec<u8>> {
        self.local.read_bounded(key, max).await
    }

    async fn read_range(&self, key: &str, range: std::ops::Range<u64>) -> io::Result<Vec<u8>> {
        self.local.read_range(key, range).await
    }

    async fn write(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        self.local.write(key, bytes).await
    }

    async fn remove(&self, key: &str) -> io::Result<()> {
        self.local.remove(key).await
    }

    async fn stat(&self, key: &str) -> io::Result<ObjectMetadata> {
        self.local.stat(key).await
    }

    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> io::Result<ObjectPage> {
        self.local.list(prefix, cursor, limit).await
    }
}

const PLATFORM: PlatformType = PlatformType::BiliBili;
const PLAYLIST: &[u8] = b"#EXTM3U\n#EXTINF:20,\na.ts\n#EXT-X-ENDLIST\n";

async fn fixture(
    dir: &std::path::Path,
) -> (
    RecorderManager,
    Arc<Backend>,
    RecordingStorage,
    ClipRangeParams,
) {
    let manager = manager(dir).await;
    let backend = Arc::new(Backend {
        local: LocalBackend::new(dir.canonicalize().unwrap().join("remote")),
        reads: AtomicUsize::new(0),
        fail_read: AtomicBool::new(false),
    });
    manager
        .archive_storage
        .register_backend("remote", RecordingStore::with_backend(backend.clone(), dir))
        .await
        .unwrap();
    manager
        .archive_storage
        .bind_recording("bilibili", "room", "10000", Some("remote"))
        .await
        .unwrap();
    let storage = manager
        .recording_storage(PLATFORM, "room", "10000")
        .await
        .unwrap();
    storage.write("playlist.m3u8", PLAYLIST).await.unwrap();
    let params = serde_json::from_value(serde_json::json!({
        "title": "", "note": "", "cover": "", "platform": "bilibili",
        "room_id": "room", "live_id": "10000", "ranges": [],
        "local_offset": 0, "fix_encoding": false
    }))
    .unwrap();
    (manager, backend, storage, params)
}

fn segment(start: f64, end: f64, offset: f64) -> ClipTiming {
    ClipTiming {
        source: Range { start, end },
        offset,
    }
}

async fn query(manager: &RecorderManager, cache: &DanmuCache) -> Arc<Vec<DanmuEntry>> {
    cache
        .archive(manager, PLATFORM, "room", "10000")
        .await
        .unwrap()
}

async fn cut(
    manager: &RecorderManager,
    params: &ClipRangeParams,
    timing: &[ClipTiming],
    cache: &DanmuCache,
) -> Vec<DanmuEntry> {
    manager
        .material_danmus(params, timing, Some(cache))
        .await
        .unwrap()
}

#[tokio::test]
async fn candidate_windows_and_queued_cuts_share_one_download_across_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, backend, storage, mut params) = fixture(dir.path()).await;
    storage
        .write(
            "events.jsonl",
            b"9900:before\n10000:start\n11250:first\n12500:second\n13000:end\n",
        )
        .await
        .unwrap();
    let run = DanmuCache::default();
    let (first, second) = tokio::join!(query(&manager, &run), query(&manager, &run));
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.len(), 4);
    let resumed = run.resume();
    let rows = query(&manager, &resumed).await;
    assert!(Arc::ptr_eq(&first, &rows));
    let job = resumed.clone();
    drop(resumed);
    params.local_offset = 1;
    for (timing, text, ts) in [
        (segment(0.25, 1.5, 0.1), "first", 100),
        (segment(1.5, 2., 0.25), "second", 250),
    ] {
        let rows = cut(&manager, &params, &[timing], &job).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, text);
        assert_eq!(rows[0].ts, ts);
    }
    assert_eq!(first[1].ts, 1250);
    assert_eq!(backend.reads.load(Relaxed), 1);

    // No continuation, no reuse. The normal material path still reads once
    // and maps non-monotonic/repeated segments to their measured placements.
    let timing = [
        segment(1.5, 2., 0.),
        segment(0.25, 1.5, 3.),
        segment(1.5, 2., 5.),
    ];
    let fresh = manager
        .material_danmus(&params, &timing, None)
        .await
        .unwrap();
    let reused = cut(&manager, &params, &timing, &job).await;
    assert_eq!(
        serde_json::to_value(fresh).unwrap(),
        serde_json::to_value(reused).unwrap()
    );
    assert_eq!(backend.reads.load(Relaxed), 2);
    let other = query(&manager, &DanmuCache::default()).await;
    assert!(!Arc::ptr_eq(&other, &rows));
    assert_eq!(backend.reads.load(Relaxed), 3);
}

#[tokio::test]
async fn revalidate_replacements_committed_chunks_playlist_and_failures() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, backend, storage, params) = fixture(dir.path()).await;
    let cache = DanmuCache::default();
    storage.write("events.jsonl", b"11000:one\n").await.unwrap();
    let first = query(&manager, &cache).await;
    assert_eq!(first[0].content, "one");
    storage.write("events.jsonl", b"11000:two\n").await.unwrap();
    let cache = cache.resume();
    let second = query(&manager, &cache).await;
    assert_eq!(second[0].content, "two");

    let log = storage.open_log("events.jsonl").await.unwrap();
    log.append(b"12000:more\n").await.unwrap();
    backend.fail_read.store(true, Relaxed);
    assert!(manager
        .material_danmus(&params, &[], Some(&cache))
        .await
        .is_err());
    backend.fail_read.store(false, Relaxed);
    let whole = cut(&manager, &params, &[], &cache).await;
    assert_eq!(whole.len(), 2);
    assert_eq!(whole[1].content, "more");
    assert_eq!(backend.reads.load(Relaxed), 4);

    storage
        .write(
            "playlist.m3u8",
            b"#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:11Z\n#EXTINF:20,\na.ts\n",
        )
        .await
        .unwrap();
    let shifted = cut(&manager, &params, &[], &cache).await;
    assert_eq!(shifted[1].ts, 1000);
}

#[tokio::test]
async fn preroll_not_lost_to_query_filter_and_legacy_log_yields_to_events() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, _, storage, mut params) = fixture(dir.path()).await;
    let cache = DanmuCache::default();
    storage
        .write("danmu.txt", b"9800:early\n11000:late\n")
        .await
        .unwrap();
    let query = query(&manager, &cache).await;
    assert_eq!(query.len(), 1);
    assert_eq!(query[0].content, "late");
    params.local_offset = -1;
    let timing = [segment(0., 1., 0.)];
    let rows = cut(&manager, &params, &timing, &cache).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].content, "early");
    assert_eq!(rows[0].ts, 800);
    storage.write("events.jsonl", b"9850:new\n").await.unwrap();
    let whole = cut(&manager, &params, &[], &cache).await;
    assert_eq!(whole[0].content, "new");
    assert_eq!(whole[0].ts, 850);
    storage.remove("events.jsonl").await.unwrap();
    storage.remove("danmu.txt").await.unwrap();
    assert!(cut(&manager, &params, &[], &cache).await.is_empty());
}

#[tokio::test]
async fn same_run_only_shares_the_current_archive_and_bound_backend() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, backend, storage, _) = fixture(dir.path()).await;
    let cache = DanmuCache::default();
    storage.write("events.jsonl", b"11000:one\n").await.unwrap();
    for (platform, room, live) in [
        (PlatformType::Douyu, "room", "10000"),
        (PLATFORM, "other", "10000"),
        (PLATFORM, "room", "20000"),
    ] {
        query(&manager, &cache).await;
        assert!(cache.archive(&manager, platform, room, live).await.is_err());
    }
    query(&manager, &cache).await;
    assert_eq!(backend.reads.load(Relaxed), 4);
    manager
        .archive_storage
        .forget_recording("bilibili", "room", "10000")
        .await
        .unwrap();
    assert!(cache
        .archive(&manager, PLATFORM, "room", "10000")
        .await
        .is_err());
}

#[test]
fn retention_limit_counts_variable_payloads_even_for_a_single_row() {
    let mut rows = vec![DanmuEntry {
        ts: 0,
        event_type: "danmu".into(),
        content: "message".into(),
        emoji_content: None,
        user_name: None,
        price: None,
        sc_duration: None,
    }];
    assert!(fits_budget(&rows, &Vec::new()));
    rows[0].content.reserve(32 * 1024 * 1024);
    assert!(!fits_budget(&rows, &Vec::new()));
}
