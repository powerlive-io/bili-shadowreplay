//! Shared recording loop for the platform recorders.
//!
//! Every platform recorder is a [`Recorder`] plus a [`PlatformApi`] impl:
//! status transitions, event emission, the danmu lifecycle and the recording
//! session setup live here once, and each platform only describes how to talk
//! to its API and how to pull its stream.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use danmu_stream::danmu_stream::DanmuStream;
use danmu_stream::provider::ProviderType;
use danmu_stream::{DanmuMessageType, LiveEvent};

use crate::core::flv_recorder::FlvRecorder;
use crate::core::hls_recorder::{
    construct_stream_from_variant, HlsRecorder, HlsStartup, HlsVariantSelection,
};
use crate::core::{Codec, Format, HlsStream};
use crate::danmu::DanmuWriter;
use crate::errors::RecorderError;
use crate::events::RecorderEvent;
pub use crate::startup::RecordingTrace;
use crate::traits::RecorderTrait;
use crate::{RoomInfo, UserInfo};
use recording_storage::RecordingStorage;

/// Room metadata from one platform poll.
pub struct RoomPoll {
    /// Whether the room is currently live.
    pub live: bool,
    pub room_title: String,
    pub room_cover: String,
    /// `Some` overwrites the cached user info.
    pub user: Option<UserInfo>,
    /// Refreshes `platform_live_id` while live, e.g. the platform-side live id.
    pub platform_live_id: Option<String>,
}

/// A failed status check must not turn a previously live room into an
/// offline one, or authorize a recording attempt without a fresh stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomAvailability {
    Idle,
    PreviouslyLive,
    Live,
}

/// Count consecutive recovery attempts without new media, not successful
/// metadata requests or RecordStart events (both can precede a failed pull).
#[derive(Default)]
struct ReconnectBackoff {
    failures: u8,
}

impl ReconnectBackoff {
    fn next_delay(&mut self, has_media: bool, immediate: bool) -> Duration {
        const FAST_RETRIES: u8 = 2;
        self.failures = if has_media {
            0
        } else {
            self.failures.saturating_add(1)
        };
        match self.failures.saturating_sub(FAST_RETRIES) {
            0 if immediate => Duration::ZERO,
            0 => Duration::from_secs(rand::random::<u64>() % 4 + 2),
            step => Duration::from_secs((u64::from(step) * 5).min(30)),
        }
    }
}

/// How a platform's danmu task is spawned and torn down.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DanmuSpawn {
    /// Spawned for every recording attempt, aborted when it ends.
    PerRecording,
    /// Spawned once when the loop starts, kept alive across recordings.
    LongLived,
}

/// The platform's danmu subscription.
#[derive(Clone, Copy)]
pub struct DanmuConfig {
    pub provider: ProviderType,
    pub spawn: DanmuSpawn,
}

/// How a recording attempt pulls the live stream into its work directory.
pub enum StreamPull {
    Hls {
        stream: Arc<HlsStream>,
        startup: HlsStartup,
        cookies: Option<String>,
        variant_selection: HlsVariantSelection,
    },
    Flv {
        url: String,
        /// The viewer identity used when pulling this signed URL.
        user_agent: Option<String>,
        /// Extra HTTP headers for the pull request (e.g. `Referer`).
        http_headers: Vec<(String, String)>,
        /// Optional idle network read limit for HTTP-FLV inputs.
        read_timeout: Option<Duration>,
    },
}

impl StreamPull {
    pub(crate) async fn hls_highest_bandwidth(
        live_id: &str,
        url: &str,
        cookies: Option<String>,
    ) -> Result<Self, RecorderError> {
        Self::hls_with_selection_and_expire(
            live_id,
            url,
            cookies,
            HlsVariantSelection::HighestBandwidth,
            HlsStartup::Direct,
            0,
        )
        .await
    }

    /// Keep the verified playlist, viewer identity and optional token expiry.
    pub(crate) async fn probed_hls(
        live_id: &str,
        url: &str,
        headers: reqwest::header::HeaderMap,
        expire: i64,
    ) -> Result<Self, RecorderError> {
        Self::hls_with_selection_and_expire(
            live_id,
            url,
            None,
            HlsVariantSelection::First,
            HlsStartup::Probed { headers },
            expire,
        )
        .await
    }

    async fn hls_with_selection_and_expire(
        live_id: &str,
        url: &str,
        cookies: Option<String>,
        variant_selection: HlsVariantSelection,
        startup: HlsStartup,
        expire: i64,
    ) -> Result<Self, RecorderError> {
        let stream = construct_stream_from_variant(live_id, url, Format::TS, Codec::Avc)
            .await
            .map_err(|_| RecorderError::NoStreamAvailable)?
            .with_expire(expire);
        Ok(Self::Hls {
            stream: Arc::new(stream),
            startup,
            cookies,
            variant_selection,
        })
    }
}

