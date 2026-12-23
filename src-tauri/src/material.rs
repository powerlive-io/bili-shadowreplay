//! Files that belong to a material (an entry of the `videos` table) and share
//! its file stem: thumbnail, cached subtitles, the danmaku cut
//! from its recording and waveform peaks.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use ffmpeg_utils::{decode_audio_timeline, AudioDecodeOptions, AudioSink};
use recorder::danmu::DanmuEntry;
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

static OUTPUT_OPERATIONS: LazyLock<Arc<RwLock<()>>> = LazyLock::new(|| Arc::new(RwLock::new(())));

/// Acquire before reading the configured output path and keep through the last
/// write. A directory switch must not snapshot a partially published material.
pub(crate) async fn output_operation() -> Arc<OwnedRwLockReadGuard<()>> {
    Arc::new(OUTPUT_OPERATIONS.clone().read_owned().await)
}

pub(crate) async fn output_change() -> OwnedRwLockWriteGuard<()> {
    OUTPUT_OPERATIONS.clone().write_owned().await
}

/// Waveform resolution of [`Peaks`].
pub const PEAKS_PER_SECOND: u32 = 50;
const PEAKS_SAMPLE_RATE: u32 = 8000;
const PEAKS_VERSION: u32 = 2;

pub fn danmu_path(video: &Path) -> PathBuf {
    video.with_extension("danmu.json")
}

/// Check the video and its conventional sidecars before reusing a stem.
/// A dangling link still occupies the name, even if its target is gone.
pub(crate) fn output_name_occupied(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
        || all_sidecar_paths(path).any(|sidecar| sidecar.symlink_metadata().is_ok())
}

pub(crate) fn unused_output_path(path: PathBuf) -> PathBuf {
    if !output_name_occupied(&path) {
        return path;
    }
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("clip");
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("mp4");
    (1..)
        .map(|index| path.with_file_name(format!("{stem}_{index}.{extension}")))
        .find(|candidate| !output_name_occupied(candidate))
        .unwrap_or(path)
}

pub fn peaks_path(video: &Path) -> PathBuf {
    video.with_extension("peaks.json")
}

/// Sidecar files to remove together with the material, including legacy Opus samples.
pub fn sidecar_paths(video: &Path) -> Vec<PathBuf> {
    vec![
        video.with_extension("srt"),
        video.with_extension("wav"),
        video.with_extension("mp3"),
        video.with_extension("opus"),
        danmu_path(video),
        peaks_path(video),
    ]
}

/// Naming and relocation also account for conventional covers and legacy ASS
/// exports. Deletion uses the recorded cover and must not assume ownership.
pub fn all_sidecar_paths(video: &Path) -> impl Iterator<Item = PathBuf> {
    sidecar_paths(video)
        .into_iter()
        .chain([video.with_extension("jpg"), video.with_extension("ass")])
}

/// Stage beside the destination so readers never see a partial sidecar.
/// Only the awaiting caller may publish, while it still holds the output lease.
pub(crate) async fn write_sidecar(path: &Path, content: Vec<u8>) -> io::Result<()> {
    let target = path.to_owned();
    let pending = tokio::task::spawn_blocking(move || {
        let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut pending = match target.symlink_metadata() {
            Ok(meta) if !meta.is_file() || meta.permissions().readonly() => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(meta) => {
                let pending = tempfile::NamedTempFile::new_in(parent)?;
                pending.as_file().set_permissions(meta.permissions())?;
                pending
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Match ordinary file creation, including the process umask.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    tempfile::Builder::new()
                        .permissions(std::fs::Permissions::from_mode(0o666))
                        .tempfile_in(parent)?
                }
                #[cfg(not(unix))]
                tempfile::NamedTempFile::new_in(parent)?
            }
            Err(e) => return Err(e),
        };
        pending.write_all(&content)?;
        pending.as_file().sync_all()?;
        Ok(pending)
    })
    .await
    .map_err(io::Error::other)??;
    pending.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Save danmaku with `ts` in milliseconds from the start of the material.
pub async fn save_danmus(video: &Path, danmus: &[DanmuEntry]) -> Result<(), String> {
    let path = danmu_path(video);
    let content = serde_json::to_vec(danmus).map_err(|e| e.to_string())?;
    write_sidecar(&path, content)
        .await
        .map_err(|e| format!("写入素材弹幕失败: {} ({e})", path.display()))
}

