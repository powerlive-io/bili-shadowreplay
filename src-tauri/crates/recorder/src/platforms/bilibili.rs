#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;
pub mod profile;
pub mod response;
pub mod stream_info;

use std::sync::atomic::AtomicU64;
use std::sync::{atomic, Arc};

use async_trait::async_trait;
use chrono::Utc;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::core::hls_recorder::{HlsStartup, HlsVariantSelection};
use crate::core::{Codec, Format, HlsStream};
use crate::errors::RecorderError;
use crate::platforms::bilibili::api::{BiliStream, Protocol, Qn, UserInfoCache};
use crate::platforms::common::{
    download_asset, DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull,
};
use crate::platforms::PlatformType;
use crate::traits::{RecorderBasicTrait, RecorderTrait};
use crate::{Recorder, UserInfo};

/// A recorder for `BiliBili` live streams
///
/// This recorder prefers TS HLS streams, falling back to fMP4 when TS is unavailable.
/// As high-quality streams are accessible only to logged-in users, the use of a `BiliClient`, which manages cookies, is required.
pub type BiliRecorder = Recorder<BiliExtra>;

#[derive(Clone)]
pub struct BiliExtra {
    live_stream: Arc<RwLock<Option<BiliStream>>>,
    // Retained across reset_recording so an expired stream can resume safely.
    previous_pull_format: Arc<RwLock<Option<Format>>>,
    // An alternate format is for one broadcast, not a permanent room preference.
    fmp4_session: Arc<RwLock<Option<String>>>,
    user_info_cache: Arc<dyn UserInfoCache>,
}

impl BiliRecorder {
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        event_channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
        user_info_cache: Arc<dyn UserInfoCache>,
    ) -> Result<Self, RecorderError> {
        let recorder = Self::with_extra(
            PlatformType::BiliBili,
            room_id,
            account,
            storage,
            event_channel,
            update_interval,
            enabled,
            BiliExtra {
                live_stream: Arc::new(RwLock::new(None)),
                previous_pull_format: Arc::new(RwLock::new(None)),
                fmp4_session: Arc::new(RwLock::new(None)),
                user_info_cache,
            },
        );

        log::info!("[{room_id}]Recorder for room {room_id} created.");

        Ok(recorder)
    }

    fn log_error(&self, message: &str) {
        log::error!("[{}]{}", self.room_id, message);
    }

    async fn poll_stream_with<F>(&self, mut fetch: impl FnMut(Format) -> F) -> bool
    where
        F: std::future::Future<Output = Result<BiliStream, RecorderError>>,
    {
        let session = self.platform_live_id.read().await.clone();
        let fmp4_only = self.extra.fmp4_session.read().await.as_ref() == Some(&session);
        let new_stream = if fmp4_only {
            fetch(Format::FMP4).await
        } else {
            match fetch(Format::TS).await {
                Ok(stream) => Ok(stream),
                Err(error) => {
                    log::warn!(
                        "[{}]Fetch TS stream failed: {error}; trying fMP4",
                        self.room_id
                    );
                    fetch(Format::FMP4).await
                }
            }
        };

        match new_stream {
            Ok(stream) => {
                *self.extra.fmp4_session.write().await =
                    (stream.format == Format::FMP4).then_some(session);
                self.split_archive_if_format_changed(&stream.format).await;
                log::info!(
                    "[{}]Selected {} / {} with {} CDN node(s)",
                    self.room_id,
                    stream.format,
                    stream.codec,
                    stream.url_info.len()
                );
                *self.extra.live_stream.write().await = Some(stream);
                self.last_update
                    .store(Utc::now().timestamp(), atomic::Ordering::Relaxed);
                true
            }
            Err(error) => {
                self.log_error(&format!("Fetch fMP4 stream failed: {error}"));
                if fmp4_only {
                    // Both formats have had their turn. Do not retry TS in the
                    // same poll or resurrect its rejected cached URLs.
                    *self.extra.fmp4_session.write().await = None;
                    self.clear_stream().await;
                    return false;
                }
                self.extra.live_stream.read().await.is_some()
            }
        }
    }

    async fn split_archive_if_format_changed(&self, next_format: &Format) {
        if !self.should_continue.load(atomic::Ordering::Relaxed) {
            return;
        }
        let previous_format = self.extra.previous_pull_format.read().await;
        if let Some(previous_format) = previous_format.as_ref() {
            if previous_format != next_format {
                log::info!(
                    "[{}]Stream format changed from {} to {}; starting a new archive",
                    self.room_id,
                    previous_format,
                    next_format
                );
                // next_live_id must allocate a new directory and playlist instead
                // of appending a different container to the expired stream's archive.
                self.should_continue.store(false, atomic::Ordering::Relaxed);
            }
        }
    }
}