/// Platform-specific glue for the shared recording loop.
///
/// The loop owns status transitions, event emission, the danmu lifecycle and
/// the session setup; implementations describe how to reach the platform API
/// and how to pull its stream. All state lives in the shared [`Recorder`]
/// base, so implementations only keep their API responses in `extra`.
#[async_trait]
pub trait PlatformApi: RecorderTrait + Clone + Send + Sync + 'static {
    // ----- platform surface -------------------------------------------------

    /// Poll the platform for the room's live status and metadata.
    async fn poll_room(&self) -> Result<RoomPoll, RecorderError>;

    /// Refresh the cached stream for an ongoing live.
    ///
    /// Called only while live and recording is enabled. Returning `false`
    /// skips the recording attempt for this round.
    async fn poll_stream(&self) -> bool;

    /// Build the pull for the cached stream, or fail with
    /// [`RecorderError::NoStreamAvailable`] when there is none.
    async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError>;

    /// Clear the cached stream (per-platform `extra` state).
    async fn clear_stream(&self);

    /// Prepare the cover image in the recording's asset namespace.
    ///
    /// Returning an error aborts the recording attempt, which only makes
    /// sense when the cover is required; the default is deliberately
    /// best-effort — download the current room cover and swallow failures —
    /// so overrides that treat the cover as mandatory return their errors
    /// themselves.
    async fn prepare_cover(&self, storage: &RecordingStorage) -> Result<(), RecorderError> {
        let room_info = self.room_info().read().await.clone();
        let _ = download_asset(self.client(), &room_info.room_cover, storage, "cover.jpg").await;
        Ok(())
    }

    /// The platform's danmu subscription, or `None` when it has none.
    fn danmu_config(&self) -> Option<DanmuConfig> {
        None
    }

    /// Room identifier used to subscribe to danmu. Default: the recorder's
    /// room id.
    async fn danmu_room_id(&self) -> String {
        self.room_id()
    }

    /// Run once right after a live starts, before `LiveStart` is emitted.
    async fn on_live_start(&self) {}

    /// Whether a poll error should back off to "not live" instead of keeping
    /// the previous status. Default: never.
    fn is_throttled(&self, _error: &RecorderError) -> bool {
        false
    }

    /// Whether an HLS source timeout should retry the same recording session.
    /// Most platforms treat a stalled playlist as the end of this recording;
    /// platforms with transient ad/transcode gaps can opt into resuming it.
    fn resume_on_update_timeout(&self) -> bool {
        false
    }

    /// Whether a resumed recording still belongs to the same platform live.
    /// Platforms without their own live-session ID can keep the default.
    async fn should_resume_same_recording(&self) -> bool {
        true
    }

    /// Whether a resolution change should start a new recording segment
    /// without the normal between-recordings delay.
    fn retry_immediately_after_resolution_change(&self) -> bool {
        false
    }

    /// Called only when every initial CDN playlist GET failed, before any
    /// usable media playlist. Return true to request a fast reconnect.
    async fn on_startup_playlist_unavailable(&self, _format: &Format) -> bool {
        false
    }

    /// Observe the actual media pull, excluding discovery and archive setup.
    /// This does not change the archive or reconnect policy.
    async fn on_media_end(
        &self,
        trace: &RecordingTrace,
        protocol: &str,
        elapsed: Duration,
        result: &Result<(), RecorderError>,
    ) {
        if self.should_record().await && !self.recording_mode().needs_restart() {
            self.source_history()
                .finish(trace, protocol, elapsed, result);
        }
    }

    // ----- shared lifecycle -------------------------------------------------

    /// One poll of the room status: store metadata, emit live start/end
    /// events, and distinguish routine monitoring from live recovery.
    async fn check_live(&mut self) -> RoomAvailability {
        let platform = self.platform().as_str();
        let room_id = self.room_id();
        let previous_room = self.room_info().read().await.clone();
        let pre_live_status = previous_room.status;
        let check_started = std::time::Instant::now();
        self.check_status().write().await.checking = true;

        match self.poll_room().await {
            Ok(poll) => {
                let mut metadata_changed = previous_room.room_title != poll.room_title
                    || previous_room.room_cover != poll.room_cover;
                *self.room_info().write().await = RoomInfo {
                    platform: platform.to_string(),
                    room_id: room_id.clone(),
                    room_title: poll.room_title.clone(),
                    room_cover: poll.room_cover,
                    status: poll.live,
                };
                if let Some(user) = poll.user {
                    let user_info = self.user_info();
                    let mut current = user_info.write().await;
                    metadata_changed |= current.user_id != user.user_id
                        || current.user_name != user.user_name
                        || current.user_avatar != user.user_avatar;
                    *current = user;
                }
                if poll.live && !pre_live_status {
                    // A new live session: drop the previous one's state.
                    self.reset_live().await;
                }
                if poll.live {
                    if let Some(platform_live_id) = poll.platform_live_id {
                        *self.platform_live_id().write().await = platform_live_id;
                    }
                }
                self.check_status()
                    .write()
                    .await
                    .finish(check_started, None);
                if metadata_changed && pre_live_status == poll.live {
                    let _ = self
                        .event_channel()
                        .send(RecorderEvent::RoomMetadataUpdated)
                        .await;
                }

                if pre_live_status != poll.live {
                    log::info!(
                        "[{platform}][{room_id}] Live status changed to {}, enabled: {}",
                        poll.live,
                        self.enabled().load(Ordering::Relaxed)
                    );

                    if poll.live {
                        self.on_live_start().await;
                        let _ = self
                            .event_channel()
                            .send(RecorderEvent::LiveStart {
                                recorder: self.info().await,
                            })
                            .await;
                    } else {
                        self.end_live().await;
                    }
                }

                if !poll.live {
                    self.reset_live().await;
                    return RoomAvailability::Idle;
                }
                RoomAvailability::Live
            }
            Err(error) => {
                self.check_status()
                    .write()
                    .await
                    .finish(check_started, Some(error.to_string()));
                if self.is_throttled(&error) {
                    log::info!("[{platform}][{room_id}] Throttled, backing off");
                    return RoomAvailability::Idle;
                }
                if matches!(&error, RecorderError::ClientError(e) if e.is_connect() || e.is_timeout())
                {
                    if let Err(err) = self.refresh_http_clients() {
                        log::warn!("[{platform}][{room_id}] HTTP client refresh failed: {err}");
                    }
                }
                // The poll failed: the live may have started or ended, keep
                // the previous status until the next poll.
                log::warn!("[{platform}][{room_id}] Update room status failed: {error}");
                if pre_live_status {
                    RoomAvailability::PreviouslyLive
                } else {
                    RoomAvailability::Idle
                }
            }
        }
    }

    /// Reset the state a recording attempt owns; session state that the live
    /// may still continue (`platform_live_id`, resume info) is kept.
    async fn reset_recording(&self) {
        let started = std::time::Instant::now();
        let platform = self.platform().as_str();
        let room = self.room_id();
        let live = self.live_id().read().await.clone();
        if !live.is_empty() {
            log::info!("[{platform}][{room}][{live}] Recording cleanup started");
        }
        self.clear_stream().await;
        self.source_history().clear_selected();
        self.last_update()
            .store(Utc::now().timestamp(), Ordering::Relaxed);
        self.last_sequence().store(0, Ordering::Relaxed);
        if self
            .danmu_config()
            .is_some_and(|config| config.spawn == DanmuSpawn::PerRecording)
        {
            self.abort_danmu_task().await;
        }
        // Detach the current writer before draining it; long-lived producers
        // can still deliver preview events, but cannot enqueue into this log.
        let drain_started = std::time::Instant::now();
        if !live.is_empty() {
            log::info!("[{platform}][{room}][{live}] Event log drain started");
        }
        self.close_danmu_log().await;
        self.is_recording().store(false, Ordering::Relaxed);
        *self.live_id().write().await = String::new();
        if !live.is_empty() {
            log::info!(
                "[{platform}][{room}][{live}] Recording cleanup completed: drain_ms={} total_ms={}",
                drain_started.elapsed().as_millis(),
                started.elapsed().as_millis()
            );
        }
    }

    /// Clear all state of the current live session.
    async fn reset_live(&self) {
        self.reset_recording().await;
        self.source_history().reset();
        self.platform_live_id().write().await.clear();
        *self.pre_live_id().write().await = None;
        self.should_continue().store(false, Ordering::Relaxed);
    }

    /// Clear the session before publishing `LiveEnd`, preserving its IDs in
    /// the event snapshot for archive lookup and automatic clip generation.
    async fn end_live(&self) {
        let mut ended = self.info().await;
        self.reset_live().await;
        ended.recording = false;
        let _ = self
            .event_channel()
            .send(RecorderEvent::LiveEnd {
                platform: self.platform(),
                room_id: self.room_id(),
                recorder: ended,
            })
            .await;
    }

    /// Select the app recording id for this attempt. Reuse it only if a
    /// platform confirms the same live session; a new platform live must get a
    /// fresh work directory and media-sequence counter.
    async fn next_live_id(&self) -> String {
        if self.should_continue().swap(false, Ordering::Relaxed) {
            let previous = self.pre_live_id().read().await.clone();
            if let Some(previous) = previous {
                if self.should_resume_same_recording().await
                    && !self.recording_mode().needs_restart()
                {
                    return previous;
                }
            }
            *self.pre_live_id().write().await = None;
            log::info!(
                "[{}][{}] Platform live changed; starting a new archive",
                self.platform().as_str(),
                self.room_id()
            );
        }

        let live_id = crate::new_recording_id();
        self.recording_mode().begin_archive();
        *self.pre_live_id().write().await = Some(live_id.clone());
        live_id
    }

    /// Set up and run one recording attempt for `live_id` until it ends.
    async fn start_recording(
        &self,
        live_id: &str,
        trace: &RecordingTrace,
    ) -> Result<(), RecorderError> {
        log::info!(
            "{trace} Stream download IPv4 only: {}",
            self.ipv4_stream_client().is_some()
        );
        // Fail before any setup when there is no stream to record.
        let pull = trace.stage("stream_open", self.open_pull(live_id)).await?;

        let storage = trace
            .stage("storage_resolve", self.recording_storage(live_id))
            .await?;
        log::info!(
            "{trace} Recording storage resolved: storage={:?}",
            storage.identity()
        );
        trace.stage("storage_prepare", storage.prepare()).await?;

        trace
            .stage("cover_prepare", self.prepare_cover(&storage))
            .await?;

        // Only open the append cursor. Historical event GETs and parsing must
        // never precede video startup, even when resuming the same archive.
        *self.danmu_storage().write().await = match trace
            .stage(
                "danmu_append_open",
                DanmuWriter::from_storage(&storage, "events.jsonl"),
            )
            .await
        {
            Ok(storage) => Some(storage),
            Err(error) => {
                log::error!(
                    "{trace} Event persistence unavailable; continuing video: error_kind={:?}",
                    error.kind()
                );
                None
            }
        };

        if self
            .danmu_config()
            .is_some_and(|config| config.spawn == DanmuSpawn::PerRecording)
        {
            self.spawn_danmu_task().await;
        }

        *self.live_id().write().await = live_id.to_string();
        self.is_recording().store(true, Ordering::Relaxed);

        let mode = self.recording_mode().archive_mode();
        let mut info = self.info_with_audio_only(mode.audio_only).await;
        info.storage_id = storage.identity().map(str::to_owned);
        let _ = trace
            .stage(
                "record_start_dispatch",
                self.event_channel()
                    .send(RecorderEvent::RecordStart { recorder: info }),
            )
            .await;

        let started = std::time::Instant::now();
        let protocol = match &pull {
            StreamPull::Hls { .. } => "hls",
            StreamPull::Flv { .. } => "flv",
        };
        let result = match pull {
            StreamPull::Hls {
                stream,
                startup,
                cookies,
                variant_selection,
            } => {
                let hls_recorder = trace
                    .stage(
                        "hls_initialize",
                        HlsRecorder::new_traced(
                            self.room_id(),
                            stream,
                            self.stream_client().clone(),
                            cookies,
                            self.event_channel().clone(),
                            storage,
                            self.enabled().clone(),
                            variant_selection,
                            trace.clone(),
                        ),
                    )
                    .await?
                    .with_sources(self.source_history().clone())
                    .with_mode(mode);

                trace
                    .stage("media_pull", hls_recorder.start_with_policy(startup))
                    .await
            }
            StreamPull::Flv {
                url,
                user_agent,
                http_headers,
                read_timeout,
            } => {
                let mut flv_recorder = FlvRecorder::new(
                    url,
                    user_agent,
                    http_headers,
                    storage,
                    self.enabled().clone(),
                    self.event_channel().clone(),
                    live_id.to_string(),
                )
                .with_trace(trace.clone())
                .with_ipv4_only(self.ipv4_stream_client().is_some())
                .with_mode(mode);
                if let Some(timeout) = read_timeout {
                    flv_recorder = flv_recorder.with_read_timeout(timeout);
                }

                trace.stage("media_pull", flv_recorder.start()).await
            }
        };
        self.on_media_end(trace, protocol, started.elapsed(), &result)
            .await;
        result
    }

    /// Spawn the danmu task for the danmu configuration of this platform.
    async fn spawn_danmu_task(&self) {
        let danmu_recorder = self.clone();
        *self.danmu_task().lock().await = Some(tokio::spawn(async move {
            let _ = danmu_recorder.run_danmu().await;
        }));
    }

    /// Abort the running danmu task, if any.
    async fn abort_danmu_task(&self) {
        if let Some(task) = self.danmu_task().lock().await.take() {
            task.abort();
            let _ = task.await;
            log::info!(
                "[{platform}][{room}] Danmu task aborted",
                platform = self.platform().as_str(),
                room = self.room_id()
            );
        }
    }

    /// Preview delivery does not wait for persistence. In particular, never
    /// hold the recording-state lock while a full upload queue applies
    /// backpressure: reset/stop must be able to close that queue.
    async fn record_live_event(&self, event: LiveEvent) {
        if let Some(received) = RecorderEvent::danmu_received_from_event(self.room_id(), &event) {
            self.emit_preview_event(received);
        }
        let append = self
            .danmu_storage()
            .read()
            .await
            .as_ref()
            .map(|storage| storage.add_event(&event));
        if let Some(append) = append {
            if let Err(error) = append.await {
                log::error!("Failed to queue live event: {error}");
            }
        }
    }

    /// Run the platform's danmu stream until it closes, emitting and
    /// persisting every received event.
    async fn run_danmu(&self) -> Result<(), RecorderError> {
        let Some(config) = self.danmu_config() else {
            return Ok(());
        };
        let room_id = self.room_id();
        let danmu_stream = DanmuStream::new(
            config.provider,
            &self.account().cookies,
            &self.danmu_room_id().await,
        )
        .await
        .map_err(RecorderError::DanmuStreamError)?;

        let mut start_fut = Box::pin(danmu_stream.start());

        loop {
            tokio::select! {
                start_res = &mut start_fut => {
                    match start_res {
                        Ok(()) => {
                            log::info!("[{platform}][{room_id}] Danmu stream finished", platform = self.platform().as_str(), room_id = room_id);
                            return Ok(());
                        }
                        Err(err) => return Err(RecorderError::DanmuStreamError(err)),
                    }
                }
                recv_res = danmu_stream.recv() => {
                    match recv_res {
                        Ok(Some(message)) => match message {
                            DanmuMessageType::Event(event) => {
                                self.record_live_event(event).await;
                            }
                            DanmuMessageType::DanmuMessage(danmu) => {
                                let event = LiveEvent::danmu(danmu, self.platform().as_str());
                                self.record_live_event(event).await;
                            }
                        },
                        Ok(None) => {
                            log::info!("[{platform}][{room_id}] Danmu stream closed", platform = self.platform().as_str(), room_id = room_id);
                            return Ok(());
                        }
                        Err(err) => return Err(RecorderError::DanmuStreamError(err)),
                    }
                }
            }
        }
    }

    /// The recording loop: poll the room status, record while it is live, and
    /// poll again after a short delay. The task is stored in `record_task`.
    async fn run_recording_loop(&self) {
        if self
            .danmu_config()
            .is_some_and(|config| config.spawn == DanmuSpawn::LongLived)
        {
            self.spawn_danmu_task().await;
        }

        let mut recorder = self.clone();
        *self.record_task().lock().await = Some(tokio::spawn(async move {
            let platform = recorder.platform().as_str();
            let room_id = recorder.room_id();
            log::info!("[{platform}][{room_id}] Start running recorder");

            let mut backoff = ReconnectBackoff::default();
            while !recorder.quit().load(Ordering::Relaxed) {
                let availability = recorder.check_live().await;
                // Snapshot once before discovery, so CDN probes, playlists and
                // media use the same address family even if settings change.
                let network_ready = availability == RoomAvailability::Live
                    && recorder
                        .prepare_stream_client()
                        .inspect_err(|error| {
                            log::error!(
                                "[{platform}][{room_id}] Stream client setup failed: {error}"
                            );
                        })
                        .is_ok();
                // The in-flight status check covers earlier enables. Subscribe
                // before reading the flag so an enable cannot race the wait.
                let mut on_enable = recorder.poll_on_enable().notified();
                let recovering =
                    availability != RoomAvailability::Idle && recorder.should_record().await;
                let (has_media, immediate) = if recovering
                    && network_ready
                    && recorder.poll_stream().await
                    && recorder.should_record().await
                {
                    // This attempt already serves any enable during stream discovery.
                    on_enable = recorder.poll_on_enable().notified();
                    let live_id = recorder.next_live_id().await;
                    let trace = RecordingTrace::new(platform, &room_id, &live_id);
                    let immediate = record_and_finalize(&recorder, &live_id, &trace).await;
                    if recorder.recording_mode().needs_restart() && recorder.should_record().await {
                        backoff = ReconnectBackoff::default();
                        continue;
                    }
                    (trace.has_media(), immediate)
                } else {
                    (false, false)
                };

                let delay = if recovering && recorder.should_record().await {
                    backoff.next_delay(has_media, immediate)
                } else {
                    backoff = ReconnectBackoff::default();
                    status_poll_delay(recorder.update_interval().load(Ordering::Relaxed))
                };
                if !delay.is_zero() {
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            _ = &mut sleep => break,
                            _ = on_enable => {
                                on_enable = recorder.poll_on_enable().notified();
                                if recorder.should_record().await {
                                    backoff = ReconnectBackoff::default();
                                    break;
                                }
                                // Already disabled again: keep the original deadline.
                            }
                        }
                    }
                }
            }
            log::info!("[{platform}][{room_id}] Recording thread quit.");
        }));
    }
}

