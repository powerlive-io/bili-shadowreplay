#[cfg(test)]
use tokio::sync::broadcast;
pub mod api;
pub mod response;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use async_trait::async_trait;
use danmu_stream::provider::ProviderType;
use tokio::sync::RwLock;

use crate::account::Account;
use crate::errors::RecorderError;
use crate::platforms::common::{DanmuConfig, DanmuSpawn, PlatformApi, RoomPoll, StreamPull};
use crate::platforms::PlatformType;
use crate::traits::RecorderTrait;
use crate::{Recorder, UserInfo};

pub type DouyuRecorder = Recorder<DouyuExtra>;

#[derive(Clone)]
pub struct DouyuExtra {
    stream_url: Arc<RwLock<Option<String>>>,
    encryption_key: api::EncryptionCache,
    resolved_room_id: Arc<RwLock<Option<api::RoomIdResolution>>>,
}

impl DouyuRecorder {
    async fn room_numeric_id(&self) -> Result<u64, RecorderError> {
        self.room_numeric_id_at(api::MOBILE_ROOM_BASE).await
    }

    async fn room_numeric_id_at(&self, mobile_base: &str) -> Result<u64, RecorderError> {
        // Serialize lookups so polling and danmu cannot race to refresh an
        // expired fallback. Confirmed mappings never need another request.
        let mut cached = self.extra.resolved_room_id.write().await;
        if let Some(resolved) = cached.as_ref().filter(|resolved| resolved.is_valid()) {
            return Ok(resolved.room_id);
        }

        let resolved =
            api::resolve_room_id_at(&self.client, &self.account, &self.room_id, mobile_base)
                .await
                .map_err(api::DouyuApiError::into_recorder_error)?;
        let room_id = resolved.room_id;
        if room_id.to_string() != self.room_id {
            log::info!(
                "[Douyu][{}] Room handle resolves to room id {room_id}",
                self.room_id
            );
        }
        *cached = Some(resolved);
        Ok(room_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        room_id: &str,
        account: &Account,
        storage: impl Into<recording_storage::RecordingStore>,
        channel: impl Into<crate::events::RecorderEventSender>,
        update_interval: Arc<AtomicU64>,
        enabled: bool,
    ) -> Result<Self, RecorderError> {
        Ok(Self::with_extra(
            PlatformType::Douyu,
            room_id,
            account,
            storage,
            channel,
            update_interval,
            enabled,
            DouyuExtra {
                stream_url: Arc::new(RwLock::new(None)),
                encryption_key: Arc::new(RwLock::new(None)),
                resolved_room_id: Arc::new(RwLock::new(None)),
            },
        ))
    }
}

#[async_trait]
impl PlatformApi for DouyuRecorder {
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
        let room_id = self.room_numeric_id().await?;
        let room = match api::get_room_info(&self.client, &self.account, room_id).await {
            Ok(room) => room,
            Err(api::DouyuApiError::Offline { detail }) => {
                log::info!(
                    "[Douyu][{}] RoomApi reports offline: {detail}",
                    self.room_id
                );
                let previous = self.room_info.read().await.clone();
                return Ok(RoomPoll {
                    live: false,
                    room_title: previous.room_title,
                    room_cover: previous.room_cover,
                    user: None,
                    platform_live_id: None,
                });
            }
            Err(error) => return Err(error.into_recorder_error()),
        };
        let live = response::room_is_live(&room);
        let platform_live_id = live.then(|| response::platform_live_id(&room, room_id));

        Ok(RoomPoll {
            live,
            room_title: room.room_name,
            room_cover: room.room_thumb,
            user: Some(UserInfo {
                // RoomApi does not always include the owner's uid. Keep it
                // empty rather than misreporting the room id as a user id.
                user_id: room.owner_uid,
                user_name: room.owner_name,
                user_avatar: room.avatar,
            }),
            platform_live_id,
        })
    }

    async fn poll_stream(&self) -> bool {
        self.sources.begin(&self.platform_live_id.read().await);
        let room_id = match self.room_numeric_id().await {
            Ok(room_id) => room_id,
            Err(error) => {
                log::error!("[Douyu][{}] Invalid room id: {error}", self.room_id);
                *self.extra.stream_url.write().await = None;
                return false;
            }
        };

        match api::select_stream(
            &self.client,
            &self.account,
            room_id,
            &self.extra.encryption_key,
            &self.sources,
        )
        .await
        {
            Ok(selected) => {
                self.sources.select(selected.cdn, &selected.url, None);
                *self.extra.stream_url.write().await = Some(selected.url);
                true
            }
            Err(error) => {
                *self.extra.stream_url.write().await = None;
                match &error {
                    api::DouyuApiError::Offline { detail } => {
                        log::info!("[Douyu][{}] Stream went offline: {detail}", self.room_id);
                    }
                    api::DouyuApiError::Authentication { detail } => {
                        log::warn!(
                            "[Douyu][{}] Stream authentication failed: {detail}",
                            self.room_id
                        );
                    }
                    _ => {
                        log::warn!("[Douyu][{}] Fetch stream failed: {error}", self.room_id);
                    }
                }
                false
            }
        }
    }