#[async_trait]
impl PlatformApi for BiliRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let room_info = api::get_room_info(&self.client, &self.account, &self.room_id).await?;
        let live_status = room_info.live_status == 1;

        // Only update user info once
        let user = if self.user_info.read().await.user_id != room_info.user_id {
            match api::get_user_info_cached(
                &self.client,
                &self.account,
                &room_info.user_id,
                self.extra.user_info_cache.as_ref(),
            )
            .await
            {
                Ok(user_info) => Some(UserInfo {
                    user_id: room_info.user_id.to_string(),
                    user_name: user_info.user_name,
                    user_avatar: user_info.user_avatar,
                }),
                Err(e) => {
                    self.log_error(&format!("Failed to get user info: {e}"));
                    None
                }
            }
        } else {
            None
        };

        Ok(RoomPoll {
            live: live_status,
            room_title: room_info.room_title,
            room_cover: room_info.room_cover_url,
            user,
            platform_live_id: live_status.then(|| room_info.live_start_time.to_string()),
        })
    }

    async fn on_live_start(&self) {
        *self.extra.fmp4_session.write().await = None;
        // Maintain the legacy room-cover endpoint separately from archive assets.
        let room_storage = match self
            .storage
            .resolve_room(PlatformType::BiliBili.as_str(), &self.room_id)
            .await
        {
            Ok(storage) => storage,
            Err(error) => {
                self.log_error(&format!("Open room cover storage failed: {error}"));
                return;
            }
        };
        let room_cover_url = self.room_info.read().await.room_cover.clone();
        let _ = download_asset(&self.client, &room_cover_url, &room_storage, "cover.jpg").await;
    }

    async fn poll_stream(&self) -> bool {
        self.poll_stream_with(|format| {
            api::get_stream_info_with_clients(
                &self.client,
                self.stream_client(),
                &self.account,
                &self.room_id,
                Protocol::HttpHls,
                format,
                &[Codec::Avc, Codec::Hevc],
                Qn::Q25000,
            )
        })
        .await
    }

    async fn on_startup_playlist_unavailable(&self, format: &Format) -> bool {
        match format {
            Format::TS => {
                let session = self.platform_live_id.read().await.clone();
                *self.extra.fmp4_session.write().await = Some(session);
                log::info!(
                    "[{}]TS playlists exhausted; trying fMP4 on reconnect",
                    self.room_id
                );
                true
            }
            Format::FMP4 => {
                *self.extra.fmp4_session.write().await = None;
                log::info!(
                    "[{}]fMP4 playlists exhausted; backing off before retrying TS",
                    self.room_id
                );
                false
            }
            Format::Flv => false,
        }
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let Some(current_stream) = self.extra.live_stream.read().await.clone() else {
            return Err(RecorderError::NoStreamAvailable);
        };
        self.sources.begin(&self.platform_live_id.read().await);
        let mut nodes: Vec<_> = current_stream
            .url_info
            .into_iter()
            .map(|info| {
                let expire = info.get_expire();
                Arc::new(HlsStream::new(
                    live_id.to_string(),
                    info.host,
                    current_stream.base_url.clone(),
                    info.extra,
                    current_stream.format.clone(),
                    current_stream.codec.clone(),
                    expire,
                ))
            })
            .collect();
        self.sources
            .prioritize(&mut nodes, |node| node.cdn_key(), std::time::Instant::now());
        let mut nodes = nodes.into_iter();
        let stream = nodes.next().ok_or(RecorderError::NoStreamAvailable)?;
        let fallbacks = nodes.collect();

        *self.extra.previous_pull_format.write().await = Some(current_stream.format);
        Ok(StreamPull::Hls {
            stream,
            startup: HlsStartup::RankedCdns { fallbacks },
            cookies: None,
            variant_selection: HlsVariantSelection::First,
        })
    }

    async fn clear_stream(&self) {
        *self.extra.live_stream.write().await = None;
    }

    async fn prepare_cover(
        &self,
        storage: &recording_storage::RecordingStorage,
    ) -> Result<(), RecorderError> {
        if storage.exists("cover.jpg").await? {
            return Ok(());
        }
        // Download into the archive's resolved backend. The room preference can
        // differ on resume, so its cache must not be required by this archive.
        let url = self.room_info.read().await.room_cover.clone();
        if !url.is_empty() {
            download_asset(&self.client, &url, storage, "cover.jpg").await?;
            return Ok(());
        }
        let room_storage = self
            .storage
            .resolve_room(PlatformType::BiliBili.as_str(), &self.room_id)
            .await?;
        let bytes = room_storage.read("cover.jpg").await?;
        storage.write("cover.jpg", &bytes).await?;

        Ok(())
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::BiliBili,
            spawn: DanmuSpawn::LongLived,
        })
    }
}