/// Finish a pull and publish its final state before retrying. Some normal
/// transitions request an immediate reconnect, possibly to the same archive.
pub(super) async fn record_and_finalize(
    recorder: &impl PlatformApi,
    live_id: &str,
    trace: &RecordingTrace,
) -> bool {
    let mut immediate = false;
    if let Err(error) = recorder.start_recording(live_id, trace).await {
        match &error {
            RecorderError::StartupPlaylistUnavailable { format, .. } => {
                // Disabling a recording while the final GET is in flight is not
                // evidence to change format the next time it is enabled.
                if recorder.should_record().await {
                    log::warn!("{trace} {error}");
                    immediate = recorder.on_startup_playlist_unavailable(format).await;
                }
            }
            RecorderError::StreamExpired { expire } => {
                recorder.should_continue().store(true, Ordering::Relaxed);
                log::info!("{trace} Stream renewal requested: expires_at_unix={expire} remaining_seconds={}", expire - Utc::now().timestamp());
            }
            RecorderError::UpdateTimeout if recorder.resume_on_update_timeout() => {
                recorder.should_continue().store(true, Ordering::Relaxed);
                log::warn!("{trace} HLS playlist stalled; resuming the same recording");
            }
            RecorderError::ResolutionChanged { .. }
                if recorder.retry_immediately_after_resolution_change() =>
            {
                immediate = true;
            }
            _ => log::error!("{trace} Update entries error: {error}"),
        }
    }

    // A failed setup emits no RecordEnd without its RecordStart. Snapshot the
    // ended archive's ID, but let consumers see the reset state before dispatch.
    let ended = if recorder.live_id().read().await.is_empty() {
        None
    } else {
        let mode = recorder.recording_mode().archive_mode();
        Some(recorder.info_with_audio_only(mode.audio_only).await)
    };
    recorder.reset_recording().await;
    if let Some(mut recorder_info) = ended {
        recorder_info.recording = false;
        let _ = recorder
            .event_channel()
            .send(RecorderEvent::RecordEnd {
                recorder: recorder_info,
            })
            .await;
    }
    immediate || recorder.should_continue().load(Ordering::Relaxed)
}

