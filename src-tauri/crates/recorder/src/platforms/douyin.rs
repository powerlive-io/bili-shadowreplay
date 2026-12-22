#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;
mod response;
pub mod stream_info;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use async_trait::async_trait;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::errors::RecorderError;
use crate::platforms::common::{DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull};
use crate::platforms::douyin::stream_info::collect_available_streams;
use crate::platforms::fallback::{open_candidates, Candidate};
use crate::platforms::PlatformType;
use crate::traits::RecorderTrait;
use crate::{Recorder, UserInfo};

pub type DouyinRecorder = Recorder<DouyinExtra>;

#[derive(Clone)]
pub struct DouyinExtra {
    sec_user_id: String,
    live_stream: Arc<RwLock<Vec<Candidate>>>,
    /// Room info of the latest poll, bridging `poll_room` to `poll_stream`.
    ///
    /// Per-poll state, not session state: every successful `poll_room`
    /// overwrites it and `poll_stream` is its only consumer, so it is
    /// deliberately kept out of `clear_stream` — clearing it there would wipe
    /// the just-polled stream on the poll that first sees the live.
    pending: Arc<RwLock<Option<api::DouyinBasicRoomInfo>>>,
}

fn stream_candidates(stream_data: &str, hls_pull_url: String) -> Vec<Candidate> {
    // A working playlist (even a working live edge) does not prove its
    // oldest segment is readable. It is the first GET of a new archive.
    let hls = |url, label| Candidate::hls(url, label).with_first_segment_probe();
    let mut streams = collect_available_streams(stream_data);
    streams.retain(|stream| stream.quality != "ao");
    // Preserve the SDK's quality order, but exhaust original HLS routes
    // before changing protocol, then try the independent page URL.
    streams.sort_by_key(|stream| match (stream.quality.as_str(), stream.format) {
        ("origin", "hls") => 0,
        ("origin", _) => 1,
        _ => 2,
    });
    let origin_count = streams.partition_point(|stream| stream.quality == "origin");
    let mut candidates: Vec<_> = streams
        .into_iter()
        .map(|stream| {
            let label = stream.label();
            match stream.format {
                "hls" => hls(stream.url, label),
                _ => Candidate::flv(stream.url, label),
            }
        })
        .collect();
    if !hls_pull_url.is_empty() {
        candidates.insert(origin_count, hls(hls_pull_url, "default".into()));
    }
    candidates
}

impl DouyinRecorder {
    pub fn new(
        room_id: &str,
        sec_user_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, crate::errors::RecorderError> {
        Ok(Self::with_extra(
            PlatformType::Douyin,
            room_id,
            account,
            storage,
            channel,
            update_interval,
            enabled,
            DouyinExtra {
                sec_user_id: sec_user_id.to_string(),
                live_stream: Default::default(),
                pending: Arc::new(RwLock::new(None)),
            },
        ))
    }
}

#[async_trait]
impl PlatformApi for DouyinRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let info = api::get_room_info(
            &self.client,
            &self.account,
            &self.room_id,
            &self.extra.sec_user_id,
        )
        .await?;
        *self.extra.pending.write().await = Some(info.clone());

        Ok(RoomPoll {
            // room_status == 0 表示正在直播
            live: info.status == 0,
            room_title: info.room_title.clone(),
            room_cover: info.cover.clone().unwrap_or_default(),
            user: Some(UserInfo {
                user_id: info.sec_user_id.clone(),
                user_name: info.user_name.clone(),
                user_avatar: info.user_avatar.clone(),
            }),
            // The douyin live id is only known together with the stream.
            platform_live_id: None,
        })
    }

    async fn poll_stream(&self) -> bool {
        let Some(info) = self.extra.pending.write().await.take() else {
            return true;
        };

        let candidates = stream_candidates(&info.stream_data, info.hls_url);
        let available = !candidates.is_empty();
        self.sources.begin(&info.room_id_str);
        *self.extra.live_stream.write().await = candidates;
        *self.platform_live_id.write().await = info.room_id_str;
        available
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let candidates = self.extra.live_stream.read().await.clone();
        let mut headers = reqwest::header::HeaderMap::new();
        let agent = crate::utils::user_agent_generator::UserAgentGenerator::new().generate(false);
        headers.insert(
            "user-agent",
            crate::utils::header_value("user-agent", &agent)?,
        );
        headers.insert(
            "referer",
            reqwest::header::HeaderValue::from_static("https://live.douyin.com/"),
        );
        open_candidates(self, live_id, candidates, headers).await
    }

    async fn clear_stream(&self) {
        // `pending` carries the fresh poll into `poll_stream` and must survive
        // the live-transition reset.
        self.extra.live_stream.write().await.clear();
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::Douyin,
            spawn: DanmuSpawn::PerRecording,
        })
    }

    async fn danmu_room_id(&self) -> String {
        // The danmu service subscribes by numeric room id, which is only set
        // together with the stream.
        self.platform_live_id
            .read()
            .await
            .clone()
            .parse::<i64>()
            .unwrap_or(0)
            .to_string()
    }
}

