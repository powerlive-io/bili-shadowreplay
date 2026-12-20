#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;
pub mod errors;
mod extractor;
pub mod url_builder;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use async_trait::async_trait;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::errors::RecorderError;
use crate::platforms::common::{DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull};
use crate::platforms::fallback::open_candidates;
use crate::platforms::huya::extractor::StreamInfo;
use crate::platforms::PlatformType;
use crate::traits::RecorderTrait;
use crate::Recorder;

pub type HuyaRecorder = Recorder<HuyaExtra>;

#[derive(Clone)]
pub struct HuyaExtra {
    live_stream: Arc<RwLock<Option<StreamInfo>>>,
    /// Stream info of the latest poll, bridging `poll_room` to `poll_stream`.
    ///
    /// Per-poll state, not session state: every successful `poll_room`
    /// overwrites it and `poll_stream` is its only consumer, so it is
    /// deliberately kept out of `clear_stream` — clearing it there would wipe
    /// the just-polled stream on the poll that first sees the live.
    pending: Arc<RwLock<Option<StreamInfo>>>,
}

impl HuyaRecorder {
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, RecorderError> {
        Ok(Self::with_extra(
            PlatformType::Huya,
            room_id,
            account,
            storage,
            channel,
            update_interval,
            enabled,
            HuyaExtra {
                live_stream: Arc::new(RwLock::new(None)),
                pending: Arc::new(RwLock::new(None)),
            },
        ))
    }
}

#[async_trait]
impl PlatformApi for HuyaRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let (user_info, room_info, stream_info) =
            api::get_room_info(&self.client, &self.account, &self.room_id)
                .await
                .map_err(|error| RecorderError::ApiError {
                    error: error.to_string(),
                })?;
        *self.extra.pending.write().await = Some(stream_info);

        Ok(RoomPoll {
            live: room_info.status,
            room_title: room_info.room_title,
            room_cover: room_info.room_cover,
            user: Some(user_info),
            // The huya live id comes with the stream info.
            platform_live_id: None,
        })
    }

    async fn poll_stream(&self) -> bool {
        if let Some(stream) = self.extra.pending.write().await.take() {
            let id = stream.id();
            self.sources.begin(&id);
            *self.platform_live_id.write().await = id;
            *self.extra.live_stream.write().await = Some(stream);
        }

        true
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let Some(stream) = self.extra.live_stream.read().await.clone() else {
            return Err(RecorderError::NoStreamAvailable);
        };
        let (user_agent, _) = api::pull_http_identity();
        open_candidates(
            self,
            live_id,
            stream.into_candidates(),
            api::pull_headers(&user_agent),
        )
        .await
    }

    async fn clear_stream(&self) {
        // `pending` carries the fresh poll into `poll_stream` and must survive
        // the live-transition reset.
        *self.extra.live_stream.write().await = None;
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::Huya,
            spawn: DanmuSpawn::PerRecording,
        })
    }
}

