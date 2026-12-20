#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;
pub mod errors;
mod extractor;
pub mod url_builder;

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::core::hls_recorder::HlsStartup;
use crate::errors::RecorderError;
use crate::platforms::common::{
    DanmuConfig, DanmuSpawn, PlatformApi, RecordingTrace, RoomPoll, StreamPull,
};
use crate::platforms::huya::extractor::{PullUrl, StreamInfo};
use crate::platforms::PlatformType;
use crate::traits::{RecorderBasicTrait, RecorderTrait};
use crate::Recorder;

pub type HuyaRecorder = Recorder<HuyaExtra>;

const EARLY_DISCONNECT: Duration = Duration::from_secs(10);
const CDN_COOLDOWN: Duration = Duration::from_secs(60);

/// Per broadcast, not per signed URL or position in Huya's changing CDN list.
/// There is one HLS dispatch even when it redirects to different media hosts.
#[derive(Default)]
struct CdnHistory {
    flv: HashMap<String, Instant>,
    hls: Option<Instant>,
    selected: Option<(&'static str, String)>,
}

impl CdnHistory {
    fn prioritize(&mut self, stream: &mut StreamInfo, now: Instant) {
        self.flv.retain(|_, until| *until > now);
        self.hls = self.hls.filter(|until| *until > now);
        // Stable sort: preferred FLV lines, HLS, then recently failed lines
        // (oldest failure first). Never exclude the only usable source.
        stream
            .candidates
            .sort_by_cached_key(|candidate| match candidate {
                PullUrl::Flv(_) => self.flv.get(&candidate.host()).copied(),
                PullUrl::Hls(_) => self.hls,
            });
    }
}

#[derive(Clone)]
pub struct HuyaExtra {
    live_stream: Arc<RwLock<Option<StreamInfo>>>,
    history: Arc<RwLock<CdnHistory>>,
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
                history: Arc::default(),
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
            if *self.platform_live_id.read().await != id {
                *self.extra.history.write().await = CdnHistory::default();
                *self.platform_live_id.write().await = id;
            }
            *self.extra.live_stream.write().await = Some(stream);
        }

        true
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let Some(mut stream) = self.extra.live_stream.read().await.clone() else {
            return Err(RecorderError::NoStreamAvailable);
        };
        self.extra
            .history
            .write()
            .await
            .prioritize(&mut stream, Instant::now());

        // Probe and record with the same HTTP identity, so a validated URL
        // cannot start failing only because ffmpeg presents differently.
        let (user_agent, http_headers) = api::pull_http_identity();
        let pull_url =
            api::pick_pull_url(self.stream_client(), &stream, &user_agent, &self.room_id)
                .await
                .map_err(|error| RecorderError::ApiError {
                    error: error.to_string(),
                })?;
        self.extra.history.write().await.selected = Some((pull_url.protocol(), pull_url.host()));
        match pull_url {
            PullUrl::Flv(url) => Ok(StreamPull::Flv {
                url,
                user_agent: Some(user_agent),
                http_headers,
                read_timeout: None,
            }),
            PullUrl::Hls(url) => {
                // The probe used no account cookies; the selected variant may
                // be hosted by a third party rather than the dispatch host.
                let mut pull = StreamPull::hls(live_id, &url, None).await?;
                if let StreamPull::Hls { startup, .. } = &mut pull {
                    *startup = HlsStartup::Probed {
                        headers: api::pull_headers(&user_agent),
                    };
                }
                Ok(pull)
            }
        }
    }

    async fn on_media_end(
        &self,
        trace: &RecordingTrace,
        elapsed: Duration,
        result: &Result<(), RecorderError>,
    ) {
        if !self.should_record().await || self.recording_mode().needs_restart() {
            return;
        }
        let mut history = self.extra.history.write().await;
        let Some((protocol, host)) = history.selected.take() else {
            return;
        };
        let stage = match result {
            Err(RecorderError::FfmpegError(message)) if protocol == "flv" => {
                ffmpeg_utils::recording_input_failure_stage(message)
            }
            Err(RecorderError::HlsSegmentDownloadFailed) if protocol == "hls" => Some("segment"),
            Err(
                RecorderError::ClientError(_)
                | RecorderError::InvalidResponseStatus { .. }
                | RecorderError::M3u8ParseFailed { .. }
                | RecorderError::UpdateTimeout,
            ) if protocol == "hls" => Some("playlist"),
            // FFmpeg treats a cleanly closed live input as successful EOF.
            Ok(()) if protocol == "flv" && elapsed < EARLY_DISCONNECT => Some("early_eof"),
            _ => None,
        };
        let Some(stage) = stage else {
            return;
        };
        let defer = elapsed < EARLY_DISCONNECT;
        log::warn!(
            "{trace} Source ended: stage={stage} protocol={protocol} host={host} duration_ms={} deprioritized={defer}",
            elapsed.as_millis()
        );
        if defer {
            let until = Instant::now() + CDN_COOLDOWN;
            if protocol == "flv" {
                history.flv.insert(host, until);
            } else {
                history.hls = Some(until);
            }
        }
    }

    async fn clear_stream(&self) {
        // `pending` carries the fresh poll into `poll_stream` and must survive
        // the live-transition reset.
        *self.extra.live_stream.write().await = None;
        self.extra.history.write().await.selected = None;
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
    use std::sync::atomic::AtomicU64;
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
        let mut history = CdnHistory::default();
        history.flv.insert("a.test".into(), now + CDN_COOLDOWN);
        let stream = StreamInfo {
            candidates: vec![
                PullUrl::Flv("https://user:password@a.test/live.flv?secret=1".into()),
                PullUrl::Flv("https://b.test/live.flv".into()),
                PullUrl::Flv("https://c.test/live.flv".into()),
                PullUrl::Hls("https://a.test/live.m3u8".into()),
            ],
        };
        let mut ranked = stream.clone();
        history.prioritize(&mut ranked, now);
        assert_eq!(
            ranked
                .candidates
                .iter()
                .map(PullUrl::host)
                .collect::<Vec<_>>(),
            ["b.test", "c.test", "a.test", "a.test"]
        );
        assert!(matches!(ranked.candidates[2], PullUrl::Hls(_)));
        let mut recovered = stream.clone();
        history.prioritize(&mut recovered, now + CDN_COOLDOWN);
        assert_eq!(recovered.candidates, stream.candidates);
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
            .extra
            .history
            .write()
            .await
            .flv
            .insert("a.test".into(), now + Duration::from_secs(30));
        for (error, expected_first) in [
            (
                RecorderError::IoError(std::io::Error::other("write failed")),
                "hls",
            ),
            (RecorderError::HlsSegmentDownloadFailed, "flv"),
        ] {
            recorder.extra.history.write().await.selected = Some(("hls", "b.test".into()));
            recorder
                .on_media_end(&trace, Duration::from_secs(2), &Err(error))
                .await;
            let mut next_poll = stream.clone();
            recorder
                .extra
                .history
                .write()
                .await
                .prioritize(&mut next_poll, Instant::now());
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
            recorder.extra.history.write().await.selected = Some(("flv", "a.test".into()));
            recorder.on_media_end(&trace, elapsed, &result).await;
            assert!(recorder.extra.history.read().await.flv.is_empty());
        }
        recorder.extra.history.write().await.selected = Some(("flv", "a.test".into()));
        recorder.recording_mode().set_preference(true);
        recorder.on_media_end(&trace, Duration::ZERO, &Ok(())).await;
        assert!(recorder.extra.history.read().await.flv.is_empty());
    }
}