/// Delay before the next routine status poll (not an active recovery).
///
/// Room polling hits each platform's public API, so keep a floor even for
/// small configured intervals to stay under rate limits, and jitter larger
/// intervals so the polling cadence is not exactly predictable.
pub(crate) fn status_poll_delay(interval_secs: u64) -> Duration {
    if interval_secs <= 10 {
        Duration::from_secs(rand::random::<u64>() % 11 + 10)
    } else {
        Duration::from_secs(interval_secs + rand::random::<u64>() % 5)
    }
}

/// Download `url` as a storage asset. An empty url is a no-op, matching the platform
/// APIs whose cover fields are optional.
pub(crate) async fn download_asset(
    client: &reqwest::Client,
    url: &str,
    storage: &RecordingStorage,
    key: &str,
) -> Result<(), RecorderError> {
    if url.is_empty() {
        return Ok(());
    }

    let response = client.get(url).send().await?;
    let bytes = response.bytes().await?;
    storage.write(key, &bytes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        account::Account, events::recorder_event_channel, platforms::PlatformType, Recorder,
    };
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicBool, AtomicU64},
    };
    use tokio::{
        sync::{mpsc, RwLock},
        time::Instant,
    };

    #[derive(Clone, Default)]
    struct Metadata {
        room: Arc<RwLock<(String, String, Option<UserInfo>)>>,
        fail_status: Arc<AtomicBool>,
        status_url: Option<String>,
        stream_available: bool,
        polls: Option<mpsc::UnboundedSender<Instant>>,
    }

    #[async_trait]
    impl RecorderTrait for Recorder<Metadata> {
        async fn run(&self) {}
    }

    #[async_trait]
    impl PlatformApi for Recorder<Metadata> {
        async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
            if let Some(polls) = &self.extra.polls {
                polls.send(Instant::now()).unwrap();
            }
            if self.extra.fail_status.load(Ordering::Relaxed) {
                return Err(RecorderError::NoStreamAvailable);
            }
            if let Some(url) = &self.extra.status_url {
                self.client.get(url).send().await?.error_for_status()?;
            }
            let (title, cover, user) = self.extra.room.read().await.clone();
            Ok(RoomPoll {
                live: true,
                room_title: title,
                room_cover: cover,
                user,
                platform_live_id: None,
            })
        }
        async fn poll_stream(&self) -> bool {
            self.extra.stream_available
        }
        async fn open_pull(&self, _: &str) -> Result<StreamPull, RecorderError> {
            Err(RecorderError::NoStreamAvailable)
        }
        async fn clear_stream(&self) {}
    }

    #[tokio::test]
    async fn audio_only_change_interrupts_the_archive_and_prevents_resume() {
        let directory = tempfile::tempdir().unwrap();
        let (tx, _rx) = recorder_event_channel(4);
        let recorder = Recorder::with_extra(
            PlatformType::BiliBili,
            "room",
            &Account::default(),
            recording_storage::RecordingStore::local(directory.path()),
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
            Metadata::default(),
        );
        recorder.recording_mode.set_preference(true);
        let first = recorder.next_live_id().await;
        recorder.recording_mode.set_preference(true);
        recorder.should_continue.store(true, Ordering::Relaxed);
        assert_eq!(recorder.next_live_id().await, first);
        recorder.recording_mode.set_preference(false);
        assert!(recorder.recording_mode.needs_restart());
        assert!(!recorder.info().await.audio_only);
        assert!(recorder.recording_mode.archive_mode().audio_only);
        recorder.should_continue.store(true, Ordering::Relaxed);
        assert_ne!(recorder.next_live_id().await, first);
        assert!(!recorder.recording_mode.needs_restart());
        assert!(!recorder.recording_mode.archive_mode().audio_only);
    }

    #[tokio::test]
    async fn reset_and_stop_flush_partial_event_batches_without_delaying_preview() {
        use crate::danmu::DanmuStorage;
        use crate::traits::RecorderBasicTrait;
        for stop in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (tx, _rx) = recorder_event_channel(4);
            let recorder = Recorder::with_extra(
                PlatformType::BiliBili,
                "room",
                &Account::default(),
                recording_storage::RecordingStore::local(directory.path()),
                tx,
                Arc::new(AtomicU64::new(30)),
                true,
                Metadata::default(),
            );
            let delivered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = delivered.clone();
            recorder.set_preview_sink(Arc::new(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            }));
            let storage = recorder.recording_storage("first").await.unwrap();
            storage.prepare().await.unwrap();
            *recorder.live_id.write().await = "first".into();
            *recorder.danmu_storage.write().await = Some(
                DanmuWriter::from_storage(&storage, "events.jsonl")
                    .await
                    .unwrap(),
            );
            recorder
                .record_live_event(LiveEvent {
                    ts: 1,
                    platform: "bilibili".into(),
                    room_id: "room".into(),
                    event_type: "danmu".into(),
                    data: serde_json::json!({"content":"first"}),
                    raw: serde_json::Value::Null,
                })
                .await;
            assert_eq!(delivered.load(Ordering::Relaxed), 1);
            // Timer starts only after this event; it must not be needed for
            // either preview delivery or the final lifecycle flush.
            assert!(storage.read_log("events.jsonl").await.unwrap().is_empty());
            if stop {
                recorder.stop().await;
            } else {
                recorder.reset_recording().await;
            }
            assert!(recorder.danmu_storage.read().await.is_none());
            let entries = DanmuStorage::read_entries(&storage, "events.jsonl")
                .await
                .unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].content, "first");

            // A later attempt has its own queue; no old events leak into it.
            let next = recorder.recording_storage("second").await.unwrap();
            next.prepare().await.unwrap();
            *recorder.danmu_storage.write().await = Some(
                DanmuWriter::from_storage(&next, "events.jsonl")
                    .await
                    .unwrap(),
            );
            recorder
                .record_live_event(LiveEvent {
                    ts: 2,
                    platform: "bilibili".into(),
                    room_id: "room".into(),
                    event_type: "danmu".into(),
                    data: serde_json::json!({"content":"second"}),
                    raw: serde_json::Value::Null,
                })
                .await;
            recorder.reset_recording().await;
            let entries = DanmuStorage::read_entries(&next, "events.jsonl")
                .await
                .unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].content, "second");
            assert_eq!(
                DanmuStorage::read_entries(&storage, "events.jsonl")
                    .await
                    .unwrap()
                    .len(),
                1
            );
        }
    }

    #[derive(Clone)]
    struct StartupPull(Arc<HlsStream>);

    #[async_trait]
    impl RecorderTrait for Recorder<StartupPull> {
        async fn run(&self) {}
    }

    #[async_trait]
    impl PlatformApi for Recorder<StartupPull> {
        async fn poll_room(&self) -> Result<RoomPoll, RecorderError> {
            Ok(RoomPoll {
                live: true,
                room_title: "test".into(),
                room_cover: String::new(),
                user: None,
                platform_live_id: Some("broadcast".into()),
            })
        }
        async fn poll_stream(&self) -> bool {
            true
        }
        async fn open_pull(&self, live_id: &str) -> Result<StreamPull, RecorderError> {
            StreamPull::hls_with_selection_and_expire(
                live_id,
                &self.extra.0.index(),
                None,
                HlsVariantSelection::First,
                HlsStartup::Direct,
                0,
            )
            .await
        }
        async fn clear_stream(&self) {}
    }

    #[tokio::test]
    async fn switching_mode_rotates_a_live_hls_pull_in_both_directions() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/video");
        Mock::given(path("/live.m3u8")).respond_with(ResponseTemplate::new(200).set_body_string(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-MAP:URI=\"init.m4s\"\n#EXTINF:1.25,\nsegment.m4s\n"
        )).mount(&server).await;
        for name in ["init.m4s", "segment.m4s"] {
            Mock::given(path(format!("/{name}")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_bytes(std::fs::read(fixtures.join(name)).unwrap()),
                )
                .mount(&server)
                .await;
        }
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut events) = recorder_event_channel(32);
        let recorder = Recorder::with_extra(
            PlatformType::BiliBili,
            "room",
            &Account::default(),
            dir.path().to_owned(),
            tx,
            Arc::new(AtomicU64::new(60)),
            true,
            StartupPull(Arc::new(HlsStream::new(
                "test".into(),
                server.uri(),
                "/live.m3u8".into(),
                String::new(),
                Format::FMP4,
                Codec::Avc,
                0,
            ))),
        );
        recorder.run_recording_loop().await;
        tokio::time::timeout(Duration::from_secs(12), async {
            let mut previous = String::new();
            for (index, audio_only) in [false, true, false].into_iter().enumerate() {
                let mut id = String::new();
                loop {
                    match events.recv().await.unwrap() {
                        RecorderEvent::RecordStart { recorder } => {
                            assert!(id.is_empty());
                            assert_eq!(recorder.audio_only, audio_only);
                            id = recorder.live_id;
                            assert_ne!(id, previous);
                        }
                        RecorderEvent::RecordUpdate { live_id, .. } => {
                            assert_eq!(live_id, id);
                            let storage = recorder.recording_storage(&id).await.unwrap();
                            assert!(storage
                                .exists(if audio_only {
                                    "segment-1.ts"
                                } else {
                                    "segment-1.m4s"
                                })
                                .await
                                .unwrap());
                            if index == 2 {
                                recorder.disable().await;
                            } else {
                                recorder.recording_mode.set_preference(!audio_only);
                            }
                        }
                        RecorderEvent::RecordEnd { recorder: ended } => {
                            assert_eq!(ended.live_id, id);
                            assert_eq!(ended.audio_only, audio_only);
                            if index < 2 {
                                let storage = recorder.recording_storage(&id).await.unwrap();
                                assert!(String::from_utf8(
                                    storage.read("playlist.m3u8").await.unwrap()
                                )
                                .unwrap()
                                .contains("#EXT-X-ENDLIST"));
                            }
                            break;
                        }
                        RecorderEvent::LiveEnd { .. } => {
                            panic!("a mode change must not end the broadcast")
                        }
                        _ => {}
                    }
                }
                previous = id;
            }
        })
        .await
        .unwrap();
        recorder.stop().await;
    }

    #[tokio::test]
    async fn video_startup_reaches_playlist_even_when_event_history_reads_never_finish() {
        use crate::danmu::writer_tests::HistoryBackend;
        use std::sync::atomic::AtomicBool;
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let requested = Arc::new(tokio::sync::Notify::new());
        let signal = requested.clone();
        Mock::given(method("GET"))
            .and(path("/live.m3u8"))
            .respond_with(move |_: &wiremock::Request| {
                signal.notify_one();
                ResponseTemplate::new(200).set_body_string(
                    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n",
                )
            })
            .mount(&server)
            .await;
        let backend = Arc::new(HistoryBackend::new("bilibili/room/live/", 10_000));
        let store = recording_storage::RecordingStore::with_backend(
            backend.clone(),
            "unused-startup-probe",
        );
        let (tx, mut rx) = recorder_event_channel(4);
        let recorder = Recorder::with_extra(
            PlatformType::BiliBili,
            "room",
            &Account::default(),
            store,
            tx,
            Arc::new(AtomicU64::new(30)),
            true,
            StartupPull(Arc::new(HlsStream::new(
                "live".into(),
                server.uri(),
                "/live.m3u8".into(),
                String::new(),
                Format::TS,
                Codec::Avc,
                0,
            ))),
        );
        let enabled: Arc<AtomicBool> = recorder.enabled.clone();
        let worker = tokio::spawn(async move {
            recorder
                .start_recording("live", &RecordingTrace::new("bilibili", "room", "live"))
                .await
        });
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, RecorderEvent::RecordStart { .. }));
        tokio::time::timeout(Duration::from_secs(2), requested.notified())
            .await
            .unwrap();
        assert_eq!(backend.history_reads.load(Ordering::Relaxed), 0);
        enabled.store(false, Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn cover_download_uses_the_recording_namespace() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/cover.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"cover bytes"))
            .expect(1)
            .mount(&server)
            .await;
        let directory = tempfile::tempdir().unwrap();
        let store = recording_storage::RecordingStore::local(directory.path());
        let recording = store.recording("twitch", "room", "live").unwrap();
        download_asset(
            &reqwest::Client::new(),
            &format!("{}/cover.jpg", server.uri()),
            &recording,
            "cover.jpg",
        )
        .await
        .unwrap();

        assert_eq!(recording.read("cover.jpg").await.unwrap(), b"cover bytes");
        assert_eq!(
            tokio::fs::read(directory.path().join("twitch/room/live/cover.jpg"))
                .await
                .unwrap(),
            b"cover bytes"
        );
        let other = store.recording("twitch", "other", "live").unwrap();
        assert!(!other.exists("cover.jpg").await.unwrap());
    }

    #[tokio::test]
    async fn empty_cover_url_does_not_create_an_asset() {
        let directory = tempfile::tempdir().unwrap();
        let recording = RecordingStorage::local(directory.path().join("unused"));
        download_asset(&reqwest::Client::new(), "", &recording, "cover.jpg")
            .await
            .unwrap();
        assert!(!recording.exists("cover.jpg").await.unwrap());
        assert!(!directory.path().join("unused").exists());
    }

    #[tokio::test(start_paused = true)]
    async fn live_room_with_recording_disabled_uses_configured_poll_interval() {
        let (tx, mut rx) = recorder_event_channel(4);
        let recorder = Recorder::with_extra(
            PlatformType::Twitch,
            "room",
            &Account::default(),
            PathBuf::new(),
            tx,
            Arc::new(AtomicU64::new(60)),
            false,
            Metadata::default(),
        );

        recorder.run_recording_loop().await;
        assert!(matches!(
            rx.recv().await,
            Some(RecorderEvent::LiveStart { .. })
        ));
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert_eq!(recorder.check_status.read().await.history.len(), 1);
        // The configured 60 seconds plus at most 4 seconds of jitter.
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(recorder.check_status.read().await.history.len(), 2);
        recorder.stop().await;
    }

    fn monitored_room(
        id: &str,
        enabled: bool,
        metadata: Metadata,
    ) -> (Recorder<Metadata>, mpsc::UnboundedReceiver<Instant>) {
        let (polls, times) = mpsc::unbounded_channel();
        let recorder = Recorder::with_extra(
            PlatformType::Twitch,
            id,
            &Account::default(),
            PathBuf::new(),
            recorder_event_channel(4).0,
            Arc::new(AtomicU64::new(60)),
            enabled,
            Metadata {
                polls: Some(polls),
                ..metadata
            },
        );
        (recorder, times)
    }

    #[tokio::test(start_paused = true)]
    async fn enabling_only_wakes_the_target_room_once() {
        let (target, mut polls) = monitored_room(
            "target",
            false,
            Metadata {
                stream_available: true,
                ..Default::default()
            },
        );
        let (other, mut other_polls) = monitored_room("other", false, Metadata::default());
        target.run_recording_loop().await;
        other.run_recording_loop().await;
        polls.recv().await.unwrap();
        other_polls.recv().await.unwrap();
        // A cancelled enable must neither poll early nor lose the next edge.
        target.enable().await;
        target.disable().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(polls.try_recv().is_err());
        let enabled_at = Instant::now();
        target.enable().await;
        assert_eq!(polls.recv().await.unwrap(), enabled_at);
        assert!(
            target.pre_live_id.read().await.is_some(),
            "pull was attempted"
        );
        target.enable().await; // Already enabled; not another request.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(polls.try_recv().is_err());
        assert!(other_polls.try_recv().is_err());
        target.stop().await;
        other.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn enable_during_the_first_poll_uses_its_result_without_polling_twice() {
        let metadata = Metadata {
            stream_available: true,
            ..Default::default()
        };
        let in_flight = metadata.room.write().await;
        let (recorder, mut polls) = monitored_room("new-room", false, metadata.clone());
        recorder.run_recording_loop().await;
        polls.recv().await.unwrap();
        recorder.enable().await;
        drop(in_flight);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(
            recorder.pre_live_id.read().await.is_some(),
            "pull was attempted"
        );
        assert!(polls.try_recv().is_err());
        recorder.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn known_live_failures_back_off_even_when_room_metadata_requests_succeed() {
        // Failure in poll_room, poll_stream, or open_pull must use the same policy.
        for (status_error, stream_available) in [(true, false), (false, false), (false, true)] {
            let (recorder, mut polls) = monitored_room(
                "room",
                true,
                Metadata {
                    fail_status: Arc::new(AtomicBool::new(status_error)),
                    stream_available,
                    ..Default::default()
                },
            );
            recorder.room_info.write().await.status = true;
            recorder.run_recording_loop().await;
            let mut previous = polls.recv().await.unwrap();
            let ramp = [5, 10, 15, 20, 25, 30, 30];
            for expected in [2..=5, 2..=5].into_iter().chain(ramp.map(|s| s..=s)) {
                let next = polls.recv().await.unwrap();
                let seconds = (next - previous).as_secs();
                assert!(
                    expected.contains(&seconds),
                    "waited {seconds}s, expected {expected:?}"
                );
                previous = next;
            }
            // A fresh user request need not wait out the previous failure streak.
            let now = Instant::now();
            recorder.disable().await;
            recorder.enable().await;
            assert_eq!(polls.recv().await.unwrap(), now);
            assert!((2..=5).contains(&(polls.recv().await.unwrap() - now).as_secs()));
            recorder.stop().await;
        }
    }

    #[test]
    fn renewal_is_immediate_unless_repeated_attempts_make_no_media_progress() {
        let mut backoff = ReconnectBackoff::default();
        for seconds in [0, 0, 5, 10] {
            assert_eq!(
                backoff.next_delay(false, true),
                Duration::from_secs(seconds)
            );
        }
        assert_eq!(backoff.next_delay(true, true), Duration::ZERO);
        assert!((2..=5).contains(&backoff.next_delay(false, false).as_secs()));
    }

    #[tokio::test]
    async fn metadata_changes_notify_after_state_is_queryable_without_live_transition() {
        let (tx, mut rx) = recorder_event_channel(4);
        let metadata = Metadata {
            room: Arc::new(RwLock::new(("title".into(), "cover".into(), None))),
            ..Default::default()
        };
        let mut recorder = Recorder::with_extra(
            PlatformType::Twitch,
            "room",
            &Account::default(),
            PathBuf::new(),
            tx,
            Arc::new(AtomicU64::new(10)),
            false,
            metadata.clone(),
        );
        recorder.room_info.write().await.status = true;
        recorder.check_live().await;
        assert!(matches!(
            rx.recv().await,
            Some(RecorderEvent::RoomMetadataUpdated)
        ));
        recorder.check_live().await;
        assert!(tokio::time::timeout(Duration::from_millis(20), rx.recv())
            .await
            .is_err());
        *metadata.room.write().await = ("new title".into(), "new cover".into(), None);
        recorder.check_live().await;
        assert!(matches!(
            rx.recv().await,
            Some(RecorderEvent::RoomMetadataUpdated)
        ));
        let info = recorder.info().await;
        assert!(info.room_info.status);
        assert_eq!(info.room_info.room_title, "new title");
        assert_eq!(info.room_info.room_cover, "new cover");
        metadata.room.write().await.2 = Some(UserInfo {
            user_id: "user".into(),
            user_name: "new name".into(),
            user_avatar: "new avatar".into(),
        });
        recorder.check_live().await;
        assert!(matches!(
            rx.recv().await,
            Some(RecorderEvent::RoomMetadataUpdated)
        ));
        let info = recorder.info().await;
        assert_eq!(info.user_info.user_name, "new name");
        assert_eq!(info.user_info.user_avatar, "new avatar");
        recorder.check_live().await;
        assert!(tokio::time::timeout(Duration::from_millis(20), rx.recv())
            .await
            .is_err());
        metadata.room.write().await.2 = None;
        recorder.check_live().await;
        assert!(tokio::time::timeout(Duration::from_millis(20), rx.recv())
            .await
            .is_err());
        assert_eq!(recorder.info().await.user_info.user_name, "new name");
    }

    #[tokio::test]
    async fn room_checks_recover_from_a_stale_proxy_on_the_next_poll() {
        use crate::traits::RecorderBasicTrait;
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let (mut recorder, _polls) = monitored_room(
            "room",
            true,
            Metadata {
                status_url: Some(server.uri()),
                ..Default::default()
            },
        );
        // Reserve a port without listening, so only the old clients see a refused proxy.
        let proxy = tokio::net::TcpSocket::new_v4().unwrap();
        proxy.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        recorder.client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{}", proxy.local_addr().unwrap())).unwrap())
            .build()
            .unwrap();
        recorder
            .stream_ipv4_preference
            .store(true, Ordering::Relaxed);
        recorder.ipv4_stream_client = Some(recorder.client.clone());

        assert_eq!(recorder.check_live().await, RoomAvailability::Idle);
        assert!(recorder.check_status.read().await.error.is_some());
        assert_eq!(recorder.check_live().await, RoomAvailability::Live);
        assert!(recorder.check_status.read().await.error.is_none());
        assert!(recorder.ipv4_stream_client().is_none());
        recorder.prepare_stream_client().unwrap();
        assert!(recorder.ipv4_stream_client().is_some());

        // A platform error is not evidence of a stale network configuration.
        recorder.extra.fail_status.store(true, Ordering::Relaxed);
        assert_eq!(
            recorder.check_live().await,
            RoomAvailability::PreviouslyLive
        );
        assert!(recorder.ipv4_stream_client().is_some());
    }

    #[tokio::test]
    async fn room_checks_report_failures_keep_cached_metadata_and_recover() {
        let (tx, _rx) = recorder_event_channel(4);
        let metadata = Metadata {
            room: Arc::new(RwLock::new(("latest title".into(), "cover".into(), None))),
            ..Default::default()
        };
        let mut recorder = Recorder::with_extra(
            PlatformType::Twitch,
            "room",
            &Account::default(),
            PathBuf::new(),
            tx,
            Arc::new(AtomicU64::new(10)),
            false,
            metadata.clone(),
        );
        assert!(recorder.check_status.read().await.checked_at.is_none());
        assert_eq!(recorder.check_live().await, RoomAvailability::Live);
        let success = recorder.check_status.read().await.clone();
        assert!(success.checked_at.is_some());
        assert_eq!(success.last_success_at, success.checked_at);
        assert!(success.duration_ms.is_some());
        assert!(!success.checking);
        assert!(success.error.is_none());
        assert_eq!(success.history.len(), 1);

        metadata.fail_status.store(true, Ordering::Relaxed);
        metadata.room.write().await.0 = "unavailable title".into();
        assert_eq!(
            recorder.check_live().await,
            RoomAvailability::PreviouslyLive
        );
        let failed = recorder.check_status.read().await.clone();
        assert!(failed.error.is_some());
        assert!(!failed.checking);
        assert_eq!(failed.last_success_at, success.last_success_at);
        assert_eq!(failed.history.len(), 2);
        assert!(failed.history.back().unwrap().error.is_some());
        assert_eq!(recorder.info().await.room_info.room_title, "latest title");

        metadata.fail_status.store(false, Ordering::Relaxed);
        assert_eq!(recorder.check_live().await, RoomAvailability::Live);
        let recovered = recorder.check_status.read().await.clone();
        assert!(recovered.error.is_none());
        assert_eq!(recovered.last_success_at, recovered.checked_at);
        assert_eq!(recovered.history.len(), 3);
        assert!(recovered.history[1].error.is_some());
        assert!(recovered.history.back().unwrap().error.is_none());
        assert_eq!(
            recorder.info().await.room_info.room_title,
            "unavailable title"
        );
    }
}
