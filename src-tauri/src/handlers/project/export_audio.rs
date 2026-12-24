//! Meter the encoded mix, not the current timeline or cached source waveforms.
use super::{saved_export, web_export_dir, State, TaskRow};
use ffmpeg_utils::{
    decode_local_stereo_timeline, probe_local_media_details, AudioDecodeOptions, AudioRange,
    AudioSink,
};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const SAMPLE_RATE: u32 = 48_000;
const MAX_SECONDS: f64 = 1200.;
const MAX_INTERVALS: usize = 12;
const MIN_QUIET_FRAMES: usize = SAMPLE_RATE as usize / 2;
const QUIET_DBFS: f64 = -50.;
const PEAK_RISK_DBFS: f64 = -1.;
const FULL_SCALE: f64 = 32768.;
const EXPIRED: &str = "Export unavailable or expired; use a successful task from this session.";

pub(crate) async fn review_export_audio(state: &State, task_id: &str) -> Result<Value, String> {
    let id = Uuid::parse_str(task_id).map_err(|_| "Expected an export_project task_id.")?;
    if id.get_version_num() != 4
        || id.get_variant() != uuid::Variant::RFC4122
        || id.to_string() != task_id
    {
        return Err("Expected an export_project task_id.".into());
    }
    let task = state.db.get_task(task_id).await.map_err(|_| EXPIRED)?;
    let root = state.temp_storage.root();
    let (project_id, path) = export_path(root, &task, id)?;
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = SLOTS.acquire().await.map_err(|e| e.to_string())?;
    // Dropping the native futures also interrupts demuxing on malformed files.
    let mut report = tokio::time::timeout(Duration::from_secs(30), measure(root, path))
        .await
        .map_err(|_| "Export audio review timed out.")??;
    report["task_id"] = json!(task_id);
    report["project_id"] = json!(project_id);
    Ok(report)
}

// Only a managed export publishes result together with the success transition.
// Reconstruct its unique name; neither the client nor the row supplies a path.
fn export_path(root: &Path, task: &TaskRow, id: Uuid) -> Result<(i64, PathBuf), String> {
    if task.id != id.to_string() || task.task_type != "export_project" || task.status != "success" {
        return Err("Expected a successful export_project task.".into());
    }
    let metadata: Value = serde_json::from_str(&task.metadata).map_err(|_| EXPIRED)?;
    let project_id = metadata["project_id"]
        .as_i64()
        .filter(|i| *i > 0)
        .ok_or(EXPIRED)?;
    let download = format!("{}/{id}.mp4", web_export_dir(project_id));
    let path = root.join(&download);
    let result = &metadata["result"];
    if result["download"] != download || result["path"] != path.to_str().ok_or(EXPIRED)? {
        return Err(EXPIRED.into());
    }
    Ok((project_id, path))
}

fn open_mp4(root: &Path, path: &Path) -> Result<File, String> {
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(EXPIRED.into());
    }
    saved_export::check_file(root, path).map_err(|_| EXPIRED)?;
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Native libraries reopen by name on Windows. Deny write/delete sharing
        // while they do so, and don't follow a replacement reparse point.
        const FILE_SHARE_READ: u32 = 1;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path).map_err(|_| EXPIRED)?;
    let relative = path.strip_prefix(root).map_err(|_| EXPIRED)?;
    if path.canonicalize().map_err(|_| EXPIRED)?
        != root.canonicalize().map_err(|_| EXPIRED)?.join(relative)
    {
        return Err(EXPIRED.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().map_err(|_| EXPIRED)?;
        let named = path.symlink_metadata().map_err(|_| EXPIRED)?;
        if !opened.is_file()
            || opened.nlink() != 1
            || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
        {
            return Err(EXPIRED.into());
        }
    }
    #[cfg(windows)]
    check_windows_file(&file)?;
    // Local probing supports other containers too. Our MP4 muxer writes ftyp first.
    let mut header = [0; 8];
    file.read_exact(&mut header).map_err(|_| EXPIRED)?;
    if &header[4..] != b"ftyp" {
        return Err(EXPIRED.into());
    }
    file.rewind().map_err(|_| EXPIRED)?;
    Ok(file)
}

