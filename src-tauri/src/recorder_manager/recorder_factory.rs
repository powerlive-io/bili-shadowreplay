//! Platform-specific recorder setup: room-id normalization, the account
//! requirement for catalog loading, and construction of every recorder type.
//!
//! The manager keeps loading, start/stop, locking and catalog state. Room
//! validation and locking stay in the manager; this module turns an already
//! validated room into a recorder and wires the shared runtime hooks.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use recorder::account::Account;
use recorder::errors::RecorderError;
use recorder::events::RecorderEventSender;
use recorder::platforms::bilibili::BiliRecorder;
use recorder::platforms::douyin::DouyinRecorder;
use recorder::platforms::douyu::DouyuRecorder;
use recorder::platforms::huya::HuyaRecorder;
use recorder::platforms::kuaishou::KuaishouRecorder;
use recorder::platforms::rtmp::{RtmpConfig, RtmpRecorder};
use recorder::platforms::tiktok::TikTokRecorder;
use recorder::platforms::twitch::TwitchRecorder;
use recorder::platforms::youtube::YoutubeRecorder;
use recorder::platforms::PlatformType;
use recorder::traits::RecorderTrait;
use recording_storage::RecordingStore;

use crate::events::RoomTopic;

use super::{RecorderManager, RecorderManagerError};

/// Normalize a room identifier before it becomes a map key or storage scope.
/// The error variants match what each platform's constructor reports.
pub(super) fn normalize_room_id(
    platform: PlatformType,
    room_id: &str,
) -> Result<String, RecorderManagerError> {
    Ok(match platform {
        PlatformType::Twitch => recorder::platforms::twitch::api::normalize_channel(room_id)
            .map_err(RecorderManagerError::RecorderError)?,
        PlatformType::Youtube => recorder::platforms::youtube::normalize_room_id(room_id)?,
        PlatformType::Rtmp => recorder::platforms::rtmp::normalize_room_id(room_id)
            .map_err(|error| RecorderError::ApiError { error })?,
        _ => room_id.to_string(),
    })
}

/// Whether a catalog load must stop when no account is stored for the
/// platform. Platforms that can operate anonymously are listed here.
pub(super) fn requires_account(platform: PlatformType) -> bool {
    !matches!(
        platform,
        PlatformType::Huya
            | PlatformType::Douyu
            | PlatformType::Kuaishou
            | PlatformType::TikTok
            | PlatformType::Twitch
            | PlatformType::Youtube
            | PlatformType::Rtmp
    )
}

/// The arguments every recorder constructor receives. Platform-specific
/// inputs (RTMP configuration, Bilibili's cache, Douyin's sec_user_id) are
/// taken from the manager instead.
struct RecorderArgs<'a> {
    room_id: &'a str,
    account: &'a Account,
    storage: RecordingStore,
    event_tx: RecorderEventSender,
    update_interval: Arc<AtomicU64>,
    enabled: bool,
}

type StandardConstructor<R> = fn(
    &str,
    &Account,
    RecordingStore,
    RecorderEventSender,
    Arc<AtomicU64>,
    bool,
) -> Result<R, RecorderError>;

impl RecorderArgs<'_> {
    /// Construct a recorder whose constructor takes the shared arguments.
    fn standard<R>(
        self,
        new: StandardConstructor<R>,
    ) -> Result<Box<dyn RecorderTrait + Send + Sync>, RecorderManagerError>
    where
        R: RecorderTrait + Send + Sync + 'static,
    {
        Ok(Box::new(new(
            self.room_id,
            self.account,
            self.storage,
            self.event_tx,
            self.update_interval,
            self.enabled,
        )?))
    }
}

