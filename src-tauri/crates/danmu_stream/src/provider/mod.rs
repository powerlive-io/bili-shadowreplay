mod bilibili;
mod douyin;
mod douyu;
mod huya;
mod kuaishou;
mod twitch;
mod youtube;

use std::{future::Future, time::Duration};

use async_trait::async_trait;
use log::{error, info};
use tokio::sync::{mpsc, RwLock};

use self::bilibili::BiliDanmu;
use self::douyin::DouyinDanmu;
use self::douyu::DouyuDanmu;
use self::huya::HuyaDanmu;
use self::kuaishou::KuaishouDanmu;
use self::twitch::TwitchDanmu;
pub use self::youtube::extract_json_values_after_marker;
use self::youtube::YoutubeDanmu;

use crate::{DanmuMessageType, DanmuStreamError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderType {
    BiliBili,
    Douyin,
    Douyu,
    Huya,
    Kuaishou,
    Twitch,
    Youtube,
}

#[async_trait]
pub trait DanmuProvider: Send + Sync {
    async fn new(identifier: &str, room_id: &str) -> Result<Self, DanmuStreamError>
    where
        Self: Sized;

    async fn start(
        &self,
        tx: mpsc::UnboundedSender<DanmuMessageType>,
    ) -> Result<(), DanmuStreamError>;

    async fn stop(&self) -> Result<(), DanmuStreamError>;
}

async fn run_with_retries<Fut>(
    log_target: &str,
    platform: &str,
    room_id: &str,
    stop: &RwLock<bool>,
    tx: mpsc::UnboundedSender<DanmuMessageType>,
    mut connect: impl FnMut(mpsc::UnboundedSender<DanmuMessageType>) -> Fut,
) -> Result<(), DanmuStreamError>
where
    Fut: Future<Output = Result<(), DanmuStreamError>>,
{
    const RETRY_DELAY: Duration = Duration::from_secs(5);
    let mut retry_count = 0;
    info!(target: log_target, "{platform} WebSocket connection started, room_id: {room_id}");

    loop {
        // Check stop only at loop entry, never interrupting the retry delay.
        if *stop.read().await {
            info!(target: log_target, "{platform} WebSocket connection stopped, room_id: {room_id}");
            return Ok(());
        }

        match connect(tx.clone()).await {
            Ok(()) => {
                info!(
                    target: log_target,
                    "{platform} WebSocket connection closed normally, room_id: {room_id}"
                );
                retry_count = 0;
            }
            Err(e) => {
                error!(
                    target: log_target,
                    "{platform} WebSocket connection error, room_id: {room_id}, error: {e}"
                );
                retry_count += 1;
            }
        }

        info!(
            target: log_target,
            "Retrying connection in {} seconds... (Attempt {retry_count}), room_id: {room_id}",
            RETRY_DELAY.as_secs(),
        );
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Normalize a Twitch channel name or URL for use by the recorder and chat provider.
pub fn normalize_twitch_channel(room_id: &str) -> Result<String, String> {
    twitch::normalize_channel(room_id)
}

/// Creates a new danmu stream provider for the specified platform.
///
/// This function initializes and starts a danmu stream provider based on the specified platform type.
/// The provider will fetch danmu messages and send them through the provided channel.
///
/// # Arguments
///
/// * `provider_type` - The type of platform to fetch danmu from (BiliBili, Douyin, Douyu, Huya, Kuaishou, Twitch or YouTube)
/// * `identifier` - User validation information (e.g., cookies) required by the platform
/// * `room_id` - The unique identifier of the room/channel to fetch danmu from. Notice that douyin room_id is more like a live_id, it changes every time the live starts.
///
/// # Returns
///
/// Returns a provider whose `start` method initializes the websocket:
/// * `Ok(...)` indicates successful provider initialization
/// * `Err(DanmuStreamError)` indicates an error occurred during initialization
///
/// # Examples
///
/// ```no_run
/// use danmu_stream::provider::{new, ProviderType};
///
/// #[tokio::main]
/// async fn main() {
///     let _provider = new(ProviderType::BiliBili, "your_cookie", "123456")
///         .await
///         .expect("provider initialization failed");
/// }
/// ```
pub async fn new(
    provider_type: ProviderType,
    identifier: &str,
    room_id: &str,
) -> Result<Box<dyn DanmuProvider>, DanmuStreamError> {
    match provider_type {
        ProviderType::BiliBili => {
            let bili = BiliDanmu::new(identifier, room_id).await?;
            Ok(Box::new(bili))
        }
        ProviderType::Douyin => {
            let douyin = DouyinDanmu::new(identifier, room_id).await?;
            Ok(Box::new(douyin))
        }
        ProviderType::Douyu => {
            let douyu = DouyuDanmu::new(identifier, room_id).await?;
            Ok(Box::new(douyu))
        }
        ProviderType::Kuaishou => {
            let kuaishou = KuaishouDanmu::new(identifier, room_id).await?;
            Ok(Box::new(kuaishou))
        }
        ProviderType::Huya => {
            let huya = HuyaDanmu::new(identifier, room_id).await?;
            Ok(Box::new(huya))
        }
        ProviderType::Twitch => {
            let twitch = TwitchDanmu::new(identifier, room_id).await?;
            Ok(Box::new(twitch))
        }
        ProviderType::Youtube => {
            let youtube = YoutubeDanmu::new(identifier, room_id).await?;
            Ok(Box::new(youtube))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::poll;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn already_stopped_skips_connection_and_delay() {
        let stop = RwLock::new(true);
        let (tx, rx) = mpsc::unbounded_channel();
        let started = Instant::now();
        run_with_retries(module_path!(), "Fake", "1", &stop, tx, |_| async {
            panic!("unexpected connection")
        })
        .await
        .unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(rx.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn waits_five_seconds_after_error_or_normal_close_even_when_stopping() {
        let stop = RwLock::new(false);
        let (tx, rx) = mpsc::unbounded_channel();
        let started = Instant::now();
        let mut attempts = Vec::new();
        let connect = |tx: mpsc::UnboundedSender<DanmuMessageType>| {
            assert_eq!(tx.strong_count(), 2);
            attempts.push(started.elapsed());
            std::future::ready(match attempts.len() {
                1 => Err(DanmuStreamError::WebsocketError { err: "fake".into() }),
                2 => Ok(()),
                3 => {
                    *stop.try_write().unwrap() = true;
                    Ok(())
                }
                _ => panic!("unexpected connection after stop"),
            })
        };
        let run = run_with_retries(module_path!(), "Fake", "1", &stop, tx, connect);
        let mut run = Box::pin(run);
        assert!(poll!(&mut run).is_pending());
        assert_eq!(rx.sender_strong_count(), 1);
        run.await.unwrap();

        assert_eq!(attempts, [0, 5, 10].map(Duration::from_secs));
        assert_eq!(started.elapsed(), Duration::from_secs(15));
        assert!(rx.is_closed());
    }
}