#[async_trait]
impl RecorderTrait for DouyinRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn clear_stream_keeps_the_fresh_polls_bridge() {
        let (tx, _rx) = broadcast::channel(1);
        let recorder = DouyinRecorder::new(
            "room",
            "sec-user-id",
            &Account::default(),
            std::env::temp_dir().join(format!("bsr-douyin-{}", uuid::Uuid::new_v4())),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
        )
        .unwrap();
        *recorder.extra.pending.write().await = Some(api::DouyinBasicRoomInfo {
            room_id_str: "123".to_string(),
            room_title: "title".to_string(),
            cover: None,
            status: 0,
            hls_url: "https://example.com/index.m3u8".to_string(),
            stream_data: "{}".to_string(),
            user_name: "anchor".to_string(),
            user_avatar: String::new(),
            sec_user_id: "sec-user-id".to_string(),
        });

        // The live-transition reset runs between `poll_room` and
        // `poll_stream`: it must clear the session stream but keep the fresh
        // poll's bridge, or the first recording attempt finds no stream.
        recorder.clear_stream().await;

        assert!(recorder.extra.pending.read().await.is_some());
        assert!(recorder.extra.live_stream.read().await.is_empty());
        assert!(recorder.poll_stream().await);
        assert_eq!(recorder.extra.live_stream.read().await.len(), 1);
    }

    #[test]
    fn independent_hls_and_sdk_routes_survive_each_others_absence() {
        let data = r#"{"data":{
            "origin":{"main":{"flv":"flv","hls":"main"},"backup":{"hls":"backup"}},
            "hd":{"main":{"hls":"hd"}},"ao":{"main":{"flv":"audio"}}
        }}"#;
        let candidates = stream_candidates(data, "default".into());
        assert_eq!(
            candidates.iter().map(|c| c.url.url()).collect::<Vec<_>>(),
            ["main", "backup", "flv", "default", "hd"]
        );
        assert_eq!(stream_candidates(data, String::new()).len(), 4);
        assert_eq!(
            stream_candidates("{", "default".into())[0].url.url(),
            "default"
        );
    }

    async fn hls_candidates(server: &MockServer, fallback: ResponseTemplate) -> Vec<Candidate> {
        let base = server.uri();
        for route in ["sdk", "default"] {
            Mock::given(path(format!("/{route}.m3u8")))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n{route}.ts\n#EXTINF:4,\nlatest.ts\n"
                )))
                .mount(server).await;
        }
        Mock::given(path("/sdk.ts"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(path("/default.ts"))
            .respond_with(fallback)
            .expect(1)
            .mount(server)
            .await;
        let data = serde_json::json!({
            "data": {"origin": {"main": {"hls": format!("{base}/sdk.m3u8")}}}
        });
        stream_candidates(&data.to_string(), format!("{base}/default.m3u8"))
    }

    #[tokio::test]
    async fn rejects_unavailable_first_segments_before_starting_an_archive() {
        let server = MockServer::start().await;
        let (tx, mut rx) = broadcast::channel(4);
        let directory = tempfile::tempdir().unwrap();
        let recorder = DouyinRecorder::new(
            "room",
            "user",
            &Account::default(),
            directory.path().to_owned(),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
        )
        .unwrap();
        *recorder.extra.live_stream.write().await =
            hls_candidates(&server, ResponseTemplate::new(200)).await;
        let trace = crate::startup::RecordingTrace::new("douyin", "room", "attempt");
        crate::platforms::common::record_and_finalize(&recorder, "attempt", &trace).await;
        assert!(rx.try_recv().is_err());
        assert!(directory.path().read_dir().unwrap().next().is_none());
        server.verify().await;
    }

    #[tokio::test]
    async fn falls_back_to_readable_hls_when_the_primary_segment_is_gone() {
        let server = MockServer::start().await;
        let fallback = ResponseTemplate::new(200)
            .set_body_bytes(include_bytes!("../../tests/fixtures/probe-h264.ts").as_slice());
        let selected = crate::platforms::fallback::probe_candidates(
            &reqwest::Client::new(),
            hls_candidates(&server, fallback).await,
            &reqwest::header::HeaderMap::new(),
            PlatformType::Douyin,
            "room",
        )
        .await
        .unwrap();
        assert_eq!(selected.url.url(), format!("{}/default.m3u8", server.uri()));
    }
}