#[async_trait]
impl RecorderTrait for HuyaRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hls_recorder::HlsStartup;
    use crate::platforms::common::RecordingTrace;
    use crate::platforms::fallback::{
        Candidate, PullUrl, SourceHistory, CDN_COOLDOWN, EARLY_DISCONNECT,
    };
    use crate::traits::RecorderBasicTrait;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn recorder() -> HuyaRecorder {
        let (tx, _rx) = broadcast::channel(1);
        HuyaRecorder::new(
            "room",
            &Account::default(),
            std::env::temp_dir().join(format!("bsr-huya-{}", uuid::Uuid::new_v4())),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn clear_stream_keeps_the_fresh_polls_bridge() {
        let recorder = recorder();
        *recorder.extra.pending.write().await = Some(StreamInfo {
            candidates: vec![PullUrl::Hls("https://example.com/live.m3u8".to_string())],
        });

        // The live-transition reset runs between `poll_room` and
        // `poll_stream`: it must clear the session stream but keep the fresh
        // poll's bridge, or the first recording attempt finds no stream.
        recorder.clear_stream().await;

        assert!(recorder.extra.pending.read().await.is_some());
        assert!(recorder.extra.live_stream.read().await.is_none());
    }

    #[tokio::test]
    async fn short_read_failure_survives_repoll_and_prefers_hls_to_a_fresh_signature() {
        let server = MockServer::start().await;
        Mock::given(path("/live.flv"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"FLV\x01\x05\0\0\0\x09"))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(path("/live.m3u8"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nsegment.ts\n",
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        let source = |signature| StreamInfo {
            candidates: vec![
                PullUrl::Flv(format!("{}/live.flv?signature={signature}", server.uri())),
                PullUrl::Hls(format!("{}/live.m3u8", server.uri())),
            ],
        };
        let recorder = recorder();
        *recorder.extra.pending.write().await = Some(source(1));
        recorder.poll_stream().await;
        let first_id = recorder.next_live_id().await;
        assert!(matches!(
            recorder.open_pull(&first_id).await,
            Ok(StreamPull::Flv { .. })
        ));
        let trace = RecordingTrace::new("huya", "room", &first_id);
        trace.media_committed("flv_segment");
        recorder
            .on_media_end(
                &trace,
                "flv",
                Duration::from_millis(839),
                &Err(RecorderError::FfmpegError(
                    "读取录制数据失败: Input/output error".into(),
                )),
            )
            .await;
        recorder.reset_recording().await;
        *recorder.extra.pending.write().await = Some(source(2));
        recorder.poll_stream().await;
        let second_id = recorder.next_live_id().await;
        assert_ne!(first_id, second_id);
        let StreamPull::Hls {
            startup: HlsStartup::Probed { headers },
            ..
        } = recorder.open_pull(&second_id).await.unwrap()
        else {
            panic!("expected HLS")
        };
        assert_eq!(headers["referer"], api::PULL_REFERER);
        assert!(headers.contains_key("user-agent"));
        assert!(!headers.contains_key("cookie"));

        recorder.reset_live().await;
        *recorder.extra.pending.write().await = Some(source(3));
        recorder.poll_stream().await;
        assert!(matches!(
            recorder.open_pull("next").await,
            Ok(StreamPull::Flv { .. })
        ));
    }

    #[test]
    fn cooldown_preserves_healthy_priority_and_retries_failed_hosts_last() {
        let now = Instant::now();
        let history = SourceHistory::default();
        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv("https://user:password@a.test/live.flv?secret=1".into()),
                PullUrl::Flv("https://b.test/live.flv".into()),
                PullUrl::Flv("https://c.test/live.flv".into()),
                PullUrl::Hls("https://a.test/live.m3u8".into()),
            ],
        };
        let candidates = stream.into_candidates();
        history.defer(candidates[0].key(), now);
        let mut ranked = candidates.clone();
        history.prioritize(&mut ranked, Candidate::key, now);
        assert_eq!(
            ranked.iter().map(|c| c.url.host()).collect::<Vec<_>>(),
            ["b.test", "c.test", "a.test", "a.test"]
        );
        assert!(matches!(ranked[2].url, PullUrl::Hls(_)));
        let mut recovered = candidates.clone();
        history.prioritize(&mut recovered, Candidate::key, now + CDN_COOLDOWN);
        assert_eq!(recovered, candidates);
    }

    #[tokio::test]
    async fn early_hls_segment_failure_puts_hls_behind_a_cooling_flv_host() {
        let recorder = recorder();
        let trace = RecordingTrace::new("huya", "room", "live");
        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv("https://a.test/live.flv".into()),
                PullUrl::Hls("https://b.test/live.m3u8".into()),
            ],
        };
        let now = Instant::now();
        recorder
            .sources
            .defer("a.test".into(), now - Duration::from_secs(30));
        for (error, expected_first) in [
            (
                RecorderError::IoError(std::io::Error::other("write failed")),
                "hls",
            ),
            (RecorderError::HlsSegmentDownloadFailed, "flv"),
        ] {
            recorder
                .sources
                .select("b.test".into(), "https://b.test/live.m3u8", None);
            recorder
                .on_media_end(&trace, "hls", Duration::from_secs(2), &Err(error))
                .await;
            let mut next_poll = stream.clone();
            recorder
                .sources
                .prioritize(&mut next_poll.candidates, PullUrl::host, Instant::now());
            assert_eq!(next_poll.candidates[0].protocol(), expected_first);
        }
    }

    #[tokio::test]
    async fn only_early_source_failures_deprioritize_a_line() {
        let recorder = recorder();
        let trace = RecordingTrace::new("huya", "room", "live");
        for (elapsed, result) in [
            (
                Duration::ZERO,
                Err(RecorderError::IoError(std::io::Error::other("storage"))),
            ),
            (
                Duration::ZERO,
                Err(RecorderError::FfmpegError(
                    "写入录制分片失败: Invalid argument".into(),
                )),
            ),
            (
                EARLY_DISCONNECT,
                Err(RecorderError::FfmpegError(
                    "读取录制数据失败: Input/output error".into(),
                )),
            ),
        ] {
            recorder
                .sources
                .select("a.test".into(), "https://a.test/live.flv", None);
            recorder.on_media_end(&trace, "flv", elapsed, &result).await;
            assert!(recorder.sources.cooldown("a.test").is_none());
        }
        recorder
            .sources
            .select("a.test".into(), "https://a.test/live.flv", None);
        recorder.recording_mode().set_preference(true);
        recorder
            .on_media_end(&trace, "flv", Duration::ZERO, &Ok(()))
            .await;
        assert!(recorder.sources.cooldown("a.test").is_none());
    }
}