impl RecorderManager {
    /// Construct the platform recorder and attach the shared runtime hooks.
    /// The caller owns room validation, insertion and locking.
    /// Returns the recorder and the configuration to persist (including any
    /// port bound at construction).
    pub(super) async fn build_recorder(
        &self,
        platform: PlatformType,
        room_id: &str,
        account: &Account,
        extra: &str,
        enabled: bool,
    ) -> Result<(Box<dyn RecorderTrait + Send + Sync>, String), RecorderManagerError> {
        let storage = self.archive_storage.recording_writer();
        let event_tx = self.get_event_sender();
        let (update_interval, stream_ipv4_preference) = {
            let config = self.config.read().await;
            (
                config.update_interval.clone(),
                config.stream_ipv4_preference.clone(),
            )
        };
        let args = RecorderArgs {
            room_id,
            account,
            storage,
            event_tx,
            update_interval,
            enabled,
        };
        let mut resolved_extra = extra.to_string();
        let mut recorder: Box<dyn RecorderTrait + Send + Sync> = match platform {
            // RTMP binds a listener during construction; persist the actual port.
            PlatformType::Rtmp => {
                let recorder = RtmpRecorder::new(
                    args.room_id,
                    RtmpConfig::parse(extra).map_err(|error| RecorderError::ApiError { error })?,
                    args.storage,
                    args.event_tx,
                    args.enabled,
                )
                .await?;
                resolved_extra = serde_json::to_string(recorder.config()).map_err(|error| {
                    RecorderError::ApiError {
                        error: error.to_string(),
                    }
                })?;
                Box::new(recorder)
            }
            // Bilibili caches user info in the database.
            PlatformType::BiliBili => Box::new(BiliRecorder::new(
                args.room_id,
                args.account,
                args.storage,
                args.event_tx,
                args.update_interval,
                args.enabled,
                self.db.clone(),
            )?),
            // Douyin's `extra` column holds the room owner's sec_user_id.
            PlatformType::Douyin => Box::new(DouyinRecorder::new(
                args.room_id,
                extra,
                args.account,
                args.storage,
                args.event_tx,
                args.update_interval,
                args.enabled,
            )?),
            PlatformType::Douyu => args.standard(DouyuRecorder::new)?,
            PlatformType::Huya => args.standard(HuyaRecorder::new)?,
            PlatformType::Kuaishou => args.standard(KuaishouRecorder::new)?,
            PlatformType::TikTok => args.standard(TikTokRecorder::new)?,
            PlatformType::Twitch => args.standard(TwitchRecorder::new)?,
            PlatformType::Youtube => args.standard(YoutubeRecorder::new)?,
            _ => {
                return Err(RecorderManagerError::InvalidPlatformType {
                    platform: platform.as_str().to_string(),
                })
            }
        };
        // Shared runtime wiring belongs to every platform, after construction.
        recorder.set_stream_ipv4_preference(stream_ipv4_preference);
        let events = self.events.clone();
        let topic = RoomTopic::new(platform.as_str(), room_id);
        recorder.set_preview_sink(Arc::new(move |event| {
            events.publish_preview(&topic, &event);
        }));
        Ok((recorder, resolved_extra))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_room_ids_per_platform() {
        assert_eq!(
            normalize_room_id(PlatformType::Twitch, "https://www.twitch.tv/SomeChannel").unwrap(),
            "somechannel"
        );
        assert_eq!(
            normalize_room_id(
                PlatformType::Youtube,
                "https://www.youtube.com/@creator/live"
            )
            .unwrap(),
            "@creator"
        );
        assert_eq!(
            normalize_room_id(PlatformType::Rtmp, "obs").unwrap(),
            "rtmp-obs"
        );
        assert_eq!(
            normalize_room_id(PlatformType::BiliBili, "42").unwrap(),
            "42"
        );
        assert!(normalize_room_id(PlatformType::Rtmp, "../outside").is_err());
        assert!(normalize_room_id(PlatformType::Twitch, "a/b").is_err());
    }

    #[test]
    fn only_platforms_without_anonymous_access_require_an_account() {
        for platform in [PlatformType::BiliBili, PlatformType::Douyin] {
            assert!(requires_account(platform), "{platform:?}");
        }
        for platform in [
            PlatformType::Huya,
            PlatformType::Douyu,
            PlatformType::Kuaishou,
            PlatformType::TikTok,
            PlatformType::Twitch,
            PlatformType::Youtube,
            PlatformType::Rtmp,
        ] {
            assert!(!requires_account(platform), "{platform:?}");
        }
    }
}