/// Danmaku saved with the material; empty when it has none.
pub async fn load_danmus(video: &Path) -> Vec<DanmuEntry> {
    let path = danmu_path(video);
    let Ok(content) = tokio::fs::read(&path).await else {
        return Vec::new();
    };
    serde_json::from_slice(&content).unwrap_or_else(|e| {
        log::warn!("Invalid material danmaku {}: {e}", path.display());
        Vec::new()
    })
}

/// Peak amplitude (0-255) of each 1/[`PEAKS_PER_SECOND`] s of audio.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Peaks {
    pub version: u32,
    pub rate: u32,
    pub peaks: Vec<u8>,
}

/// Waveform peaks of the material, computed once and cached next to it.
pub async fn peaks(video: &Path) -> Result<Peaks, String> {
    let cache = peaks_path(video);
    if let Ok(content) = tokio::fs::read(&cache).await {
        if let Ok(peaks) = serde_json::from_slice::<Peaks>(&content) {
            if peaks.version == PEAKS_VERSION && peaks.rate == PEAKS_PER_SECOND {
                return Ok(peaks);
            }
        }
    }
    let peaks = compute_peaks(video).await?;
    if let Ok(content) = serde_json::to_vec(&peaks) {
        if let Err(e) = write_sidecar(&cache, content).await {
            log::warn!("Failed to cache waveform peaks {}: {e}", cache.display());
        }
    }
    Ok(peaks)
}

#[derive(Default)]
struct PeakSink {
    peaks: Vec<u8>,
    current: u16,
    samples: usize,
}

impl PeakSink {
    fn flush_window(&mut self) {
        self.peaks
            .push((u32::from(self.current) * 255 / 32768) as u8);
        self.current = 0;
        self.samples = 0;
    }
}

impl AudioSink for PeakSink {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let window = (PEAKS_SAMPLE_RATE / PEAKS_PER_SECOND) as usize;
        for &sample in samples {
            self.current = self.current.max(sample.unsigned_abs());
            self.samples += 1;
            if self.samples == window {
                self.flush_window();
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        if self.samples > 0 {
            self.flush_window();
        }
        Ok(())
    }
}

async fn compute_peaks(video: &Path) -> Result<Peaks, String> {
    let decoded = decode_audio_timeline(
        video,
        AudioDecodeOptions {
            sample_rate: PEAKS_SAMPLE_RATE,
        },
        None,
        PeakSink::default(),
    )
    .await?;
    Ok(Peaks {
        version: PEAKS_VERSION,
        rate: PEAKS_PER_SECOND,
        peaks: decoded.sink.peaks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg_utils::ffmpeg_command;

    #[test]
    fn material_names_skip_existing_videos_and_orphan_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let requested = root.join("直播.01.mp4");
        for name in ["直播.01.tmp.mp4", "直播.01.json", "直播.02.srt"] {
            std::fs::write(root.join(name), b"unrelated").unwrap();
        }
        assert_eq!(unused_output_path(requested.clone()), requested);
        for name in [
            "直播.01.jpg",
            "直播.01_1.srt",
            "直播.01_2.peaks.json",
            "直播.01_3.danmu.json",
            "直播.01_4.wav",
            "直播.01_5.mp3",
            "直播.01_6.opus",
            "直播.01_7.ass",
            "直播.01_8.mp4",
        ] {
            std::fs::write(root.join(name), b"keep").unwrap();
        }
        assert_eq!(unused_output_path(requested), root.join("直播.01_9.mp4"));
    }

    #[cfg(unix)]
    #[test]
    fn dangling_cover_link_still_occupies_the_material_name() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clip.mp4");
        std::os::unix::fs::symlink("missing.jpg", path.with_extension("jpg")).unwrap();
        assert_eq!(
            unused_output_path(path),
            directory.path().join("clip_1.mp4")
        );
    }

    #[tokio::test]
    async fn native_peaks_keep_full_scale_partial_windows_and_cached_results() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("peaks.wav");
        let mut writer = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 1,
                sample_rate: PEAKS_SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in std::iter::repeat_n(i16::MIN, 160)
            .chain(std::iter::repeat_n(16_384, 160))
            .chain(std::iter::repeat_n(8_192, 7))
        {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let range = ffmpeg_utils::decode_local_audio_timeline(
            &source,
            AudioDecodeOptions {
                sample_rate: PEAKS_SAMPLE_RATE,
            },
            ffmpeg_utils::AudioRange {
                start: 0.02,
                duration: 0.02,
            },
            PeakSink::default(),
        )
        .await
        .unwrap();
        assert_eq!(range.sink.peaks, [127]);
        assert!(!peaks_path(&source).exists());
        std::fs::write(peaks_path(&source), "stale").unwrap();
        let previous = std::fs::File::open(peaks_path(&source)).unwrap();
        let computed = peaks(&source).await.unwrap();
        assert_eq!(io::read_to_string(previous).unwrap(), "stale");
        assert_eq!(computed.rate, 50);
        assert_eq!(computed.peaks, [255, 127, 63]);
        assert!(peaks_path(&source).is_file());
        std::fs::remove_file(&source).unwrap();
        assert_eq!(peaks(&source).await.unwrap().peaks, computed.peaks);
    }

    #[tokio::test]
    async fn native_peaks_without_an_audio_track_are_empty() {
        let silent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        assert!(compute_peaks(&silent).await.unwrap().peaks.is_empty());
    }

    async fn run_ffmpeg(args: &[&str], output: &Path) {
        let result = ffmpeg_command()
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(args)
            .arg("-y")
            .arg(output)
            .output()
            .await
            .unwrap();
        assert!(result.status.success());
    }

    #[tokio::test]
    #[ignore = "requires FFmpeg"]
    async fn ffmpeg_peaks_are_cached_and_silent_videos_are_flat() {
        let directory = tempfile::tempdir().unwrap();
        let tone = directory.path().join("tone.mp4");
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=10:d=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
                "-shortest",
            ],
            &tone,
        )
        .await;
        let first = peaks(&tone).await.unwrap();
        assert!(
            (first.peaks.len() as i64 - 100).abs() <= 3,
            "{}",
            first.peaks.len()
        );
        assert!(first.peaks[50] > 0);
        assert!(peaks_path(&tone).exists());
        assert_eq!(peaks(&tone).await.unwrap().peaks, first.peaks);

