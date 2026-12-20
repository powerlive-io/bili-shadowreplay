#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;

use std::sync::atomic::AtomicU64;
use std::sync::{atomic, Arc};

use async_trait::async_trait;
use chrono::Utc;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::errors::RecorderError;
use crate::platforms::common::{DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull};
use crate::platforms::PlatformType;
use crate::traits::{RecorderBasicTrait, RecorderTrait};
use crate::{Recorder, UserInfo};

#[derive(Clone)]
pub struct TwitchExtra {
    stream_info: Arc<RwLock<Option<api::StreamInfo>>>,
    recording_platform_live_id: Arc<RwLock<String>>,
    recording_quality: Arc<RwLock<Option<String>>>,
}

pub type TwitchRecorder = Recorder<TwitchExtra>;

impl TwitchRecorder {
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        event_channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, RecorderError> {
        let room_id = api::normalize_channel(room_id)?;
        let recorder = Self::with_extra(
            PlatformType::Twitch,
            &room_id,
            account,
            storage,
            event_channel,
            update_interval,
            enabled,
            TwitchExtra {
                stream_info: Arc::new(RwLock::new(None)),
                recording_platform_live_id: Arc::new(RwLock::new(String::new())),
                recording_quality: Default::default(),
            },
        );

        log::info!("[Twitch][{room_id}] Recorder created");
        Ok(recorder)
    }

    fn log_error(&self, message: &str) {
        log::error!("[Twitch][{}]{}", self.room_id, message);
    }
}

#[async_trait]
impl PlatformApi for TwitchRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let room_info = api::get_room_info(&self.client, &self.room_id).await?;
        let user = if self.user_info.read().await.user_id != room_info.user_id {
            Some(UserInfo {
                user_id: room_info.user_id,
                user_name: room_info.user_name,
                user_avatar: room_info.user_avatar,
            })
        } else {
            None
        };

        Ok(RoomPoll {
            live: room_info.live,
            room_title: room_info.title,
            room_cover: room_info.cover,
            user,
            platform_live_id: room_info.live_id,
        })
    }

    async fn poll_stream(&self) -> bool {
        self.sources.begin(&self.platform_live_id.read().await);
        match api::get_stream_url_with_clients(
            &self.client,
            self.stream_client(),
            &self.room_id,
            &self.sources,
        )
        .await
        {
            Ok(stream_info) => {
                self.last_update
                    .store(Utc::now().timestamp(), atomic::Ordering::Relaxed);
                *self.extra.stream_info.write().await = Some(stream_info);
                true
            }
            Err(error) => {
                self.log_error(&format!("Fetch stream failed: {error}"));
                false
            }
        }
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let stream_info = self
            .extra
            .stream_info
            .read()
            .await
            .clone()
            .ok_or(RecorderError::NoStreamAvailable)?;

        let platform_live_id = self.platform_live_id().read().await.clone();
        *self.extra.recording_platform_live_id.write().await = platform_live_id;

        *self.extra.recording_quality.write().await = Some(stream_info.quality);
        StreamPull::probed_hls(
            live_id,
            &stream_info.hls_url,
            api::pull_headers(),
            stream_info.expires,
        )
        .await
    }

    async fn clear_stream(&self) {
        *self.extra.stream_info.write().await = None;
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::Twitch,
            spawn: DanmuSpawn::LongLived,
        })
    }

    fn resume_on_update_timeout(&self) -> bool {
        true
    }

    async fn should_resume_same_recording(&self) -> bool {
        let recording_live_id = self.extra.recording_platform_live_id.read().await.clone();
        let platform_live_id = self.platform_live_id().read().await.clone();
        // A token refresh may choose a different rendition. Keep it out
        // of the previous quality's archive even within the same broadcast.
        let quality = self.extra.recording_quality.read().await.clone();
        let stream = self.extra.stream_info.read().await;
        !recording_live_id.is_empty()
            && recording_live_id == platform_live_id
            && quality.as_ref() == stream.as_ref().map(|s| &s.quality)
    }
}

#[async_trait]
impl RecorderTrait for TwitchRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::RecorderBasicTrait;

    #[tokio::test]
    async fn recorder_normalizes_channels_and_tracks_resume_identity() {
        let (tx, _) = broadcast::channel(1);
        let recorder = TwitchRecorder::new(
            "https://www.twitch.tv/Ninja",
            &Account::default(),
            std::env::temp_dir(),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
        )
        .unwrap();
        assert_eq!(recorder.room_id(), "ninja");
        assert!(recorder.resume_on_update_timeout());
        *recorder.platform_live_id().write().await = "broadcast-1".into();
        *recorder.extra.recording_platform_live_id.write().await = "broadcast-1".into();
        *recorder.pre_live_id().write().await = Some("recording-1".into());
        recorder
            .should_continue()
            .store(true, atomic::Ordering::Relaxed);
        assert_eq!(recorder.next_live_id().await, "recording-1");

        *recorder.extra.recording_quality.write().await = Some("source".into());
        *recorder.extra.stream_info.write().await = Some(api::StreamInfo {
            hls_url: "https://media.test/low.m3u8".into(),
            expires: 0,
            quality: "low".into(),
        });
        recorder
            .should_continue()
            .store(true, atomic::Ordering::Relaxed);
        assert_ne!(recorder.next_live_id().await, "recording-1");
        *recorder.extra.recording_quality.write().await = Some("low".into());
        assert!(recorder.should_resume_same_recording().await);

        *recorder.platform_live_id().write().await = "broadcast-2".into();
        *recorder.pre_live_id().write().await = Some("recording-1".into());
        recorder
            .should_continue()
            .store(true, atomic::Ordering::Relaxed);
        let new_live_id = recorder.next_live_id().await;
        assert_ne!(new_live_id, "recording-1");
        assert_eq!(
            recorder.pre_live_id().read().await.as_deref(),
            Some(new_live_id.as_str())
        );
    }
}