    async fn open_pull(&self, _live_id: &str) -> Result<StreamPull, RecorderError> {
        // A signed URL may only be handed to FFmpeg once.
        let url = self
            .extra
            .stream_url
            .write()
            .await
            .take()
            .ok_or(RecorderError::NoStreamAvailable)?;
        let room_id = self.room_numeric_id().await?;
        let (user_agent, http_headers) = api::pull_http_identity(&self.account, room_id);

        Ok(StreamPull::Flv {
            url,
            user_agent: Some(user_agent),
            http_headers,
            read_timeout: Some(std::time::Duration::from_secs(15)),
        })
    }

    async fn clear_stream(&self) {
        *self.extra.stream_url.write().await = None;
    }

    fn danmu_config(&self) -> Option<DanmuConfig> {
        Some(DanmuConfig {
            provider: ProviderType::Douyu,
            spawn: DanmuSpawn::PerRecording,
        })
    }

    async fn danmu_room_id(&self) -> String {
        self.room_numeric_id()
            .await
            .map(|room_id| room_id.to_string())
            .unwrap_or_else(|_| self.room_id.clone())
    }
}

#[async_trait]
impl RecorderTrait for DouyuRecorder {
    async fn run(&self) {
        self.run_recording_loop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn temporary_room_id_fallback_recovers_without_recreating_the_recorder() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        // Both server errors and successful challenge pages are temporary.
        for failed_page in [
            ResponseTemplate::new(500),
            ResponseTemplate::new(200).set_body_string("<html>verification required</html>"),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/6657"))
                .respond_with(failed_page)
                .with_priority(1)
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/6657"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(r#"roomInfo":{"rid":6979222,"vipId":6657}"#),
                )
                .with_priority(2)
                .expect(1)
                .mount(&server)
                .await;

            let (events, _) = broadcast::channel(4);
            let recorder = DouyuRecorder::new(
                "6657",
                &Account::default(),
                std::env::temp_dir(),
                events,
                Arc::new(AtomicU64::new(10)),
                false,
            )
            .unwrap();
            assert_eq!(
                recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
                6657
            );
            // Repeated lookups must reuse the fallback during its backoff.
            // Always use the mock endpoint, even if caching regresses.
            assert_eq!(
                recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
                6657
            );

            // Advance only the cache clock; resume before any network I/O.
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(61)).await;
            tokio::time::resume();
            assert_eq!(
                recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
                6979222
            );

            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(61)).await;
            tokio::time::resume();
            assert_eq!(
                recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
                6979222
            );
        }
    }

    #[tokio::test]
    async fn confirmed_room_id_equal_to_the_input_is_cached_without_expiring() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/182102"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"roomInfo":{"rid":182102,"vipId":0}"#),
            )
            .expect(1)
            .mount(&server)
            .await;
        let (events, _) = broadcast::channel(4);
        let recorder = DouyuRecorder::new(
            "182102",
            &Account::default(),
            std::env::temp_dir(),
            events,
            Arc::new(AtomicU64::new(10)),
            false,
        )
        .unwrap();
        assert_eq!(
            recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
            182102
        );
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        tokio::time::resume();
        assert_eq!(
            recorder.room_numeric_id_at(&server.uri()).await.unwrap(),
            182102
        );
    }

    #[tokio::test]
    async fn signed_urls_are_single_use_and_clearing_them_does_not_change_cdn_history() {
        let (events, _) = broadcast::channel(4);
        let recorder = DouyuRecorder::new(
            "topic?rid=123",
            &Account::default(),
            std::env::temp_dir(),
            events,
            Arc::new(AtomicU64::new(10)),
            true,
        )
        .unwrap();
        recorder.sources.begin("session");
        recorder
            .sources
            .defer(api::DEFAULT_CDN.into(), std::time::Instant::now());
        let signed = "https://cdn.example/live.flv".to_string();
        recorder.sources.select("hw-h5".into(), &signed, None);
        *recorder.extra.stream_url.write().await = Some(signed.clone());
        assert!(matches!(
            recorder.open_pull("archive").await,
            Ok(StreamPull::Flv { url, .. }) if url == signed
        ));
        assert!(matches!(
            recorder.open_pull("archive").await,
            Err(RecorderError::NoStreamAvailable)
        ));

        *recorder.extra.stream_url.write().await = Some(signed);
        recorder.clear_stream().await;
        assert!(recorder.extra.stream_url.read().await.is_none());
        assert!(recorder.sources.cooldown(api::DEFAULT_CDN).is_some());
        assert!(recorder.sources.cooldown("hw-h5").is_none());
    }
}
