//! A real, seekable material for projects with no recorded footage.

use std::path::Path;
use std::sync::Arc;

use ffmpeg_utils::{
    ColorSource, FilterGraphPlan, FrameRatePolicy, GraphInput, GraphOutput, MediaInput, MediaKind,
    MediaOutput, MediaPlan, MediaResourceLease, StreamMode, StreamRoute, StreamSelector,
    StreamSource, VideoEncodeOptions,
};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::{output_dir, saved_export, Database, State, VideoRow};
use crate::{handlers::utils::write_new_asset, material};

pub(crate) const FPS: u32 = 30;
const PREFIX: &str = "bsr-canvas-v1-";
const SECONDS: u32 = 60;
const MAX_BYTES: u64 = 4 << 20;
static GENERATION: Mutex<()> = Mutex::const_new(());

/// Editorial hint only. Reusing a file still requires `reusable`'s integrity checks.
pub(super) fn is_backing(video: &VideoRow) -> bool {
    video.platform == "clip"
        && video.live_id.is_empty()
        && video.source.is_empty()
        && video.file.starts_with(PREFIX)
        && video.file.ends_with(".mp4")
}

struct Canvas {
    width: u32,
    height: u32,
    color: String,
}

impl Canvas {
    fn new(width: u32, height: u32, [r, g, b]: [u8; 3]) -> Result<Self, String> {
        if !matches!((width, height), (1920, 1080) | (1080, 1920) | (1080, 1080)) {
            return Err("不支持的图文画布尺寸".into());
        }
        Ok(Self {
            width,
            height,
            color: format!("{r:02X}{g:02X}{b:02X}"),
        })
    }

    // Keep the logical canvas in the key. Scaling a flat color from one third
    // size loses no detail; text and graphics are composited at export size.
    fn prefix(&self) -> String {
        format!("{PREFIX}{}x{}-{}-", self.width, self.height, self.color)
    }

    async fn generate(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
        // The native muxer replaces its target. Give it a private workspace,
        // never a path in the library, and pin it through worker cancellation.
        let workspace = Arc::new(tempfile::tempdir().map_err(|e| e.to_string())?);
        let path = workspace.path().join("canvas.mp4");
        let mut input = MediaInput::generated_video(ColorSource {
            color: format!("0x{}", self.color),
            width: self.width / 3,
            height: self.height / 3,
            frame_rate_num: FPS,
            frame_rate_den: 1,
        });
        input.duration = Some(f64::from(SECONDS));
        let mut output = MediaOutput::file(&path);
        output.faststart = true;
        let video = VideoEncodeOptions {
            encoder: "libx264".into(),
            frame_rate: FrameRatePolicy::Constant { num: FPS, den: 1 },
            gop: Some(FPS),
            threads: Some(2),
            options: [("preset".into(), "ultrafast".into())].into(),
            ..Default::default()
        };
        let plan = MediaPlan {
            inputs: vec![input],
            outputs: vec![output],
            filter_graph: Some(FilterGraphPlan {
                spec: "[0:v]format=yuv420p[v]".into(),
                inputs: vec![GraphInput {
                    input: 0,
                    selector: StreamSelector::FirstVideo,
                    label: "0:v".into(),
                    required: true,
                }],
                outputs: vec![GraphOutput {
                    label: "v".into(),
                    kind: MediaKind::Video,
                }],
            }),
            routes: vec![StreamRoute {
                source: StreamSource::Filter { label: "v".into() },
                output: 0,
                required: true,
                mode: StreamMode::Video(video),
            }],
            resources: vec![MediaResourceLease::new(workspace.clone())],
            ..Default::default()
        };
        let job = ffmpeg_utils::execute_media_plan(plan, None)
            .await
            .map_err(|e| format!("生成图文底片失败: {e}"))?;
        if job.video_frames != u64::from(FPS * SECONDS) || job.audio_samples != 0 {
            return Err("图文底片帧数或音轨异常".into());
        }
        let cover = ffmpeg_utils::extract_jpeg(&path, 0.0, None).await?;
        let bytes = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
            return Err("图文底片文件大小异常".into());
        }
        Ok((bytes, cover))
    }
}

// The nonce keeps even a missing old row's stem reserved for that row. The
// digest binds the bytes to the requested canvas, not to an editable title.
fn digest(prefix: &str, bytes: &[u8]) -> String {
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(prefix)
            .chain_update(bytes)
            .finalize()
    )
}