        let silent = directory.path().join("silent.mp4");
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=10:d=1",
                "-c:v",
                "libx264",
            ],
            &silent,
        )
        .await;
        assert!(peaks(&silent).await.unwrap().peaks.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sidecar_replacement_preserves_modes_and_leaves_links_alone() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        let path = danmu_path(&video);
        let other = directory.path().join("other.json");
        std::fs::write(&other, "untouched").unwrap();
        symlink(&other, &path).unwrap();
        assert!(save_danmus(&video, &[]).await.is_err());
        assert!(path.is_symlink());
        assert_eq!(std::fs::read(&other).unwrap(), b"untouched");

        std::fs::remove_file(&path).unwrap();
        save_danmus(&video, &[]).await.unwrap();
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), mode(&other));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).unwrap();
        save_danmus(&video, &[]).await.unwrap();
        assert_eq!(mode(&path), 0o660);
    }

    #[tokio::test]
    async fn blocked_sidecars_fail_danmaku_saves_but_not_waveform_computation() {
        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        let silent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        std::fs::copy(silent, &video).unwrap();
        std::fs::create_dir(danmu_path(&video)).unwrap();
        std::fs::create_dir(peaks_path(&video)).unwrap();

        let error = save_danmus(&video, &[]).await.unwrap_err();
        assert!(error.contains("clip.danmu.json"));
        assert!(peaks(&video).await.unwrap().peaks.is_empty());
        assert!(danmu_path(&video).is_dir());
        assert!(peaks_path(&video).is_dir());
        assert_eq!(directory.path().read_dir().unwrap().count(), 3);
    }

    #[tokio::test]
    async fn danmaku_round_trips_and_missing_files_are_empty() {
        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        assert!(load_danmus(&video).await.is_empty());
        let danmus = vec![DanmuEntry {
            ts: 1500,
            event_type: "danmu".into(),
            content: "hi".into(),
            emoji_content: None,
            user_name: Some("user".into()),
            price: None,
            sc_duration: None,
        }];
        save_danmus(&video, &danmus).await.unwrap();
        assert_eq!(danmu_path(&video), directory.path().join("clip.danmu.json"));
        let loaded = load_danmus(&video).await;
        assert_eq!(loaded.len(), 1);
        assert_eq!((loaded[0].ts, loaded[0].content.as_str()), (1500, "hi"));

        let previous = std::fs::File::open(danmu_path(&video)).unwrap();
        save_danmus(&video, &[]).await.unwrap();
        assert_eq!(std::fs::read(danmu_path(&video)).unwrap(), b"[]");
        assert_eq!(
            io::read_to_string(previous).unwrap(),
            serde_json::to_string(&danmus).unwrap()
        );
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    }
}