#[cfg(windows)]
fn check_windows_file(file: &File) -> Result<(), String> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let metadata = file.metadata().map_err(|_| EXPIRED)?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(EXPIRED.into());
    }
    // std's Windows MetadataExt::number_of_links is nightly-only.
    #[repr(C)]
    #[derive(Default)]
    struct StandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            info: *mut StandardInfo,
            size: u32,
        ) -> i32;
    }
    let mut info = StandardInfo::default();
    // SAFETY: the file owns the live handle; class FileStandardInfo (1)
    // writes one FILE_STANDARD_INFO into the caller-sized buffer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            &mut info,
            std::mem::size_of::<StandardInfo>() as u32,
        )
    };
    if ok == 0 || info.number_of_links != 1 {
        return Err(EXPIRED.into());
    }
    Ok(())
}

async fn measure(root: &Path, path: PathBuf) -> Result<Value, String> {
    let root = root.to_path_buf();
    let mut file = tokio::task::spawn_blocking({
        let path = path.clone();
        move || open_mp4(&root, &path)
    })
    .await
    .map_err(|_| EXPIRED)??;
    // Keep both native opens on the verified file even if the export is
    // removed or renamed between them. On macOS dup shares the file offset.
    #[cfg(unix)]
    let path = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/dev/fd/{}", file.as_raw_fd()))
    };
    let probe = probe_local_media_details(&path).await?;
    let duration = probe.playback_duration();
    if !duration.is_finite()
        || duration <= 0.
        || probe.metadata.width == 0
        || probe.metadata.height == 0
    {
        return Err("Invalid exported video or duration.".into());
    }
    if probe.audio.is_none() {
        return Err("Export has no audio stream.".into());
    }
    file.rewind().map_err(|_| EXPIRED)?;
    let seconds = duration.min(MAX_SECONDS);
    let decoded = decode_local_stereo_timeline(
        &path,
        AudioDecodeOptions {
            sample_rate: SAMPLE_RATE,
        },
        AudioRange {
            start: 0.,
            duration: seconds,
        },
        Meter::new(seconds),
    )
    .await?;
    if !decoded.has_audio || decoded.sink.frames == 0 {
        return Err("No audio samples decoded from export.".into());
    }
    Ok(decoded.sink.report(duration))
}

fn seconds(frames: usize) -> f64 {
    frames as f64 / f64::from(SAMPLE_RATE)
}

fn dbfs(amplitude: f64) -> Option<f64> {
    (amplitude > 0.).then(|| (200. * (amplitude / FULL_SCALE).log10()).round() / 10.)
}

#[derive(Default)]
struct Channel {
    peak: u16,
    peak_frame: usize,
    squares: u64,
    full_scale_samples: usize,
}

impl Channel {
    fn push(&mut self, sample: i16, frame: usize) {
        let magnitude = sample.unsigned_abs();
        self.squares += u64::from(magnitude).pow(2);
        if magnitude > self.peak {
            self.peak = magnitude;
            self.peak_frame = frame;
        }
        if matches!(sample, i16::MIN | i16::MAX) {
            self.full_scale_samples += 1;
        }
    }

    fn report(&self, frames: usize) -> Value {
        let peak = f64::from(self.peak);
        json!({
            "sample_peak_dbfs": dbfs(peak),
            "sample_peak_seconds": (self.peak > 0).then(|| seconds(self.peak_frame)),
            "rms_dbfs": dbfs((self.squares as f64 / frames as f64).sqrt()),
            "peak_risk": peak >= FULL_SCALE * 10f64.powf(PEAK_RISK_DBFS / 20.),
            "full_scale_samples": self.full_scale_samples,
        })
    }
}