async fn reusable(output: &Path, prefix: &str, video: &VideoRow) -> bool {
    let Some((nonce, hash)) = video
        .file
        .strip_prefix(prefix)
        .and_then(|tail| tail.strip_suffix(".mp4"))
        .and_then(|tail| tail.split_once('-'))
    else {
        return false;
    };
    if nonce.len() != 16
        || hash.len() != 64
        || !nonce
            .bytes()
            .chain(hash.bytes())
            .all(|b| b.is_ascii_hexdigit())
        || video.cover != format!("{prefix}{nonce}-{hash}.jpg")
        || video.duration != f64::from(SECONDS)
        || video.length != i64::from(SECONDS)
        || !(1..=MAX_BYTES as i64).contains(&video.size)
        || !video.live_id.is_empty()
        || !video.source.is_empty()
        || video.danmu_embedded
    {
        return false;
    }
    // Both names have now matched a single ASCII filename, never a subpath.
    let path = output.join(&video.file);
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if !meta.is_file()
        || meta.len() != video.size as u64
        || saved_export::local_path(output, &video.cover).is_err()
        || path.with_extension("srt").symlink_metadata().is_ok()
        || material::danmu_path(&path).symlink_metadata().is_ok()
    {
        return false;
    }
    // Do not pass replaced files to a decoder or let another project's
    // imported subtitles/danmaku become part of a new blank project.
    use tokio::io::AsyncReadExt;
    let Ok(file) = tokio::fs::File::open(path).await else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !file.metadata().await.is_ok_and(|opened| {
            opened.nlink() == 1 && opened.dev() == meta.dev() && opened.ino() == meta.ino()
        }) {
            return false;
        }
    }
    let mut bytes = Vec::new();
    file.take(video.size as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .is_ok()
        && bytes.len() as i64 == video.size
        && digest(prefix, &bytes) == hash
}

async fn publish(
    db: &Database,
    output: &Path,
    canvas: &Canvas,
    bytes: &[u8],
    cover: &[u8],
) -> Result<VideoRow, String> {
    let prefix = canvas.prefix();
    let stem = format!(
        "{prefix}{:016x}-{}",
        rand::random::<u64>(),
        digest(&prefix, bytes)
    );
    let file = format!("{stem}.mp4");
    let thumbnail = format!("{stem}.jpg");
    let path = output.join(&file);
    if material::output_name_occupied(&path) {
        return Err("图文底片文件名冲突".into());
    }
    // Both writes are create_new. Only our own successful reservations are
    // rolled back on a collision, partial write or failed database insert.
    let movie = write_new_asset(&path, bytes).await?;
    let image = write_new_asset(&output.join(&thumbnail), cover).await?;
    let row = db
        .add_video(&VideoRow {
            id: 0,
            platform: "clip".into(),
            room_id: String::new(),
            file,
            cover: thumbnail,
            title: format!("图文底片 · #{}", canvas.color),
            length: i64::from(SECONDS),
            duration: f64::from(SECONDS),
            size: bytes.len() as i64,
            status: 1,
            created_at: chrono::Utc::now().to_rfc3339(),
            note: String::new(),
            desc: String::new(),
            tags: String::new(),
            area: 0,
            bvid: String::new(),
            live_id: String::new(),
            source: String::new(),
            danmu_embedded: false,
        })
        .await?;
    movie.keep();
    image.keep();
    Ok(row)
}

