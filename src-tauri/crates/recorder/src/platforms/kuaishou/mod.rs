pub mod api;
pub mod response;

use std::sync::atomic::AtomicU64;
use std::sync::{atomic, Arc};

use async_trait::async_trait;
use chrono::Utc;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::core::stream_info::Format;
use crate::errors::RecorderError;
use crate::platforms::common::{DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull};
use crate::platforms::fallback::{open_candidates, Candidate};
use crate::platforms::PlatformType;
use crate::traits::RecorderTrait;
use crate::{Recorder, UserInfo};

#[derive(Clone)]
pub struct KuaishouExtra {
    candidates: Arc<RwLock<Vec<Candidate>>>,
}

pub type KuaishouRecorder = Recorder<KuaishouExtra>;

fn stream_candidates(
    streams: Vec<api::StreamInfo>,
    cookies: &str,
) -> Result<Vec<Candidate>, RecorderError> {
    let mut candidates = Vec::with_capacity(streams.len());
    for stream in streams {
        // History must survive signed URL refreshes. The shared fallback
        // distinguishes the host and protocol; label only the rendition.
        let quality = stream.quality.trim();
        let label = if !quality.is_empty()
            && quality
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '.'))
        {
            format!("{:?}-{quality}", stream.codec)
        } else {
            format!("{:?}-{}", stream.codec, stream.bitrate.unwrap_or_default())
        };
        let candidate = match stream.format {
            Format::HLS => {
                let cookie = api::cookie_for_url(&stream.url, cookies)?;
                let candidate = Candidate::hls(stream.url, label);
                match cookie {
                    Some(cookie) => candidate.with_cookie(cookie),
                    None => candidate,
                }
            }
            Format::FLV => Candidate::flv(stream.url, label),
            Format::RTMP => continue,
        };
        candidates.push(candidate);
    }
    Ok(candidates)
}

impl KuaishouRecorder {
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        event_channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, RecorderError> {
        let recorder = Self::with_extra(
            PlatformType::Kuaishou,
            room_id,
            account,
            storage,
            event_channel,
            update_interval,
            enabled,
            KuaishouExtra {
                candidates: Arc::default(),
            },
        );

        log::info!("[Kuaishou][{room_id}]Recorder created");

        Ok(recorder)
    }

    fn log_info(&self, message: &str) {
        log::info!("[Kuaishou][{}]{}", self.room_id, message);
    }

    fn log_error(&self, message: &str) {
        log::error!("[Kuaishou][{}]{}", self.room_id, message);
    }

    /// The room id is either a full page url or a plain room id.
    fn room_url(&self) -> String {
        if self.room_id.starts_with("http") {
            self.room_id.clone()
        } else {
            format!("https://live.kuaishou.com/u/{}", self.room_id)
        }
    }
}

#[async_trait]
impl PlatformApi for KuaishouRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let url = self.room_url();
        let room_info = api::get_room_info(&self.client, &self.account, &url).await?;

        // Update user info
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
            // Kuaishou has no persistent live id; keep a fresh timestamp.
            platform_live_id: Some(Utc::now().timestamp().to_string()),
        })
    }

    async fn poll_stream(&self) -> bool {
        let url = self.room_url();
        match api::get_stream_urls(&self.client, &self.account, &url)
            .await
            .and_then(|streams| stream_candidates(streams, &self.account.cookies))
        {
            Ok(candidates) => {
                self.log_info(&format!("Found {} stream candidates", candidates.len()));
                *self.extra.candidates.write().await = candidates;
                self.last_update
                    .store(Utc::now().timestamp(), atomic::Ordering::Relaxed);
                true
            }
            Err(error) if api::is_rate_limited_error(&error) => {
                self.log_info("Stream discovery throttled");
                false
            }
            Err(_) => {
                self.log_error("Stream discovery failed");
                !self.extra.candidates.read().await.is_empty()
            }
        }
    }

    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
        let candidates = self.extra.candidates.read().await.clone();
        let headers = api::generate_user_agent_header();
        open_candidates(self, live_id, candidates, headers).await
    }

    async fn clear_stream(&self) {
        self.extra.candidates.write().await.clear();
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::Kuaishou,
            spawn: DanmuSpawn::PerRecording,
        })
    }

    fn is_throttled(&self, error: &RecorderError) -> bool {
        api::is_rate_limited_error(error)
    }
}

#[async_trait]
impl RecorderTrait for KuaishouRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::stream_info::Codec;

    #[test]
    fn only_trusted_https_hls_gets_account_cookie_and_labels_are_unsigned() {
        let trusted = "https://live.kuaishou.com/stream.m3u8?sig=x";
        let other = "https://live.kuaishou.com.example.org/stream.m3u8?sig=y";
        let insecure = "http://live.kuaishou.com/stream.m3u8";
        let flv = "https://live.kuaishou.com/stream.flv";
        let streams = [
            (trusted, Format::HLS),
            (other, Format::HLS),
            (insecure, Format::HLS),
            (flv, Format::FLV),
        ]
        .into_iter()
        .map(|(url, format)| api::StreamInfo {
            url: url.into(),
            quality: "1080p".into(),
            bitrate: None,
            format,
            codec: Codec::AVC,
        })
        .collect();
        let candidates = stream_candidates(streams, "one=1\ntwo=2").unwrap();
        assert_eq!(
            candidates,
            vec![
                Candidate::hls(trusted.into(), "AVC-1080p".into())
                    .with_cookie("one=1; two=2".parse().unwrap()),
                Candidate::hls(other.into(), "AVC-1080p".into()),
                Candidate::hls(insecure.into(), "AVC-1080p".into()),
                Candidate::flv(flv.into(), "AVC-1080p".into()),
            ]
        );
    }
}
