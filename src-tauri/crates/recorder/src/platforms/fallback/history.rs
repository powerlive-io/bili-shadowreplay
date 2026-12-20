use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::errors::RecorderError;
use crate::startup::RecordingTrace;

pub(crate) const EARLY_DISCONNECT: Duration = Duration::from_secs(10);
pub(crate) const CDN_COOLDOWN: Duration = Duration::from_secs(60);

/// Room-local state shared by the recording loop and its active media pull.
/// The platform supplies a stable route key, never a signed URL or list index.
#[derive(Clone, Default)]
pub struct SourceHistory(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    session: String,
    selected: Option<Selected>,
    deferred: HashMap<String, Instant>,
}

struct Selected {
    key: String,
    host: String,
    // Some HLS policies open several mirrors inside the media stage.
    // Time spent rejecting earlier mirrors does not count toward stability.
    opened: Option<Instant>,
}

impl SourceHistory {
    pub(crate) fn reset(&self) {
        *self.0.lock().unwrap() = State::default();
    }

    /// Also catch a new broadcast when polling missed the offline transition.
    /// Platforms with synthetic per-poll IDs rely on reset_live instead.
    pub(crate) fn begin(&self, session: &str) {
        let mut state = self.0.lock().unwrap();
        if state.session != session {
            *state = State {
                session: session.into(),
                ..Default::default()
            };
        }
    }

    pub(crate) fn select(&self, key: String, url: &str, opened: Option<Instant>) {
        let host = url::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into());
        self.0.lock().unwrap().selected = Some(Selected { key, host, opened });
    }

    pub(crate) fn clear_selected(&self) {
        self.0.lock().unwrap().selected = None;
    }

    pub(crate) fn defer(&self, key: String, now: Instant) {
        let mut state = self.0.lock().unwrap();
        state.deferred.retain(|_, until| *until > now);
        state.deferred.insert(key, now + CDN_COOLDOWN);
    }

    pub(crate) fn cooldown(&self, key: &str) -> Option<Instant> {
        self.0
            .lock()
            .unwrap()
            .deferred
            .get(key)
            .copied()
            .filter(|until| *until > Instant::now())
    }

    /// Stable order among healthy lines; retry cooling lines oldest first.
    pub(crate) fn prioritize<T>(&self, lines: &mut [T], key: impl Fn(&T) -> String, now: Instant) {
        let mut state = self.0.lock().unwrap();
        state.deferred.retain(|_, until| *until > now);
        if !state.deferred.is_empty() {
            lines.sort_by_cached_key(|line| state.deferred.get(&key(line)).copied());
        }
    }

    pub(crate) fn finish(
        &self,
        trace: &RecordingTrace,
        protocol: &str,
        elapsed: Duration,
        result: &Result<(), RecorderError>,
    ) {
        let selected = self.0.lock().unwrap().selected.take();
        let Some(Selected { key, host, opened }) = selected else {
            return;
        };
        let elapsed = opened.map_or(elapsed, |start| start.elapsed());
        let stage = match result {
            Err(RecorderError::FfmpegError(message)) if protocol == "flv" => {
                ffmpeg_utils::recording_input_failure_stage(message)
            }
            Err(RecorderError::HlsSegmentDownloadFailed) => Some("segment"),
            Err(
                RecorderError::ClientError(_)
                | RecorderError::InvalidResponseStatus { .. }
                | RecorderError::M3u8ParseFailed { .. }
                | RecorderError::UpdateTimeout,
            ) if protocol == "hls" => Some("playlist"),
            // FFmpeg reports a cleanly closed live input as successful EOF.
            Ok(()) if protocol == "flv" && elapsed < EARLY_DISCONNECT => Some("early_eof"),
            _ => None,
        };
        let Some(stage) = stage else { return };
        let defer = elapsed < EARLY_DISCONNECT;
        log::warn!(
            "{trace} Source ended: stage={stage} protocol={protocol} host={host} duration_ms={} deprioritized={defer}",
            elapsed.as_millis()
        );
        if defer {
            self.defer(key, Instant::now());
        }
    }
}