#[async_trait]
impl RecorderTrait for BiliRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    mod format_fallback;
    use super::*;
    use crate::danmu::DanmuWriter;
    use crate::events::RecorderEvent;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;
    use wiremock::{matchers::method, Mock, MockServer, Request, ResponseTemplate};

    struct UnusedUserInfoCache;

    #[async_trait]
    impl UserInfoCache for UnusedUserInfoCache {
        async fn get_user_info(&self, _: &str) -> Result<Option<UserInfo>, String> {
            panic!("lifecycle tests must not request user info")
        }

        async fn save_user_info(&self, _: &UserInfo) -> Result<(), String> {
            panic!("lifecycle tests must not save user info")
        }
    }

    async fn recording_fixture() -> (BiliRecorder, broadcast::Receiver<RecorderEvent>) {
        let (tx, rx) = broadcast::channel(10);
        let recorder = BiliRecorder::new(
            "10220184",
            &Account::default(),
            std::env::temp_dir().join(format!("bsr-lifecycle-{}", uuid::Uuid::new_v4())),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
            Arc::new(UnusedUserInfoCache),
        )
        .unwrap();
        *recorder.platform_live_id.write().await = "session-1".into();
        *recorder.live_id.write().await = "segment-1".into();
        *recorder.pre_live_id.write().await = Some("segment-1".into());
        recorder.should_continue.store(true, Ordering::Relaxed);
        recorder.is_recording.store(true, Ordering::Relaxed);
        *recorder.extra.live_stream.write().await = Some(BiliStream::new(
            Format::TS,
            Codec::Avc,
            "/expired.m3u8",
            vec![],
            false,
            None,
        ));
        (recorder, rx)
    }

    #[tokio::test]
    async fn injected_store_preserves_cover_layout_and_required_cover_errors() {
        let directory = tempfile::tempdir().unwrap();
        let store = recording_storage::RecordingStore::local(directory.path());
        let (tx, _rx) = broadcast::channel(10);
        let recorder = BiliRecorder::new(
            "123",
            &Account::default(),
            store.clone(),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
            Arc::new(UnusedUserInfoCache),
        )
        .unwrap();
        let recording = recorder.recording_storage("live").await.unwrap();
        assert_eq!(
            recording.workspace().root(),
            recorder.work_dir("live").await.full_path()
        );
        assert!(matches!(
            recorder.prepare_cover(&recording).await,
            Err(RecorderError::IoError(error)) if error.kind() == std::io::ErrorKind::NotFound
        ));

        store
            .scope("bilibili/123")
            .unwrap()
            .write("cover.jpg", b"room cover")
            .await
            .unwrap();
        recorder.prepare_cover(&recording).await.unwrap();
        assert_eq!(recording.read("cover.jpg").await.unwrap(), b"room cover");
    }

    async fn expired_pull_fixture(format: Format) -> BiliRecorder {
        let (recorder, _) = recording_fixture().await;
        *recorder.extra.live_stream.write().await = Some(BiliStream::new(
            format.clone(),
            Codec::Avc,
            "/live.m3u8",
            vec![api::UrlInfo {
                host: "https://example.test".into(),
                extra: "?expires=1700000000".into(),
            }],
            false,
            None,
        ));
        recorder.open_pull("segment-1").await.unwrap();
        recorder.reset_recording().await;
        assert_eq!(
            *recorder.extra.previous_pull_format.read().await,
            Some(format)
        );
        recorder
    }

    async fn cdn(
        name: &'static str,
        requests: &Arc<Mutex<Vec<String>>>,
        respond: impl Fn(&Request) -> ResponseTemplate + Send + Sync + 'static,
    ) -> MockServer {
        let server = MockServer::start().await;
        let requests = requests.clone();
        Mock::given(method("GET"))
            .respond_with(move |req: &Request| {
                requests.lock().unwrap().push(format!(
                    "{name} {}?{}",
                    req.url.path(),
                    req.url.query().unwrap_or_default()
                ));
                respond(req)
            })
            .mount(&server)
            .await;
        server
    }

    async fn cdn_recorder(
        directory: &tempfile::TempDir,
    ) -> (BiliRecorder, broadcast::Receiver<RecorderEvent>) {
        let (tx, rx) = broadcast::channel(10);
        let recorder = BiliRecorder::new(
            "room",
            &Account::default(),
            recording_storage::RecordingStore::local(directory.path()),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
            Arc::new(UnusedUserInfoCache),
        )
        .unwrap();
        *recorder.platform_live_id.write().await = "broadcast-1".into();
        recorder
            .storage
            .resolve_room("bilibili", "room")
            .await
            .unwrap()
            .write("cover.jpg", b"cover")
            .await
            .unwrap();
        (recorder, rx)
    }

    fn cdn_stream(format: Format, nodes: &[(&MockServer, &str)]) -> BiliStream {
        BiliStream::new(
            format,
            Codec::Avc,
            "/live.m3u8?",
            nodes
                .iter()
                .map(|(server, extra)| api::UrlInfo {
                    host: server.uri(),
                    extra: extra.to_string(),
                })
                .collect(),
            false,
            None,
        )
    }

    async fn record_from_cdns(
        directory: &tempfile::TempDir,
        nodes: &[(&MockServer, &str)],
    ) -> Result<(), RecorderError> {
        let (recorder, _rx) = cdn_recorder(directory).await;
        *recorder.extra.live_stream.write().await = Some(cdn_stream(Format::TS, nodes));
        let trace = crate::startup::RecordingTrace::new("bilibili", "room", "live");
        recorder.start_recording("live", &trace).await
    }

    #[tokio::test]
    async fn stream_ipv4_only_is_pinned_per_pull_without_restricting_the_api_client() {
        let directory = tempfile::tempdir().unwrap();
        let (mut recorder, _rx) = cdn_recorder(&directory).await;
        let preference = Arc::new(atomic::AtomicBool::new(false));
        recorder.set_stream_ipv4_preference(preference.clone());
        let mut worker = recorder.clone();
        worker.prepare_stream_client().unwrap();
        assert!(worker.ipv4_stream_client().is_none());

        let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else {
            return; // IPv6 loopback disabled on this host.
        };
        let v6 = MockServer::builder().listener(listener).start().await;
        let v4 = MockServer::start().await;
        *worker.extra.live_stream.write().await =
            Some(cdn_stream(Format::TS, &[(&v6, "first"), (&v4, "second")]));
        let trace = crate::startup::RecordingTrace::new("bilibili", "room", "live");

        // Both CDNs return 404. Only eligible addresses should receive a GET.
        preference.store(true, Ordering::Relaxed);
        worker.prepare_stream_client().unwrap();
        preference.store(false, Ordering::Relaxed);
        assert!(matches!(
            worker.start_recording("live", &trace).await,
            Err(RecorderError::StartupPlaylistUnavailable { .. })
        ));
        assert!(v6.received_requests().await.unwrap().is_empty());
        assert_eq!(v4.received_requests().await.unwrap().len(), 1);
        let api = worker.client().get(v6.uri()).send().await.unwrap();
        assert!(api.remote_addr().unwrap().is_ipv6());
        worker.prepare_stream_client().unwrap();
        let media = worker.stream_client().get(v6.uri()).send().await.unwrap();
        assert!(media.remote_addr().unwrap().is_ipv6());
    }

    #[tokio::test]
    async fn cdn_retry_records_first_valid_playlist_and_stays_on_its_node() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n\
                        #EXTINF:0.4,\nfirst.ts\n";
        // Even a parseable body is not a successful GET if the CDN returns 403.
        let a = cdn("A", &requests, move |_| {
            ResponseTemplate::new(403).set_body_string(playlist)
        })
        .await;
        let opened = std::sync::atomic::AtomicBool::new(false);
        let b = cdn("B", &requests, move |req| match req.url.path() {
            "/live.m3u8" if !opened.swap(true, Ordering::Relaxed) => {
                ResponseTemplate::new(200).set_body_string(playlist)
            }
            "/first.ts" => ResponseTemplate::new(200)
                .set_body_bytes(include_bytes!("../../tests/fixtures/probe-h264.ts").as_slice()),
            _ => ResponseTemplate::new(410),
        })
        .await;
        let c = cdn("C", &requests, |_| ResponseTemplate::new(503)).await;
        let directory = tempfile::tempdir().unwrap();

        let result = record_from_cdns(
            &directory,
            &[(&a, "n=1"), (&a, "n=2"), (&b, "n=3"), (&c, "n=4")],
        )
        .await;

        // The later 410 is a normal recording failure, not a reason to restart
        // selection. The winning playlist was consumed without another GET.
        assert!(
            matches!(result, Err(RecorderError::InvalidResponseStatus { status }) if status.as_u16() == 410)
        );
        assert_eq!(
            *requests.lock().unwrap(),
            [
                "A /live.m3u8?n=1",
                "B /live.m3u8?n=3",
                "B /first.ts?n=3",
                "B /live.m3u8?n=3"
            ]
        );
        assert_eq!(
            std::fs::read(directory.path().join("bilibili/room/live/segment-1.ts")).unwrap(),
            include_bytes!("../../tests/fixtures/probe-h264.ts").as_slice(),
        );
    }

    #[tokio::test]
    async fn cdn_retry_exhausts_distinct_nodes_in_order() {
        use std::time::Duration;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let a = cdn("A", &requests, |_| {
            ResponseTemplate::new(200).set_body_string("not HLS")
        })
        .await;
        let b = cdn("B", &requests, |_| {
            ResponseTemplate::new(200).set_delay(Duration::from_secs(60))
        })
        .await;
        let c = cdn("C", &requests, |_| ResponseTemplate::new(403)).await;
        let directory = tempfile::tempdir().unwrap();

        let result = tokio::time::timeout(
            Duration::from_secs(15),
            record_from_cdns(
                &directory,
                &[(&a, "n=1"), (&b, "n=2"), (&a, "n=3"), (&c, "n=4")],
            ),
        )
        .await
        .expect("a stalled CDN must not block the remaining nodes");

        assert!(matches!(result,
            Err(RecorderError::StartupPlaylistUnavailable { format: Format::TS, source })
            if matches!(*source, RecorderError::InvalidResponseStatus { status } if status.as_u16() == 403)
        ));
        assert_eq!(
            *requests.lock().unwrap(),
            ["A /live.m3u8?n=1", "B /live.m3u8?n=2", "C /live.m3u8?n=4"]
        );
    }

    #[tokio::test]
    async fn expired_fmp4_switching_to_ts_starts_a_new_archive() {
        let recorder = expired_pull_fixture(Format::FMP4).await;

        recorder.split_archive_if_format_changed(&Format::TS).await;

        assert!(!recorder.should_continue.load(Ordering::Relaxed));
        let new_id = recorder.next_live_id().await;
        assert_ne!(new_id, "segment-1");
        assert_eq!(
            recorder.pre_live_id.read().await.as_deref(),
            Some(new_id.as_str())
        );
    }

    #[tokio::test]
    async fn expired_ts_switching_to_fmp4_starts_a_new_archive() {
        let recorder = expired_pull_fixture(Format::TS).await;

        recorder
            .split_archive_if_format_changed(&Format::FMP4)
            .await;

        assert!(!recorder.should_continue.load(Ordering::Relaxed));
        assert_ne!(recorder.next_live_id().await, "segment-1");
    }

    #[tokio::test]
    async fn expired_fmp4_staying_fmp4_resumes_the_same_archive() {
        let recorder = expired_pull_fixture(Format::FMP4).await;

        recorder
            .split_archive_if_format_changed(&Format::FMP4)
            .await;

        assert!(recorder.should_continue.load(Ordering::Relaxed));
        assert_eq!(recorder.next_live_id().await, "segment-1");
    }

    #[tokio::test]
    async fn recording_reset_preserves_session_and_expiry_resume_state() {
        let (recorder, _) = recording_fixture().await;
        tokio::fs::create_dir_all(recorder.storage.local_root())
            .await
            .unwrap();
        *recorder.danmu_storage.write().await = Some(
            DanmuWriter::from_storage(
                &recording_storage::RecordingStorage::local(recorder.storage.local_root()),
                "events.jsonl",
            )
            .await
            .unwrap(),
        );
        assert!(recorder.danmu_storage.read().await.is_some());

        recorder.reset_recording().await;

        let info = recorder.info().await;
        assert_eq!(info.platform_live_id, "session-1");
        assert!(info.live_id.is_empty());
        assert!(!info.recording);
        assert!(recorder.extra.live_stream.read().await.is_none());
        assert!(recorder.danmu_storage.read().await.is_none());
        assert_eq!(
            recorder.pre_live_id.read().await.as_deref(),
            Some("segment-1")
        );
        assert!(recorder.should_continue.load(Ordering::Relaxed));
        tokio::fs::remove_dir_all(recorder.storage.local_root())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn live_end_keeps_archive_ids_but_reports_stopped_recording() {
        let (recorder, mut rx) = recording_fixture().await;
        recorder.end_live().await;
        let RecorderEvent::LiveEnd {
            recorder: ended, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("expected a live end event")
        };
        assert_eq!(ended.platform_live_id, "session-1");
        assert_eq!(ended.live_id, "segment-1");
        assert!(!ended.recording);
        let current = recorder.info().await;
        assert!(!current.recording);
        assert!(current.live_id.is_empty());
        assert!(current.platform_live_id.is_empty());
    }

    #[tokio::test]
    async fn live_end_after_recording_error_keeps_session_snapshot_and_clears_resume() {
        let (recorder, mut rx) = recording_fixture().await;
        recorder.reset_recording().await;

        // A failed restart must not expose the previous segment as the current recording.
        let live_id = "failed-segment";
        let trace = crate::startup::RecordingTrace::new("bilibili", &recorder.room_id, live_id);
        assert!(matches!(
            recorder.start_recording(live_id, &trace).await,
            Err(RecorderError::NoStreamAvailable)
        ));
        assert!(recorder.info().await.live_id.is_empty());

        recorder.end_live().await;

        let RecorderEvent::LiveEnd {
            recorder: ended, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("expected a live end event")
        };
        assert_eq!(ended.platform_live_id, "session-1");
        assert!(ended.live_id.is_empty());
        assert!(!ended.recording);
        assert!(recorder.info().await.platform_live_id.is_empty());
        assert!(recorder.pre_live_id.read().await.is_none());
        assert!(!recorder.should_continue.load(Ordering::Relaxed));
    }

    #[test]
    fn parse_fmp4_playlist() {
        let content = r#"#EXTM3U
        #EXT-X-VERSION:7
        #EXT-X-START:TIME-OFFSET=0
        #EXT-X-MEDIA-SEQUENCE:323066244
        #EXT-X-TARGETDURATION:1
        #EXT-X-MAP:URI=\"h1758715459.m4s\"
        #EXT-BILI-AUX:97d350|K|7d1e3|fe1425ab
        #EXTINF:1.00,7d1e3|fe1425ab
        323066244.m4s
        #EXT-BILI-AUX:97d706|N|757d4|c9094969
        #EXTINF:1.00,757d4|c9094969
        323066245.m4s
        #EXT-BILI-AUX:97daee|N|8223d|f307566a
        #EXTINF:1.00,8223d|f307566a
        323066246.m4s
        #EXT-BILI-AUX:97dee7|N|775cc|428d567
        #EXTINF:1.00,775cc|428d567
        323066247.m4s
        #EXT-BILI-AUX:97e2df|N|10410|9a62fe61
        #EXTINF:0.17,10410|9a62fe61
        323066248.m4s
        #EXT-BILI-AUX:97e397|K|679d2|8fbee7df
        #EXTINF:1.00,679d2|8fbee7df
        323066249.m4s
        #EXT-BILI-AUX:97e74d|N|8907b|67d1c6ad
        #EXTINF:1.00,8907b|67d1c6ad
        323066250.m4s
        #EXT-BILI-AUX:97eb35|N|87374|f6406797
        #EXTINF:1.00,87374|f6406797
        323066251.m4s
        #EXT-BILI-AUX:97ef2d|N|6b792|b8125097
        #EXTINF:1.00,6b792|b8125097
        323066252.m4s
        #EXT-BILI-AUX:97f326|N|e213|b30c02c6
        #EXTINF:0.17,e213|b30c02c6
        323066253.m4s
        #EXT-BILI-AUX:97f3de|K|65754|7ea6dcc8
        #EXTINF:1.00,65754|7ea6dcc8
        323066254.m4s
        "#;
        let (_, pl) = m3u8_rs::parse_media_playlist(content.as_bytes()).unwrap();
        // ExtTag { tag: "X-MAP", rest: Some("URI=\\\"h1758715459.m4s\\\"") }
        let header_url = pl
            .segments
            .first()
            .unwrap()
            .unknown_tags
            .iter()
            .find(|t| t.tag == "X-MAP")
            .map(|t| {
                let rest = t.rest.clone().unwrap();
                rest.split('=').nth(1).unwrap().replace("\\\"", "")
            });
        // #EXT-BILI-AUX:a5e4e0|K|79b3e|ebde469e
        let is_key = pl
            .segments
            .first()
            .unwrap()
            .unknown_tags
            .iter()
            .find(|t| t.tag == "BILI-AUX")
            .map(|t| {
                let rest = t.rest.clone().unwrap();
                rest.split('|').nth(1).unwrap() == "K"
            });
        assert_eq!(is_key, Some(true));
        assert_eq!(header_url, Some("h1758715459.m4s".to_string()));
    }
}