pub(crate) async fn backing(
    state: &State,
    width: u32,
    height: u32,
    rgb: [u8; 3],
) -> Result<VideoRow, String> {
    let canvas = Canvas::new(width, height, rgb)?;
    let serial = GENERATION.lock().await;
    let operation = material::output_operation().await;
    let output = output_dir(state).await;
    if output.as_os_str().is_empty() {
        return Err("未配置素材目录".into());
    }
    let db = state.db.clone();
    let prefix = canvas.prefix();
    for video in db.get_videos("clip", "").await? {
        if reusable(&output, &prefix, &video).await {
            return Ok(video);
        }
    }
    tokio::fs::create_dir_all(&output)
        .await
        .map_err(|e| e.to_string())?;
    let (bytes, cover) = canvas.generate().await?;
    // Like video import, finish publication even if the caller disappears
    // while SQLite acknowledges a committed insert. Hold both locks through it.
    tokio::spawn(async move {
        let _guards = (serial, operation);
        publish(&db, &output, &canvas, &bytes, &cover).await
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const RGB: [u8; 3] = [0x12, 0x34, 0x56];

    #[test]
    fn only_project_canvases_are_accepted() {
        for (w, h) in [(1920, 1080), (1080, 1920), (1080, 1080)] {
            let canvas = Canvas::new(w, h, RGB).unwrap();
            assert_eq!(canvas.prefix(), format!("bsr-canvas-v1-{w}x{h}-123456-"));
        }
        for (w, h) in [(0, 0), (640, 360), (1920, 1920), (1080, u32::MAX)] {
            assert!(Canvas::new(w, h, RGB).is_err());
        }
    }

    #[tokio::test]
    async fn native_fixture_has_no_audio_and_seeks_through_the_last_frame() {
        let dir = tempfile::tempdir().unwrap();
        let (mp4, jpeg) = Canvas::new(1080, 1920, RGB)
            .unwrap()
            .generate()
            .await
            .unwrap();
        let path = dir.path().join("fixture.mp4");
        fs::write(&path, mp4).unwrap();
        let probe = ffmpeg_utils::probe_local_media_details(&path)
            .await
            .unwrap();
        assert_eq!(probe.display_dimensions, (360, 640));
        assert_eq!(probe.metadata.video_codec, "h264");
        assert!(probe.audio.is_none());
        assert_eq!(probe.metadata.fps, 30.0);
        assert_eq!(probe.video_average_fps, 30.0);
        assert_eq!(probe.video_start_time, Some(0.0));
        assert!((probe.metadata.duration - 60.0).abs() < 1e-6);
        let frames = ffmpeg_utils::extract_local_jpeg_previews(
            &path,
            &[0.0, 1.0 / 30.0, 30.0, 1799.0 / 30.0],
            Some(3),
            320,
        )
        .await
        .unwrap();
        assert_eq!(frames.len(), 4);
        assert!(frames.iter().all(|frame| frame.starts_with(&[0xff, 0xd8])));

        let jpg = dir.path().join("cover.jpg");
        let png = dir.path().join("cover.png");
        fs::write(&jpg, jpeg).unwrap();
        ffmpeg_utils::normalize_image_to_png(&jpg, &png)
            .await
            .unwrap();
        let image = resvg::tiny_skia::Pixmap::decode_png(&fs::read(png).unwrap()).unwrap();
        for pixel in image.pixels() {
            for (actual, expected) in [pixel.red(), pixel.green(), pixel.blue()]
                .into_iter()
                .zip(RGB)
            {
                assert!(actual.abs_diff(expected) <= 8, "{pixel:?}");
            }
        }
    }

    #[tokio::test]
    async fn failed_insert_rolls_back_only_the_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("bsr-canvas-v1-1080x1080-123456.mp4");
        fs::write(&other, b"unrelated").unwrap();
        // No schema: the insert fails after both files have been reserved.
        let db = Database::new(
            sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap(),
            crate::database::credentials::CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        );
        let canvas = Canvas::new(1080, 1080, RGB).unwrap();
        let err = publish(&db, dir.path(), &canvas, b"movie", b"cover")
            .await
            .unwrap_err();
        assert!(err.contains("videos"), "{err}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn concurrent_requests_reuse_intact_materials_but_never_repair_over_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(dir.path()).await;
        let request = || backing(&state, 1920, 1080, RGB);
        let (first, second) = tokio::join!(request(), request());
        let row = first.unwrap();
        assert_eq!(second.unwrap().id, row.id);
        assert_eq!(state.db.get_all_videos().await.unwrap().len(), 1);
        assert_eq!(row.title, "图文底片 · #123456");
        assert_eq!((row.length, row.duration), (60, 60.0));
        let output = output_dir(&state).await;
        let path = output.join(&row.file);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len() as i64, row.size);
        assert!(output.join(&row.cover).is_file());
        let profile = recorder::platforms::bilibili::profile::Profile {
            title: "renamed".into(),
            ..Default::default()
        };
        state
            .db
            .mark_video_posted(row.id, "BVtest", Some(&profile))
            .await
            .unwrap();
        assert_eq!(request().await.unwrap().title, "renamed");

        let matches = |w, h, color| Canvas::new(w, h, color).unwrap().prefix();
        assert!(!reusable(&output, &matches(1080, 1920, RGB), &row).await);
        assert!(!reusable(&output, &matches(1920, 1080, [0; 3]), &row).await);
        let prefix = matches(1920, 1080, RGB);
        let mut unsafe_row = row.clone();
        unsafe_row.cover = "../other.jpg".into();
        assert!(!reusable(&output, &prefix, &unsafe_row).await);
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.mp4");
            fs::rename(&path, &outside).unwrap();
            std::os::unix::fs::symlink(&outside, &path).unwrap();
            assert!(!reusable(&output, &prefix, &row).await);
            fs::remove_file(&path).unwrap();
            fs::rename(outside, &path).unwrap();
        }
        let replacement = vec![0; bytes.len()];
        fs::write(&path, &replacement).unwrap();
        let fresh = request().await.unwrap();
        assert_ne!(fresh.id, row.id);
        assert_ne!(fresh.file, row.file);
        assert_eq!(fs::read(&path).unwrap(), replacement);
        assert_eq!(request().await.unwrap().id, fresh.id);

        // A migrated material keeps its identity, not its absolute location.
        let new_output = dir.path().join("moved");
        {
            let _change = material::output_change().await;
            fs::rename(&output, &new_output).unwrap();
            state.config.write().await.output = new_output.to_str().unwrap().into();
        }
        assert_eq!(request().await.unwrap().id, fresh.id);
        assert!(!output.exists());
    }
}