struct Meter {
    limit: usize,
    frames: usize,
    left: Channel,
    right: Channel,
    quiet_threshold: u16,
    quiet_frames: usize,
    count: usize,
    intervals: Vec<Value>,
}

impl Meter {
    fn new(seconds: f64) -> Self {
        Self {
            limit: (seconds * f64::from(SAMPLE_RATE)).round() as usize,
            frames: 0,
            left: Channel::default(),
            right: Channel::default(),
            quiet_threshold: (FULL_SCALE * 10f64.powf(QUIET_DBFS / 20.)) as u16,
            quiet_frames: 0,
            count: 0,
            intervals: vec![],
        }
    }

    fn end_quiet(&mut self) {
        if self.quiet_frames >= MIN_QUIET_FRAMES {
            self.count += 1;
            if self.intervals.len() < MAX_INTERVALS {
                self.intervals.push(json!({
                    "start_seconds": seconds(self.frames - self.quiet_frames),
                    "end_seconds": seconds(self.frames),
                }));
            }
        }
        self.quiet_frames = 0;
    }

    fn report(&self, duration: f64) -> Value {
        let mut warnings = Vec::new();
        let stop = if self.frames < self.limit {
            warnings.push("Audio ended early; the unmeasured tail is not classified as silence.");
            "decode_ended_early"
        } else if duration > MAX_SECONDS {
            warnings.push("Only the opening section was measured.");
            "duration_limit"
        } else {
            "duration_reached"
        };
        let (left, right) = (&self.left, &self.right);
        if left.peak.max(right.peak) <= self.quiet_threshold {
            warnings.push("Both channels are near silent throughout the measured range.");
        } else if left.peak <= self.quiet_threshold {
            warnings.push("Left channel is near silent.");
        } else if right.peak <= self.quiet_threshold {
            warnings.push("Right channel is near silent.");
        } else if left.squares.max(right.squares) / 100 >= left.squares.min(right.squares) {
            warnings.push("Channel RMS differs by at least 20 dB; check stereo balance.");
        }
        json!({
            "source": "exported_mp4",
            "sample_rate_hz": SAMPLE_RATE,
            "coverage": {
                "start_seconds": 0, "duration_seconds": duration,
                "analyzed_seconds": seconds(self.frames), "limit_seconds": MAX_SECONDS,
                "complete": stop == "duration_reached", "stop_reason": stop,
            },
            "channels": { "left": left.report(self.frames), "right": right.report(self.frames) },
            "peak_risk_dbfs": PEAK_RISK_DBFS,
            "silence": {
                "threshold_dbfs": QUIET_DBFS, "min_seconds": seconds(MIN_QUIET_FRAMES),
                "count": self.count, "intervals": self.intervals, "truncated": self.count > self.intervals.len(),
            },
            "warnings": warnings,
            "limitations": [
                "Decoded stereo s16 sample peaks and RMS, not true peak or LUFS. Full scale suggests risk, not proof of clipping. Null dBFS means zero.",
                "Quiet intervals require both channels below threshold and include playback gap padding.",
                "Final mix only; cannot isolate effects, judge intent or understand speech."
            ],
        })
    }
}

impl AudioSink for Meter {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let (pairs, tail) = samples.as_chunks::<2>();
        if !tail.is_empty() {
            return Err("Incomplete stereo sample.".into());
        }
        // The decoder may emit an entire AAC frame across the requested end.
        for &[l, r] in pairs.iter().take(self.limit - self.frames) {
            self.left.push(l, self.frames);
            self.right.push(r, self.frames);
            if l.unsigned_abs().max(r.unsigned_abs()) <= self.quiet_threshold {
                self.quiet_frames += 1;
            } else if self.quiet_frames != 0 {
                self.end_quiet();
            }
            self.frames += 1;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.end_quiet();
        Ok(())
    }
}
