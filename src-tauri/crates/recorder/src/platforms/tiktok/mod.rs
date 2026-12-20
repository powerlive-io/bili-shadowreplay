pub mod api;
pub mod response;

use std::sync::atomic::AtomicU64;
use std::sync::{atomic, Arc};

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::errors::RecorderError;
use crate::platforms::common::{PlatformApi, RoomPoll, StreamPull};
use crate::platforms::fallback::open_candidates;
use crate::platforms::PlatformType;
use crate::traits::RecorderTrait;
use crate::{Recorder, UserInfo};

#[derive(Clone)]
pub struct TikTokExtra {
    stream_sources: Arc<RwLock<Option<api::StreamSources>>>,
}

pub type TikTokRecorder = Recorder<TikTokExtra>;

impl TikTokRecorder {
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        event_channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, RecorderError> {
        let recorder = Self::with_extra(
            PlatformType::TikTok,
            room_id,
            account,
            storage,
            event_channel,
            update_interval,
            enabled,
            TikTokExtra {
                stream_sources: Arc::new(RwLock::new(None)),
            },
        );

        log::info!("[TikTok][{room_id}]Recorder created");

        Ok(recorder)
    }
}

#[async_trait]
impl PlatformApi for TikTokRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        log::info!("[TikTok][{}] Check status", self.room_id);
        let room_info = api::get_room_info(&self.client, &self.account, &self.room_id).await?;

        let user = if self.user_info.read().await.user_id != room_info.user_id {
            Some(UserInfo {
                user_id: room_info.user_id.to_string(),
                user_name: room_info.user_name.clone(),
                user_avatar: room_info.user_avatar.clone(),
            })
        } else {
            None
        };

        Ok(RoomPoll {
            live: room_info.live_status,
            room_title: room_info.room_title,
            room_cover: room_info.room_cover_url,
            user,
            // Synthetic, so only reset_live (not each poll) resets source history.
            platform_live_id: Some(Utc::now().timestamp().to_string()),
        })
    }

    async fn poll_stream(&self) -> bool {
        match api::get_stream_sources(&self.client, &self.account, &self.room_id).await {
            Ok(sources) => {
                *self.extra.stream_sources.write().await = Some(sources);
                self.last_update
                    .store(Utc::now().timestamp(), atomic::Ordering::Relaxed);
                true
            }
            Err(e) => {
                self.clear_stream().await;
                log::error!("[TikTok][{}] Fetch stream failed: {e}", self.room_id);
                false
            }
        }
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let sources = self
            .extra
            .stream_sources
            .write()
            .await
            .take()
            .ok_or(RecorderError::NoStreamAvailable)?;
        open_candidates(self, live_id, sources.candidates, sources.headers).await
    }

    async fn clear_stream(&self) {
        *self.extra.stream_sources.write().await = None;
    }
}

#[async_trait]
impl RecorderTrait for TikTokRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hls_recorder::HlsStartup;
    use crate::platforms::common::RecordingTrace;
    use crate::platforms::fallback::Candidate;
    use std::time::Duration;
    use wiremock::matchers::{header, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn pulls_verified_media_then_rotates_to_flv_instead_of_an_hls_alias() {
        let server = MockServer::start().await;
        let base = server.uri();
        for (file, body) in [
            ("/master.m3u8", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=20\nbad.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=10\ngood.m3u8\n"),
            ("/bad.m3u8", "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nbad.ts\n"),
            ("/good.m3u8", "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\ngood.ts\n"),
            ("/good.ts", "ok"),
            ("/live.flv", "FLV\x01\x05\0\0\0\x09"),
        ] {
            Mock::given(path(file)).and(header("user-agent", "probe"))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .expect(1).mount(&server).await;
        }
        Mock::given(path("/bad.ts"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        let (tx, _rx) = tokio::sync::broadcast::channel(1);
        let recorder = TikTokRecorder::new(
            "room",
            &Account::default(),
            std::env::temp_dir(),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
        )
        .unwrap();
        let sources = |sig| {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("user-agent", "probe".parse().unwrap());
            headers.insert("referer", "https://www.tiktok.com/".parse().unwrap());
            let master = format!("{base}/master.m3u8?sig={sig}");
            api::StreamSources {
                candidates: vec![
                    Candidate::hls(master.clone(), "origin/main".into()).with_segment_probe(),
                    Candidate::hls(master, "legacy".into()).with_segment_probe(),
                    Candidate::flv(format!("{base}/live.flv"), "origin/main".into()),
                ],
                headers,
            }
        };
        *recorder.extra.stream_sources.write().await = Some(sources(1));
        let StreamPull::Hls {
            stream,
            startup: HlsStartup::Probed { headers },
            ..
        } = recorder.open_pull("one").await.unwrap()
        else {
            panic!("expected verified HLS")
        };
        assert_eq!(stream.index(), format!("{base}/good.m3u8"));
        assert_eq!(headers["user-agent"], "probe");
        recorder
            .on_media_end(
                &RecordingTrace::new("tiktok", "room", "one"),
                "hls",
                Duration::from_secs(1),
                &Err(RecorderError::HlsSegmentDownloadFailed),
            )
            .await;
        recorder.reset_recording().await;
        *recorder.extra.stream_sources.write().await = Some(sources(2));
        let StreamPull::Flv {
            url,
            user_agent,
            http_headers,
            ..
        } = recorder.open_pull("two").await.unwrap()
        else {
            panic!("expected verified FLV")
        };
        assert_eq!(url, format!("{base}/live.flv"));
        assert_eq!(user_agent.as_deref(), Some("probe"));
        assert_eq!(
            http_headers,
            [("referer".into(), "https://www.tiktok.com/".into())]
        );
    }
}
