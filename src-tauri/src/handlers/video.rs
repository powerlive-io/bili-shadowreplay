use crate::database::task::TaskRow;
use crate::database::upload::UploadRow;
use crate::database::video::VideoRow;
use crate::ffmpeg;
use crate::ffmpeg::runner::TempArtifact;
use crate::handlers::utils::{decode_cover, output_disk_info};
use crate::progress::progress_reporter::{ProgressReporter, ProgressReporterTrait};
use crate::recorder_manager::{ClipRangeParams, DanmuCache};
use crate::subtitle_generator::{
    powerlive::{PowerLiveOptions, PowerLiveOverrides},
    GenerateResult, SubtitleGeneratorType,
};
use crate::webhook::events;
use base64::Engine;
use chrono::{Local, Utc};
use recorder::danmu::DanmuEntry;
use recorder::platforms::bilibili;
use recorder::platforms::bilibili::profile::{Profile, UploadTarget};
use serde_json::json;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::state::State;
use crate::state_type;

/// Reserve the output suffix and choose how to write it from the same decision.
#[derive(Debug, PartialEq, Eq)]
enum VideoImport<'a> {
    Copy(&'a str),
    ConvertFlv,
    StageAndConvertFlv,
}

impl<'a> VideoImport<'a> {
    fn for_source(source: &'a Path) -> Self {
        let extension = source.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
        if !extension.eq_ignore_ascii_case("flv") {
            return Self::Copy(extension);
        }

        // Only FLV conversion needs staging. Drive letters are not network schemes.
        let path = source.to_string_lossy();
        let protocols = [
            "ftp://", "sftp://", "ftps://", "http://", "https://", "smb://", "cifs://", "nfs://",
            "afp://", "ssh://", "scp://",
        ];
        if path.starts_with("\\\\")
            || protocols.iter().any(|prefix| {
                path.get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            })
        {
            Self::StageAndConvertFlv
        } else {
            Self::ConvertFlv
        }
    }

    fn extension(&self) -> &str {
        match self {
            Self::Copy(extension) => extension,
            Self::ConvertFlv | Self::StageAndConvertFlv => "mp4",
        }
    }
}

enum ImportCopy {
    Direct,
    NetworkStage,
}

// Only reads from a network source are retried. A successful read starts a
// fresh retry budget for the next chunk; never replay a partially written chunk.
async fn read_network_chunk(
    source: &mut (impl tokio::io::AsyncRead + Unpin),
    buffer: &mut [u8],
    reporter: &impl ProgressReporterTrait,
) -> Result<usize, String> {
    const MAX_ATTEMPTS: u32 = 3;
    let mut attempt = 0;
    loop {
        let error = match source.read(buffer).await {
            Ok(n) => return Ok(n),
            Err(error) => error,
        };
        attempt += 1;
        log::warn!("网络读取错误 (尝试 {attempt}/{MAX_ATTEMPTS}): {error}");
        if attempt == MAX_ATTEMPTS {
            return Err(format!("网络文件读取失败，已重试{MAX_ATTEMPTS}次: {error}"));
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
        reporter
            .update(&format!(
                "网络连接中断，正在重试... ({attempt}/{MAX_ATTEMPTS})"
            ))
            .await;
    }
}

async fn copy_file_with_progress(
    source: &Path,
    mut dest_file: File,
    mode: ImportCopy,
    reporter: &impl ProgressReporterTrait,
) -> Result<(), String> {
    let (source_label, dest_label) = match mode {
        ImportCopy::Direct => ("源文件", "文件"),
        ImportCopy::NetworkStage => ("网络源文件", "临时文件"),
    };
    let mut source_file = File::open(source)
        .await
        .map_err(|e| format!("无法打开{source_label}: {e}"))?;
    let total_size = source_file
        .metadata()
        .await
        .map_err(|e| format!("无法获取文件大小: {e}"))?
        .len();
    let mut copied = 0u64;

    let mut buffer = vec![0u8; 64 * 1024];
    let mut last_reported_percent = 0;

    loop {
        let bytes_read = match mode {
            ImportCopy::Direct => source_file
                .read(&mut buffer)
                .await
                .map_err(|e| format!("读取文件失败: {e}"))?,
            ImportCopy::NetworkStage => {
                read_network_chunk(&mut source_file, &mut buffer, reporter).await?
            }
        };
        if bytes_read == 0 {
            break;
        }

        dest_file
            .write_all(&buffer[..bytes_read])
            .await
            .map_err(|e| format!("写入{dest_label}失败: {e}"))?;
        copied += bytes_read as u64;

        // 计算进度百分比，只在变化时更新
        let percent = if total_size > 0 {
            ((copied as f64 / total_size as f64) * 100.0) as u32
        } else {
            0
        };

        if percent != last_reported_percent {
            let message = match mode {
                ImportCopy::Direct => format!("正在复制视频文件... {percent}%"),
                ImportCopy::NetworkStage => format!(
                    "正在从网络复制文件... {percent}% ({:.1}MB/{:.1}MB)",
                    copied as f64 / (1024.0 * 1024.0),
                    total_size as f64 / (1024.0 * 1024.0)
                ),
            };
            reporter.update(&message).await;
            last_reported_percent = percent;
        }
    }

    dest_file
        .flush()
        .await
        .map_err(|e| format!("刷新{dest_label}缓冲区失败: {e}"))?;
    if matches!(mode, ImportCopy::NetworkStage) {
        reporter.update("网络文件复制完成").await;
    }
    Ok(())
}

// 智能边拷贝边转换函数（针对网络文件优化）
async fn copy_and_convert_with_progress(
    source: &Path,
    dest: &Path,
    reserved: File,
    mode: VideoImport<'_>,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    if matches!(mode, VideoImport::Copy(_)) {
        return copy_file_with_progress(source, reserved, ImportCopy::Direct, reporter).await;
    }
    reporter.update("准备转换视频格式 (FLV → MP4)...").await;
    // The converter publishes by path, not through the reserved handle.
    drop(reserved);

    if matches!(mode, VideoImport::StageAndConvertFlv) {
        // 网络文件：先复制到本地临时位置，再转换
        reporter
            .update("检测到网络文件，使用先复制后转换策略...")
            .await;
        copy_then_convert_strategy(source, dest, reporter).await
    } else {
        // 本地文件：直接转换（更高效）
        reporter.update("检测到本地文件，使用直接转换策略...").await;
        ffmpeg::convert_video_format(source, dest, reporter).await
    }
}

fn network_copy_target(source: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let extension = source.extension().and_then(|e| e.to_str()).unwrap_or("tmp");
    tempfile::Builder::new()
        .prefix("temp_video_")
        .suffix(&format!(".{extension}"))
        .tempfile()
}

// 网络文件处理策略：先复制到本地临时位置，再转换
async fn copy_then_convert_strategy(
    source: &Path,
    dest: &Path,
    reporter: &ProgressReporter,
) -> Result<(), String> {
    let (file, temp_path) = network_copy_target(source)
        .map_err(|e| format!("无法创建本地临时文件: {e}"))?
        .into_parts();

    // 第一步：将网络文件复制到本地临时位置（使用优化的缓冲区）
    reporter
        .update("第1步：从网络复制文件到本地临时位置...")
        .await;
    copy_file_with_progress(
        source,
        File::from_std(file),
        ImportCopy::NetworkStage,
        reporter,
    )
    .await?;

    // 第二步：从本地临时文件转换到目标位置
    reporter.update("第2步：从临时文件转换到目标格式...").await;
    ffmpeg::convert_video_format(&temp_path, dest, reporter).await
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Messages(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    #[async_trait::async_trait]
    impl ProgressReporterTrait for Messages {
        async fn update(&self, content: &str) {
            self.0.lock().unwrap().push(content.to_owned());
        }
        async fn finish(&self, _: bool, _: &str) {}
    }

    #[test]
    fn video_import_route_and_extension_agree() {
        use VideoImport::*;
        for (path, mode, extension) in [
            ("recording", Copy("mp4"), "mp4"),
            ("clip.FLV.mp4", Copy("mp4"), "mp4"),
            (r"\\server\share\clip.MKV", Copy("MKV"), "MKV"),
            ("https://example.test/clip.webm", Copy("webm"), "webm"),
            ("录播/片段.FlV", ConvertFlv, "mp4"),
            (r"C:\videos\clip.flv", ConvertFlv, "mp4"),
            ("D:/clip.flv", ConvertFlv, "mp4"),
            ("file:///clip.flv", ConvertFlv, "mp4"),
            (r"\\server\share\clip.FLV", StageAndConvertFlv, "mp4"),
            ("SmB://server/clip.flv", StageAndConvertFlv, "mp4"),
        ] {
            let actual = VideoImport::for_source(Path::new(path));
            assert_eq!(actual, mode, "{path}");
            assert_eq!(actual.extension(), extension, "{path}");
        }
    }

    #[test]
    fn import_filename_limits_the_title_to_fifty_characters() {
        let title = format!("{}🎬/ignored.mp4", "录".repeat(48));
        assert_eq!(sanitize_filename(&title), format!("{}🎬_", "录".repeat(48)));
        assert_eq!(sanitize_filename("a:b?c.mp4"), "a_b_c.mp4");
    }

    #[tokio::test]
    async fn same_second_imports_reserve_distinct_videos_and_covers_before_copying() {
        let dir = tempfile::tempdir().unwrap();
        let timestamp = "20260401_123456";
        let mp4 = VideoImport::for_source(Path::new("first.mp4"));
        let flv = VideoImport::for_source(Path::new("second.FLV"));
        let first = reserve_import(dir.path(), "same/title", timestamp, &mp4).unwrap();
        let second = reserve_import(dir.path(), "same_title", timestamp, &flv).unwrap();
        assert_ne!(first.path, second.path);
        for target in [&first.path, &second.path] {
            assert_eq!(target.extension().unwrap(), "mp4");
            assert!(target.is_file());
            assert!(target.with_extension("jpg").is_file());
        }
        let source = dir.path().join("input.mp4");
        std::fs::write(&source, b"first").unwrap();
        copy_file_with_progress(
            &source,
            first.file,
            ImportCopy::Direct,
            &Messages::default(),
        )
        .await
        .unwrap();
        let failed = second.path.clone();
        drop(second);
        assert!(!failed.exists());
        assert!(!failed.with_extension("jpg").exists());
        assert_eq!(std::fs::read(first.path).unwrap(), b"first");
    }

    #[test]
    fn concurrent_network_copies_have_independent_cleanup() {
        let input = Path::new("video.flv");
        let first = network_copy_target(input).unwrap();
        let second = network_copy_target(input).unwrap();
        let path = first.path().to_path_buf();
        assert_eq!(path.extension().unwrap(), "flv");
        assert_ne!(path, second.path());
        drop(first);
        assert!(!path.exists());
        assert!(second.path().is_file());
    }

    #[tokio::test(start_paused = true)]
    async fn network_copy_retries_only_consecutive_read_failures() {
        // Two errors, a successful byte, then a permanent failure.
        struct Source(u32);
        impl tokio::io::AsyncRead for Source {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                self.0 += 1;
                if self.0 == 3 {
                    buf.put_slice(b"x");
                    std::task::Poll::Ready(Ok(()))
                } else {
                    std::task::Poll::Ready(Err(std::io::Error::other("offline")))
                }
            }
        }

        let mut source = Source(0);
        let mut buffer = [0];
        let messages = Messages::default();
        let start = tokio::time::Instant::now();
        let read = read_network_chunk(&mut source, &mut buffer, &messages);
        assert_eq!(read.await.unwrap(), 1);
        assert_eq!(&buffer, b"x");
        let read = read_network_chunk(&mut source, &mut buffer, &messages);
        assert_eq!(
            read.await.unwrap_err(),
            "网络文件读取失败，已重试3次: offline"
        );
        assert_eq!(source.0, 6);
        assert_eq!(start.elapsed().as_secs(), 4);
        let retries = messages.0.lock().unwrap();
        assert_eq!(retries.len(), 4);
        assert_eq!(retries[..2], retries[2..]);
    }

    #[tokio::test]
    async fn both_copy_paths_flush_the_final_chunk_and_report_progress() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let dest = dir.path().join("copy.mp4");
        let bytes: Vec<_> = (0..200_003).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&source, &bytes).await.unwrap();
        for mode in [ImportCopy::Direct, ImportCopy::NetworkStage] {
            let messages = Messages::default();
            let file = File::from_std(std::fs::File::create_new(&dest).unwrap());
            let network = matches!(mode, ImportCopy::NetworkStage);
            copy_file_with_progress(&source, file, mode, &messages)
                .await
                .unwrap();
            assert_eq!(tokio::fs::read(&dest).await.unwrap(), bytes);
            let updates = messages.0.lock().unwrap().clone();
            if network {
                assert!(updates.ends_with(&[
                    "正在从网络复制文件... 100% (0.2MB/0.2MB)".into(),
                    "网络文件复制完成".into(),
                ]));
            } else {
                assert_eq!(updates.last().unwrap(), "正在复制视频文件... 100%");
            }
            tokio::fs::remove_file(&dest).await.unwrap();
        }
    }
}

#[cfg(feature = "gui")]
use {tauri::State as TauriState, tauri_plugin_notification::NotificationExt};

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn clip_range(
    state: state_type!(),
    event_id: String,
    params: ClipRangeParams,
) -> Result<VideoRow, String> {
    clip_range_with_cache(&state, event_id, params, None).await
}

pub(crate) async fn clip_range_with_cache(
    state: &State,
    event_id: String,
    params: ClipRangeParams,
    danmu_cache: Option<DanmuCache>,
) -> Result<VideoRow, String> {
    let output = PathBuf::from(&state.config.read().await.output);
    if let Some(disk_info) = output_disk_info(&output).await? {
        if !disk_info.can_fit_write(0) {
            let free_gb = disk_info.free as f64 / (1024.0 * 1024.0 * 1024.0);
            return Err(format!(
                "磁盘剩余空间不足（{} 剩余 {free_gb:.2} GB，切片至少需要 1 GB），已取消。请清理磁盘空间或在设置中更换输出目录后重试",
                disk_info.disk
            ));
        }
    }

    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;
    let mut params_without_cover = params.clone();
    params_without_cover.cover = String::new();
    let task = TaskRow::pending(
        &event_id,
        "clip_range",
        "",
        json!({ "params": params_without_cover }).to_string(),
    );

    state.db.add_task(&task).await?;
    log::info!("Create task: {} {}", task.id, task.task_type);

    let state_clone = state.clone();

    let task_id = event_id.clone();
    run_queued(
        state,
        &event_id,
        async move {
            let result = clip_range_inner(&state_clone, &reporter, params, danmu_cache).await;
            reporter.finish_task("切片", &result).await?;
            let video = result?;
            auto_subtitle_material(&state_clone, &task_id, video.id).await;
            Ok(video)
        },
        "切片任务已取消",
        "切片任务失败",
    )
    .await
}

/// Run `job` on the task queue and wait for its result, so the request can be
/// cancelled from the task list like any other queued task.
pub(crate) async fn run_queued<T: Send + 'static>(
    state: &State,
    task_id: &str,
    job: impl Future<Output = Result<T, String>> + Send + 'static,
    cancelled_message: &str,
    failed_message: &str,
) -> Result<T, String> {
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    state
        .task_manager
        .enqueue_recorded(&state.db, task_id, "加入队列失败", async move {
            let result = job.await;
            let task_result = result.as_ref().map(|_| ()).map_err(Clone::clone);
            let _ = result_tx.send(result);
            task_result
        })
        .await?;

    match result_rx.await {
        Ok(result) => result,
        // The worker dropped without a result: cancelled through the task list,
        // or an unexpected exit, which must remain a visible failure.
        Err(_) => {
            state
                .db
                .finish_active_task(task_id, "failed", failed_message, None)
                .await?;
            let cancelled = state
                .db
                .get_task(task_id)
                .await
                .is_ok_and(|task| task.status == "cancelled");
            Err(if cancelled {
                cancelled_message
            } else {
                failed_message
            }
            .to_string())
        }
    }
}

async fn clip_range_inner(
    state: &State,
    reporter: &ProgressReporter,
    params: ClipRangeParams,
    danmu_cache: Option<DanmuCache>,
) -> Result<VideoRow, String> {
    let video = create_material(state, reporter, &params, danmu_cache.as_ref()).await?;
    notify_materials_created(state, &params.room_id, std::slice::from_ref(&video)).await?;
    Ok(video)
}

async fn material_playback_duration(file: &Path) -> Result<f64, String> {
    Ok(ffmpeg_utils::probe_media(file).await?.playback_duration())
}

/// Cut `params.ranges` of a recording into a new material, together with the
/// danmaku shown during those ranges.
pub(crate) async fn create_material(
    state: &State,
    reporter: &ProgressReporter,
    params: &ClipRangeParams,
    danmu_cache: Option<&DanmuCache>,
) -> Result<VideoRow, String> {
    log::info!(
        "[{}]Clip room_id: {}, ts: {}, ranges: {:?}",
        reporter.event_id,
        params.room_id,
        params.live_id,
        params.ranges,
    );

    let operation = crate::material::output_operation().await;
    let clip_file =
        crate::material::unused_output_path(state.config.read().await.generate_clip_name(params));

    let (file, covered) = state
        .recorder_manager
        .clip_range(Some(reporter), clip_file, params)
        .await?;
    log::info!("Clip range done, doing post processing");
    reporter.update("正在保存素材").await;
    let duration = match material_playback_duration(&file).await {
        Ok(duration) if duration > 0.0 => duration,
        _ => covered
            .last()
            .map_or(0.0, |r| r.offset + r.source.duration()),
    };
    let ranges = covered
        .iter()
        .map(|segment| segment.source.clone())
        .collect();
    let mut danmu_embedded = false;
    match state
        .recorder_manager
        .material_danmus(params, &covered, danmu_cache)
        .await
    {
        Ok(danmus) if params.danmu => {
            // Super chats are not drawn, so they alone leave nothing to burn.
            if danmus.iter().any(DanmuEntry::is_danmu) {
                burn_material_danmus(
                    state,
                    reporter,
                    &file,
                    &danmus,
                    params.video_bitrate(),
                    params.render_settings.as_ref(),
                )
                .await?;
                danmu_embedded = true;
            }
        }
        Ok(danmus) => crate::material::save_danmus(&file, &danmus).await?,
        Err(e) => log::warn!("Failed to cut danmaku for material {}: {e}", file.display()),
    }
    // Explicit settings must affect even an untouched single range, including
    // when danmaku was requested but no drawable entries could be loaded.
    let final_encode = params.needs_final_encode(danmu_embedded);
    if final_encode {
        ffmpeg::playlist::reencode_material(
            Some(reporter),
            &file,
            params.video_bitrate(),
            params.render_settings.as_ref(),
        )
        .await?;
    }
    // Burning re-encodes the material; the ranges above still describe the cut.
    let duration = if danmu_embedded || final_encode {
        match material_playback_duration(&file).await {
            Ok(duration) if duration > 0.0 => duration,
            _ => duration,
        }
    } else {
        duration
    };
    let metadata = std::fs::metadata(&file).map_err(|e| {
        log::error!("Get file metadata error: {} {}", e, file.display());
        e.to_string()
    })?;
    let mut cover_generate_ffmpeg = true;
    let cover_file = file.with_extension("jpg");
    if !params.cover.is_empty() {
        match decode_cover(&params.cover) {
            Ok(bytes) => {
                tokio::fs::write(&cover_file, bytes).await.map_err(|e| {
                    log::error!("Write cover file error: {} {}", e, cover_file.display());
                    e.to_string()
                })?;
                cover_generate_ffmpeg = false;
            }
            Err(e) => log::error!("Invalid cover for {}: {e}", cover_file.display()),
        }
    }
    let mut cover_name = cover_file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("Invalid cover path: {}", cover_file.display()))?
        .to_string();
    // A failed thumbnail must not discard an otherwise completed material.
    if cover_generate_ffmpeg {
        if let Err(e) =
            ffmpeg::generate_thumbnail(&file, ffmpeg::get_random_thumbnail_timestamp(duration))
                .await
        {
            log::warn!(
                "Failed to generate material thumbnail {}: {e}",
                file.display()
            );
            cover_name.clear();
        }
    }
    // get filename from path
    let filename = Path::new(&file)
        .file_name()
        .ok_or("Invalid file path")?
        .to_str()
        .ok_or("Invalid file path")?;
    // add video to db
    let Ok(size) = i64::try_from(metadata.len()) else {
        log::error!(
            "Failed to convert metadata length to i64: {}",
            metadata.len()
        );
        return Err("Failed to convert metadata length to i64".to_string());
    };
    let source = crate::database::video::MaterialSource {
        ranges,
        local_offset: params.local_offset,
        timing: covered,
    };
    let video = state
        .db
        .add_video(&VideoRow {
            id: 0,
            status: 0,
            room_id: params.room_id.clone(),
            created_at: Local::now().to_rfc3339(),
            cover: cover_name,
            file: filename.into(),
            note: params.note.clone(),
            length: duration as i64,
            size,
            bvid: String::new(),
            title: params.title.clone(),
            desc: String::new(),
            tags: String::new(),
            area: 0,
            platform: params.platform.clone(),
            live_id: params.live_id.clone(),
            source: serde_json::to_string(&source).map_err(|e| e.to_string())?,
            duration,
            danmu_embedded,
        })
        .await?;
    drop(operation);

    let event =
        events::new_webhook_event(events::CLIP_GENERATED, events::Payload::Clip(video.clone()));
    if let Err(e) = state.webhook_poster.post_event(&event).await {
        log::error!("Post webhook event error: {e}");
    }

    Ok(video)
}

/// Burn `danmus` into the material at `file`, replacing it. The work happens in
/// a private directory beside it, so no other file in the output directory is
/// overwritten, and the cut is removed with that directory when burning fails.
async fn burn_material_danmus(
    state: &State,
    reporter: &ProgressReporter,
    file: &Path,
    danmus: &[DanmuEntry],
    bitrate: Option<std::num::NonZeroU32>,
    settings: Option<&crate::project::RenderSettings>,
) -> Result<(), String> {
    let options = state.config.read().await.danmu_ass_options.clone();
    let parent = file
        .parent()
        .ok_or_else(|| format!("Invalid material path: {}", file.display()))?;
    let work = tempfile::tempdir_in(parent).map_err(|e| {
        let _ = std::fs::remove_file(file);
        format!("创建弹幕压制目录失败: {e}")
    })?;
    let cut = work.path().join("material.mp4");
    if let Err(e) = tokio::fs::rename(file, &cut).await {
        let _ = tokio::fs::remove_file(file).await;
        return Err(format!("移动素材失败: {} ({e})", file.display()));
    }
    let burned = ffmpeg::encode_video_danmu_with_settings(
        Some(reporter),
        &cut,
        danmus,
        &options,
        bitrate,
        settings,
    )
    .await?;
    tokio::fs::rename(&burned, file)
        .await
        .map_err(|e| format!("保存压制弹幕的素材失败: {} ({e})", file.display()))
}

/// Report new materials with one message and notification per batch.
pub(crate) async fn notify_materials_created(
    state: &State,
    room_id: &str,
    videos: &[VideoRow],
) -> Result<(), String> {
    let duration: f64 = videos.iter().map(|video| video.duration).sum();
    let names = videos
        .iter()
        .map(|video| video.file.as_str())
        .collect::<Vec<_>>()
        .join("、");
    state
        .db
        .new_message(
            "生成新素材",
            &format!(
                "生成了房间 {room_id} 的 {} 个素材，总长度 {duration:.0}s：{names}",
                videos.len()
            ),
        )
        .await?;
    if state.config.read().await.clip_notify {
        #[cfg(feature = "gui")]
        state
            .app_handle
            .notification()
            .builder()
            .title("BiliShadowReplay - 素材生成完成")
            .body(format!("生成了房间 {room_id} 的素材: {names}"))
            .show()
            .unwrap_or_else(|e| log::warn!("Failed to show clip notification: {e}"));
    }
    Ok(())
}

/// Report a whole-live material like one cut from a recording: message,
/// notification and automatic subtitles.
pub(crate) fn material_hook(state: &State) -> crate::recorder_manager::MaterialHook {
    let state = state.clone();
    std::sync::Arc::new(move |task_id, video| {
        let state = state.clone();
        Box::pin(async move {
            if let Err(e) =
                notify_materials_created(&state, &video.room_id, std::slice::from_ref(&video)).await
            {
                log::error!("Failed to report material {}: {e}", video.file);
            }
            auto_subtitle_material(&state, &task_id, video.id).await;
        })
    })
}

/// Generate and save subtitles for a material when automatic subtitles are on.
pub(crate) async fn auto_subtitle_material(state: &State, task_id: &str, video_id: i64) -> bool {
    if !state.config.read().await.auto_subtitle {
        return false;
    }
    let subtitle_event_id = format!("{task_id}_subtitle_{video_id}");
    match generate_video_subtitle_inner(
        state,
        subtitle_event_id,
        video_id,
        PowerLiveOverrides::default(),
    )
    .await
    {
        Ok(_) => true,
        Err(e) => {
            log::error!("Generate video subtitle error: {e}");
            false
        }
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn upload_procedure(
    state: state_type!(),
    event_id: String,
    uid: String,
    room_id: String,
    video_id: i64,
    profile: Profile,
) -> Result<String, String> {
    profile.validate_target()?;
    // Serialize this legacy entry point with the output migration snapshot
    // too. Once the claim is visible, migration rejects active uploads.
    let operation = crate::material::output_operation().await;
    let video = state.db.get_video(video_id).await?;
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;
    let now = Local::now().to_rfc3339();
    let upload = state
        .db
        .claim_legacy_upload(UploadRow {
            id: 0,
            source: "material".to_string(),
            source_id: video_id,
            file: String::new(),
            room_id,
            uid,
            cover: String::new(),
            cover43: String::new(),
            cover_project: String::new(),
            profile: serde_json::to_string(&profile).map_err(|e| e.to_string())?,
            danmu: false,
            render_settings_json: "{}".to_string(),
            status: "posting".to_string(),
            message: String::new(),
            bvid: String::new(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .await?;
    drop(operation);
    let task = TaskRow::pending(
        event_id,
        "upload_procedure",
        "正在准备投稿",
        json!({
            "upload_id": upload.id,
            "uid": upload.uid,
            "room_id": upload.room_id,
            "video_id": video_id,
            "profile": profile,
        })
        .to_string(),
    );
    if let Err(e) = state.db.add_task(&task).await {
        state
            .db
            .mark_upload_failed(upload.id, &e.to_string(), &now)
            .await?;
        return Err(e.into());
    }

    // Keep running to persist the outcome even if the HTTP caller disconnects.
    #[cfg(feature = "gui")]
    let state = (*state).clone();
    tokio::spawn(async move {
        let file = Path::new(&state.config.read().await.output).join(video.file);
        let result = upload_video_file(
            &state,
            &reporter,
            &upload,
            &file,
            &file.with_extension("jpg"),
            None,
            profile,
        )
        .await;
        super::upload::finish_upload(&state, &reporter, &upload, result, true).await
    })
    .await
    .map_err(|_| crate::database::upload::UNCONFIRMED.to_string())?
}

pub(crate) struct PostedVideo {
    pub bvid: String,
    pub profile: Profile,
    pub warning: String,
}

pub(crate) enum UploadError {
    Preparation(String),
    Rejected(String),
    Unconfirmed,
}

impl From<String> for UploadError {
    fn from(message: String) -> Self {
        Self::Preparation(message)
    }
}

/// The JPEG at `path` as a base64 data URL, as Bilibili takes covers.
async fn cover_data_url(path: &Path) -> Result<String, String> {
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        log::error!("Read cover file error: {} {}", e, path.display());
        e.to_string()
    })?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

pub(super) fn upload_client() -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder();
    #[cfg(feature = "e2e")]
    let builder = builder.no_proxy();
    builder
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| e.to_string())
}

/// Upload `file` as a new submission or a new part of an existing submission.
pub(crate) async fn upload_video_file(
    state: &State,
    reporter: &ProgressReporter,
    upload: &UploadRow,
    file: &Path,
    cover_path: &Path,
    cover43_path: Option<&Path>,
    mut profile: Profile,
) -> Result<PostedVideo, UploadError> {
    use bilibili::api::SubmitError;

    let account = state
        .db
        .get_account("bilibili", &upload.uid)
        .await
        .map_err(String::from)?
        .to_account();
    let client = upload_client()?;
    let creator = bilibili::api::creator::Creator::new(&client, &account);
    if !profile.is_append() {
        reporter.update("正在上传封面").await;
        let cover_base64 = cover_data_url(cover_path).await?;
        profile.cover = bilibili::api::upload_cover(&client, &account, &cover_base64)
            .await
            .map_err(|e| format!("封面上传失败：{e}"))?;
        // Without it Bilibili crops the 16:9 cover, so a failure is not fatal.
        if let Some(path) = cover43_path {
            profile.cover43 = match cover_data_url(path).await {
                Ok(data) => bilibili::api::upload_cover(&client, &account, &data)
                    .await
                    .inspect_err(|e| log::warn!("Failed to upload the 4:3 cover: {e}"))
                    .ok(),
                Err(_) => None,
            };
        }
    }

    // prepare_video transfers the entire file, including all upload chunks.
    reporter.update("正在上传视频").await;
    let video = bilibili::api::prepare_video(&client, &account, file)
        .await
        .map_err(|e| format!("视频上传失败：{e}"))?;
    let editing = match &profile.target {
        Some(UploadTarget::Append { archive }) => {
            reporter.update("正在核对原稿件").await;
            archive.as_ref()
        }
        Some(UploadTarget::Season { .. }) => {
            reporter.update("正在核对合集分组").await;
            None
        }
        None => None,
    };
    let request = creator.prepare_submission(&profile, &video).await?;
    if !state
        .db
        .begin_submission(upload.id, &Local::now().to_rfc3339())
        .await
        .map_err(String::from)?
    {
        return Err("投稿状态已改变，未提交".to_string().into());
    }
    reporter
        .update(if editing.is_some() {
            "正在追加分 P"
        } else {
            "正在提交新稿件"
        })
        .await;
    match bilibili::api::submit_video(&client, request, editing).await {
        Ok(ret) => {
            // The video is already posted. A placement failure must never
            // allow another submission of the same file.
            let mut warning = String::new();
            if let Some(UploadTarget::Season {
                section: Some(section),
                ..
            }) = &profile.target
            {
                reporter.update("正在加入合集").await;
                if let Err(e) = creator
                    .add_to_section(section.id, ret.aid, video.cid, &profile.title)
                    .await
                {
                    warning = format!("未能确认加入合集，请到 B 站创作中心核实（{e}）");
                }
            }
            Ok(PostedVideo {
                bvid: ret.bvid,
                profile,
                warning,
            })
        }
        Err(SubmitError::NotSent) => Err(UploadError::Rejected("无法连接 B 站，未提交".into())),
        Err(SubmitError::Rejected(code)) => {
            let action = if editing.is_some() {
                "追加分 P"
            } else {
                "投稿"
            };
            log::warn!(
                "Upload {}: Bilibili rejected {action} (code {code})",
                upload.id
            );
            let reason = if code == 21001 { "参数错误，" } else { "" };
            Err(UploadError::Rejected(format!(
                "B 站拒绝{action}，{reason}错误码 {code}"
            )))
        }
        Err(SubmitError::Indeterminate) => Err(UploadError::Unconfirmed),
    }
}

pub(crate) async fn notify_posted(state: &State, room_id: &str, bvid: &str) {
    let summary = if room_id.is_empty() {
        format!("投稿了视频：{bvid}")
    } else {
        format!("投稿了房间 {room_id} 的切片：{bvid}")
    };
    if let Err(e) = state.db.new_message("投稿成功", &summary).await {
        log::warn!("Failed to save post notification: {e}");
    }
    #[cfg(feature = "gui")]
    if state.config.read().await.post_notify {
        state
            .app_handle
            .notification()
            .builder()
            .title("BiliShadowReplay - 投稿成功")
            .body(&summary)
            .show()
            .unwrap_or_else(|e| log::warn!("Failed to show post notification: {e}"));
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn cancel(state: state_type!(), event_id: String) -> Result<(), String> {
    log::info!("Cancel task: {event_id}");
    let task_before_cancel = state.db.get_task(&event_id).await.ok();
    if task_before_cancel
        .as_ref()
        .is_some_and(|task| task.task_type == "storage_transfer")
    {
        return Err("存储转移不支持取消；失败后请使用相同来源和目标重试".into());
    }
    let cancel_result = state
        .task_manager
        .cancel_task_if(&event_id, async {
            Ok(state.db.cancel_task_if_active(&event_id).await?)
        })
        .await;
    match cancel_result {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(e) if e == "Task not found" => {
            let task = state.db.get_task(&event_id).await?;
            if matches!(task.status.as_str(), "pending" | "processing") {
                return Err("任务尚未进入队列或不支持取消，请稍后重试".to_string());
            }
            return Ok(());
        }
        Err(e) => return Err(e),
    }
    if let Some(task) = task_before_cancel {
        if task.task_type == "generate_archive_summary" {
            if let Ok(metadata) = serde_json::from_str::<serde_json::Value>(&task.metadata) {
                if let (Some(platform), Some(room_id), Some(live_id)) = (
                    metadata.get("platform").and_then(|value| value.as_str()),
                    metadata.get("room_id").and_then(|value| value.as_str()),
                    metadata.get("live_id").and_then(|value| value.as_str()),
                ) {
                    let _ = state
                        .db
                        .fail_record_summary(platform, room_id, live_id, "任务已取消")
                        .await;
                }
            }
        }
    }
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_video(state: state_type!(), id: i64) -> Result<VideoRow, String> {
    let video = state.db.get_video(id).await?;
    Ok(ensure_material_duration(&state, video).await)
}

/// Probe and store the exact length of materials created before it was kept.
pub(crate) async fn ensure_material_duration(state: &State, mut video: VideoRow) -> VideoRow {
    if video.duration > 0.0 {
        return video;
    }
    let path = Path::new(&state.config.read().await.output).join(&video.file);
    match ffmpeg_utils::extract_video_metadata(&path).await {
        Ok(metadata) if metadata.duration > 0.0 => {
            video.duration = metadata.duration;
            if let Err(e) = state
                .db
                .update_video_duration(video.id, video.duration)
                .await
            {
                log::warn!("Failed to save material duration {}: {e}", video.id);
            }
        }
        Ok(_) => video.duration = video.length as f64,
        Err(e) => {
            log::warn!("Failed to probe material {}: {e}", path.display());
            video.duration = video.length as f64;
        }
    }
    video
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_videos(
    state: state_type!(),
    platform: String,
    room_id: String,
) -> Result<Vec<VideoRow>, String> {
    state
        .db
        .get_videos(&platform, &room_id)
        .await
        .map_err(|e| e.to_string())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_all_videos(state: state_type!()) -> Result<Vec<VideoRow>, String> {
    state.db.get_all_videos().await.map_err(|e| e.to_string())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_video_cover(state: state_type!(), id: i64) -> Result<String, String> {
    state
        .db
        .get_video_cover(id)
        .await
        .map_err(|e| e.to_string())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn delete_video(state: state_type!(), id: i64) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    // get video info from db
    let video = state.db.get_video(id).await?;
    let output = PathBuf::from(&state.config.read().await.output);

    // Emit webhook events
    let event =
        events::new_webhook_event(events::CLIP_DELETED, events::Payload::Clip(video.clone()));
    if let Err(e) = state.webhook_poster.post_event(&event).await {
        log::error!("Post webhook event error: {e}");
    }

    // Projects keep working without the material; its clips leave them.
    crate::handlers::project::remove_material_from_projects(&state, id).await?;

    // delete video from db
    state.db.delete_video(id).await?;

    // delete video files
    let filepath = output.join(&video.file);
    let file = Path::new(&filepath);
    if let Err(e) = std::fs::remove_file(file) {
        log::warn!("删除视频文件失败: {} - {}", file.display(), e);
    } else {
        log::info!("已删除视频文件: {}", file.display());
    }

    // delete all related files
    for sidecar in crate::material::sidecar_paths(file) {
        let _ = tokio::fs::remove_file(sidecar).await;
    }
    if !video.cover.is_empty() {
        let cover_path = output.join(&video.cover);
        let _ = tokio::fs::remove_file(cover_path).await;
    }

    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_video_typelist(
    state: state_type!(),
) -> Result<Vec<bilibili::response::Typelist>, String> {
    let account = state.db.get_account_by_platform("bilibili").await?;
    #[cfg(feature = "e2e")]
    let client = upload_client()?;
    #[cfg(not(feature = "e2e"))]
    let client = reqwest::Client::new();
    match bilibili::api::get_video_typelist(&client, &account.to_account()).await {
        Ok(typelist) => Ok(typelist),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_video_cover(
    state: state_type!(),
    id: i64,
    cover: String,
) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let video = state.db.get_video(id).await?;
    let output_path = Path::new(state.config.read().await.output.as_str()).join(&video.file);
    let cover_path = output_path.with_extension("jpg");
    let cover_file_name = cover_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("Invalid cover path: {}", cover_path.display()))?;
    let bytes = decode_cover(&cover)?;
    crate::material::write_sidecar(&cover_path, bytes)
        .await
        .map_err(|e| e.to_string())?;
    log::debug!("Update video cover: {id} {cover_file_name}");
    Ok(state.db.update_video_cover(id, cover_file_name).await?)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_video_subtitle(state: state_type!(), id: i64) -> Result<String, String> {
    log::debug!("Get video subtitle: {id}");
    let video = state.db.get_video(id).await?;
    let filepath = Path::new(state.config.read().await.output.as_str()).join(&video.file);
    let file = Path::new(&filepath);
    // read file content
    if let Ok(content) = std::fs::read_to_string(file.with_extension("srt")) {
        Ok(content)
    } else {
        Ok(String::new())
    }
}

/// `powerlive` adds a context and replaces settings for PowerLive; other
/// services ignore it.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn generate_video_subtitle(
    state: state_type!(),
    event_id: String,
    id: i64,
    powerlive: Option<PowerLiveOverrides>,
) -> Result<String, String> {
    generate_video_subtitle_inner(&state, event_id, id, powerlive.unwrap_or_default()).await
}

async fn generate_video_subtitle_inner(
    state: &State,
    event_id: String,
    id: i64,
    overrides: PowerLiveOverrides,
) -> Result<String, String> {
    let video = state.db.get_video(id).await?;
    // Copy the settings out so no config guard is held across the subtitle
    // job, and resolve them before the task row exists so a bad setting or
    // missing video does not leave the task pending.
    let config = state.config.read().await.clone();
    let generator_type = SubtitleGeneratorType::parse(&config.subtitle_generator_type)?;
    let powerlive = PowerLiveOptions::for_room(&state.db, &config, &video.platform, &video.room_id)
        .with_overrides(overrides);
    let filepath = Path::new(&config.output).join(&video.file);
    let file = Path::new(&filepath);

    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;
    let task = TaskRow::pending(
        event_id,
        "generate_video_subtitle",
        "",
        json!({ "video_id": id }).to_string(),
    );
    state.db.add_task(&task).await?;
    log::info!("Create task: {task:?}");

    let generate = ffmpeg::generate_video_subtitle(
        Some(&reporter),
        file,
        generator_type,
        &state.resource_dir,
        &config,
        Some(powerlive),
    );
    run_subtitle_generation(state, &reporter, id, generate).await
}

// Automatic transcription runs inline in the material worker. Aborting that
// worker drops this future, but the subtitle has its own persisted task row.
struct PendingSubtitle<'a> {
    state: &'a State,
    task_id: Option<&'a str>,
}

impl Drop for PendingSubtitle<'_> {
    fn drop(&mut self) {
        let Some(id) = self.task_id else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let db = self.state.db.clone();
        let id = id.to_owned();
        runtime.spawn(async move {
            if let Err(error) = db.cancel_task_if_active(&id).await {
                log::error!("Failed to cancel interrupted subtitle task {id}: {error}");
            }
        });
    }
}

async fn run_subtitle_generation(
    state: &State,
    reporter: &ProgressReporter,
    id: i64,
    generate: impl Future<Output = Result<GenerateResult, String>>,
) -> Result<String, String> {
    let mut pending = PendingSubtitle {
        state,
        task_id: Some(&reporter.event_id),
    };
    let result = async {
        let generated = generate.await?;
        let subtitle = generated.to_srt();
        if subtitle.trim().is_empty() {
            return Err("生成的字幕为空".to_string());
        }
        let subtitle = save_subtitle(state, id, &reporter.event_id, subtitle).await?;
        Ok((subtitle, generated.subtitle_id, generated.generator_type))
    }
    .await;
    let committed = reporter
        .finish_task_with("字幕生成", &result, |(_, task_id, service)| {
            let metadata = json!({
                "video_id": id,
                "task_id": task_id,
                "service": service.as_str(),
            });
            ("字幕生成完成".into(), Some(metadata.to_string()))
        })
        .await;
    pending.task_id = None;
    committed?;
    result.map(|(subtitle, ..)| subtitle)
}

async fn save_subtitle(
    state: &State,
    id: i64,
    task_id: &str,
    subtitle: String,
) -> Result<String, String> {
    // Resolve the current destination after transcription, without blocking an
    // output switch for the duration of a remote service call.
    let operation = crate::material::output_operation().await;
    let video = state.db.get_video(id).await?;
    let path = Path::new(&state.config.read().await.output)
        .join(&video.file)
        .with_extension("srt");
    let directory = path.parent().ok_or("字幕文件路径无效")?.to_owned();
    let write_error =
        |error: std::io::Error| format!("写入字幕文件失败：{} ({error})", path.display());
    // A cancelled caller can leave the blocking write running. Give it a
    // lease, but only let the awaiting caller replace the previous SRT.
    let lease = operation.clone();
    let (pending, subtitle) = tokio::task::spawn_blocking(move || {
        let _lease = lease;
        let mut pending = tempfile::NamedTempFile::new_in(directory)?;
        pending.write_all(subtitle.as_bytes())?;
        pending.as_file().sync_all()?;
        Ok::<_, std::io::Error>((pending, subtitle))
    })
    .await
    .map_err(|error| format!("写入字幕文件失败：{error}"))?
    .map_err(write_error)?;
    let task = state.db.get_task(task_id).await?;
    if !matches!(task.status.as_str(), "pending" | "processing") {
        return Err("字幕生成任务已结束".into());
    }
    pending
        .persist(&path)
        .map_err(|error| write_error(error.error))?;
    Ok(subtitle)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn update_video_note(state: state_type!(), id: i64, note: String) -> Result<(), String> {
    log::info!("Update video note: {id} -> {note}");
    state.db.update_video_note(id, &note).await?;
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn encode_video_subtitle(
    state: state_type!(),
    event_id: String,
    id: i64,
    srt_style: String,
    render_settings: Option<crate::project::RenderSettings>,
) -> Result<TaskRow, String> {
    if let Some(settings) = &render_settings {
        settings.validate()?;
    }
    let video = state.db.get_video(id).await?;
    let filepath = Path::new(&state.config.read().await.output).join(&video.file);
    // Freeze SRT at submission time so later edits cannot change a queued job.
    let subtitle = prepare_subtitle_encoding_input(&filepath, srt_style.clone())?;
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;
    let task = TaskRow::pending(
        &event_id,
        "encode_video_subtitle",
        "等待字幕压制",
        json!({
            "video_id": id,
            "srt_style": srt_style,
            "subtitle_format": "srt",
            "render_settings": render_settings,
        })
        .to_string(),
    );
    state.db.add_task(&task).await?;
    log::info!("Create task: {task:?}");
    #[cfg(feature = "gui")]
    let state_clone = (*state).clone();
    #[cfg(feature = "headless")]
    let state_clone = state.clone();

    state
        .task_manager
        .enqueue_recorded(&state.db, &event_id, "加入压制队列失败", async move {
            reporter.update("准备字幕压制").await;
            let result = encode_video_subtitle_inner(
                &state_clone,
                &reporter,
                SubtitleEncodingJob {
                    video,
                    subtitle,
                    render_settings,
                },
            )
            .await;
            reporter.finish_task("字幕编码", &result).await?;
            result.map(|_| ())
        })
        .await?;
    Ok(task)
}

const MAX_ASS_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;

struct AssScan<'a> {
    has_required_structure: bool,
    primary_font: Option<&'a str>,
}

fn scan_ass_document(content: &str) -> Result<AssScan<'_>, String> {
    if content.len() > MAX_ASS_DOCUMENT_BYTES {
        return Err("ASS 字幕文件不能超过 8 MiB".to_string());
    }

    let mut script_info = false;
    let mut style = false;
    let mut dialogue = false;
    let mut section = "";
    let mut font_index = None;
    let mut primary_font = None;
    for line in content.trim_start_matches('\u{feff}').lines() {
        if line.contains('\0') {
            return Err("ASS 字幕文件不能包含 NUL 字符".to_string());
        }
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line;
            script_info |= section.eq_ignore_ascii_case("[Script Info]");
        } else if let Some((key, value)) = line.split_once(':') {
            if section.eq_ignore_ascii_case("[V4+ Styles]") && primary_font.is_none() {
                // The latest Format carries across repeated style sections.
                if key.eq_ignore_ascii_case("Format") {
                    font_index = value
                        .split(',')
                        .position(|field| field.trim().eq_ignore_ascii_case("Fontname"));
                } else if key.eq_ignore_ascii_case("Style") && !value.trim().is_empty() {
                    style = true;
                    primary_font = font_index
                        .and_then(|index| value.split(',').nth(index))
                        .map(str::trim)
                        .filter(|font| !font.is_empty());
                }
            } else if section.eq_ignore_ascii_case("[Events]") {
                dialogue |= key.eq_ignore_ascii_case("Dialogue") && !value.trim().is_empty();
            }
        }
    }
    Ok(AssScan {
        has_required_structure: script_info && style && dialogue,
        primary_font,
    })
}

pub(super) fn ass_export_font_name(content: &str) -> Result<String, String> {
    let scan = scan_ass_document(content)?;
    if !scan.has_required_structure {
        return Err(
            "ASS 字幕需要包含 [Script Info]、[V4+ Styles]、[Events] 以及有效的 Style 和 Dialogue 行"
                .to_string(),
        );
    }
    scan.primary_font
        .map(str::to_owned)
        .ok_or_else(|| "ASS 字幕样式需要包含 Format 定义和有效的 Fontname 字段".to_string())
}

/// Keep a snapshot of the submitted subtitles alive until the job finishes.
struct SubtitleEncodingInput {
    path: PathBuf,
    force_style: String,
    _temporary_subtitle: tempfile::TempPath,
}

struct SubtitleEncodingJob {
    video: VideoRow,
    subtitle: SubtitleEncodingInput,
    render_settings: Option<crate::project::RenderSettings>,
}

fn prepare_subtitle_encoding_input(
    video_path: &Path,
    srt_style: String,
) -> Result<SubtitleEncodingInput, String> {
    let source = video_path.with_extension("srt");
    let content = std::fs::read_to_string(&source)
        .map_err(|error| format!("字幕文件不可用：{} ({error})", source.display()))?;
    if content.trim().is_empty() {
        return Err(format!("字幕文件为空：{}", source.display()));
    }
    let mut file = tempfile::Builder::new()
        .prefix("bili-shadowreplay-subtitle-")
        .suffix(".srt")
        .tempfile()
        .map_err(|error| format!("创建临时字幕文件失败：{error}"))?;
    file.write_all(content.as_bytes())
        .map_err(|error| format!("写入临时字幕文件失败：{error}"))?;
    let temporary_subtitle = file.into_temp_path();
    Ok(SubtitleEncodingInput {
        path: temporary_subtitle.to_path_buf(),
        force_style: srt_style,
        _temporary_subtitle: temporary_subtitle,
    })
}

async fn encode_video_subtitle_inner(
    state: &State,
    reporter: &ProgressReporter,
    job: SubtitleEncodingJob,
) -> Result<VideoRow, String> {
    let SubtitleEncodingJob {
        video,
        subtitle,
        render_settings,
    } = job;
    let SubtitleEncodingInput {
        path,
        force_style,
        _temporary_subtitle,
    } = subtitle;
    // The output directory can change while the SRT snapshot waits in the queue.
    let operation = crate::material::output_operation().await;
    let filepath = Path::new(&state.config.read().await.output).join(&video.file);
    let resources = vec![
        ffmpeg_utils::MediaResourceLease::new(_temporary_subtitle),
        ffmpeg_utils::MediaResourceLease::new(operation.clone()),
    ];
    let output_filename = ffmpeg::encode_video_subtitle_with_settings(
        reporter,
        &filepath,
        &path,
        force_style,
        resources,
        render_settings.as_ref(),
    )
    .await?;
    let output_filepath = filepath.with_file_name(&output_filename);
    let cover_path = filepath.with_extension("jpg");
    let output_cover_path = output_filepath.with_extension("jpg");

    if cover_path.exists() {
        tokio::fs::copy(&cover_path, &output_cover_path)
            .await
            .map_err(|e| {
                format!(
                    "复制字幕视频封面失败: {} -> {}: {e}",
                    cover_path.display(),
                    output_cover_path.display()
                )
            })?;
    } else {
        log::warn!(
            "Cover file not found for subtitle video: {}",
            cover_path.display()
        );
    }

    let new_video = state
        .db
        .add_video(&VideoRow {
            id: 0,
            status: video.status,
            room_id: video.room_id,
            created_at: Local::now().to_rfc3339(),
            cover: if output_cover_path.exists() {
                output_cover_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string()
            } else {
                String::new()
            },
            file: output_filename,
            note: video.note.clone(),
            length: video.length,
            size: video.size,
            bvid: video.bvid.clone(),
            title: video.title.clone(),
            desc: video.desc.clone(),
            tags: video.tags.clone(),
            area: video.area,
            platform: video.platform,
            live_id: video.live_id,
            source: video.source,
            duration: video.duration,
            danmu_embedded: video.danmu_embedded,
        })
        .await?;

    Ok(new_video)
}

// Reserve the final extension (including FLV -> MP4) and the shared thumbnail
// stem before copying. Neither concurrent imports nor an existing sidecar may
// be overwritten. Only arm rollback guards after exclusive creation.
struct ImportTarget {
    path: PathBuf,
    file: File,
    video: TempArtifact,
    thumbnail: TempArtifact,
}

fn reserve_import(
    output: &Path,
    title: &str,
    timestamp: &str,
    mode: &VideoImport<'_>,
) -> std::io::Result<ImportTarget> {
    let prefix = format!(
        "{}{}{timestamp}_",
        crate::constants::PREFIX_IMPORTED,
        sanitize_filename(title),
    );
    let extension = mode.extension();
    let (file, path) = tempfile::Builder::new()
        .prefix(&prefix)
        .rand_bytes(12)
        .suffix(&format!(".{extension}"))
        .tempfile_in(output)?
        .keep()
        .map_err(|e| e.error)?;
    let video = TempArtifact::new(&path);
    let cover = path.with_extension("jpg");
    std::fs::File::create_new(&cover)?;
    Ok(ImportTarget {
        path,
        file: File::from_std(file),
        video,
        thumbnail: TempArtifact::new(cover),
    })
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn import_external_video(
    state: state_type!(),
    event_id: String,
    file_path: String,
    title: String,
    room_id: String,
) -> Result<VideoRow, String> {
    let reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;

    let source_path = Path::new(&file_path);
    if !source_path.exists() {
        return Err("文件不存在".to_string());
    }

    reporter.update("正在提取视频元数据...").await;
    let metadata = ffmpeg_utils::extract_video_metadata(source_path).await?;
    let operation = crate::material::output_operation().await;
    let output_str = state.config.read().await.output.clone();
    let output_dir = Path::new(&output_str);
    if !output_dir.exists() {
        std::fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    }

    let timestamp = Utc::now().format("%Y%m%d_%H%M%S").to_string();
    let mode = VideoImport::for_source(source_path);
    let ImportTarget {
        path: final_target_full_path,
        file,
        video: video_guard,
        thumbnail,
    } = reserve_import(output_dir, &title, &timestamp, &mode)
        .map_err(|e| format!("无法创建导入文件: {e}"))?;
    let target_filename = final_target_full_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("导入文件名无效")?
        .to_string();
    copy_and_convert_with_progress(source_path, &final_target_full_path, file, mode, &reporter)
        .await?;

    // 步骤3: 生成缩略图
    reporter.update("正在生成视频缩略图...").await;

    // 从视频中随机截取缩略图
    let thumbnail_timestamp = ffmpeg::get_random_thumbnail_timestamp(metadata.duration);
    let cover_path =
        match ffmpeg::generate_thumbnail(&final_target_full_path, thumbnail_timestamp).await {
            Ok(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| format!("Invalid thumbnail path: {}", path.display()))?
                .to_string(),
            Err(e) => {
                log::warn!("生成缩略图失败: {e}");
                String::new() // 使用空字符串，前端会显示默认图标
            }
        };
    // Release a failed thumbnail reservation before publishing the row, so
    // an immediate cover edit can't be undone by delayed rollback.
    let thumbnail = (!cover_path.is_empty()).then_some(thumbnail);

    // 步骤4: 保存到数据库
    reporter.update("正在保存视频信息...").await;

    let Ok(size) = i64::try_from(
        final_target_full_path
            .metadata()
            .map_err(|e| e.to_string())?
            .len(),
    ) else {
        log::error!(
            "Failed to convert metadata length to i64: {}",
            final_target_full_path
                .metadata()
                .map_err(|e| e.to_string())?
                .len()
        );
        return Err("Failed to convert metadata length to i64".to_string());
    };

    // 添加到数据库
    let video = VideoRow {
        id: 0,
        room_id, // 使用传入的 room_id
        platform: "imported".to_string(),
        title,
        file: target_filename,
        note: String::new(),
        length: metadata.duration as i64,
        size,
        status: 1, // 导入完成
        cover: cover_path,
        desc: String::new(),
        tags: String::new(),
        bvid: String::new(),
        area: 0,
        created_at: Utc::now().to_rfc3339(),
        live_id: String::new(),
        source: String::new(),
        duration: metadata.duration,
        danmu_embedded: false,
    };

    // Cancellation while SQLite acknowledges the insert must not remove files
    // already referenced by a committed row.
    let db = state.db.clone();
    let result = tokio::spawn(async move {
        let _operation = operation;
        let saved = db.add_video(&video).await?;
        video_guard.keep();
        if let Some(thumbnail) = thumbnail {
            thumbnail.keep();
        }
        Ok::<_, String>(saved)
    })
    .await
    .map_err(|e| e.to_string())??;

    // 完成进度通知
    reporter.finish(true, "视频导入完成").await;

    // 发送通知消息
    state
        .db
        .new_message("视频导入完成", &format!("成功导入视频：{}", result.title))
        .await?;

    log::info!("导入视频成功: {} -> {}", file_path, result.file);
    Ok(result)
}

// 获取文件大小
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_file_size(file_path: String) -> Result<u64, String> {
    let path = Path::new(&file_path);
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(e) => Err(format!("无法获取文件信息: {e}")),
    }
}

// 辅助函数：清理文件名
fn sanitize_filename(name: &str) -> String {
    name.chars()
        .take(50)
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

/// 批量导入结果结构
#[derive(serde::Serialize, serde::Deserialize)]
pub struct BatchImportResult {
    pub successful_imports: i32,
    pub failed_imports: i32,
    pub imported_video_ids: Vec<i64>,
    pub errors: Vec<String>,
}

/// 批量导入外部视频文件
///
/// # 参数
/// - `state`: 应用状态
/// - `event_id`: 进度事件ID
/// - `file_paths`: 要导入的文件路径列表
/// - `room_id`: 房间ID
///
/// # 返回值
/// 返回批量导入结果，包含成功数量、失败数量、视频ID列表和错误信息
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn batch_import_external_videos(
    state: state_type!(),
    event_id: String,
    file_paths: Vec<String>,
    room_id: String,
) -> Result<BatchImportResult, String> {
    if file_paths.is_empty() {
        return Ok(BatchImportResult {
            successful_imports: 0,
            failed_imports: 0,
            imported_video_ids: Vec::new(),
            errors: Vec::new(),
        });
    }

    let mut successful_imports = 0;
    let mut failed_imports = 0;
    let mut imported_video_ids = Vec::new();
    let mut errors = Vec::new();

    // 设置批量进度事件发射器
    let batch_reporter = ProgressReporter::new(state.db.clone(), &state.events, &event_id).await?;

    let total_files = file_paths.len();

    for (index, file_path) in file_paths.iter().enumerate() {
        let current_index = index + 1;
        let file_name = Path::new(file_path)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_string();

        // 更新批量进度，只显示进度信息
        batch_reporter
            .update(&format!(
                "正在导入第{current_index}个，共{total_files}个文件"
            ))
            .await;

        // 为每个文件创建独立的事件ID
        let file_event_id = format!("{event_id}_file_{index}");

        // 从文件名生成标题（去掉扩展名）
        let title = file_name.clone();

        // 调用现有的单文件导入函数
        match import_external_video(
            state.clone(),
            file_event_id,
            file_path.clone(),
            title,
            room_id.clone(),
        )
        .await
        {
            Ok(video) => {
                imported_video_ids.push(video.id);
                successful_imports += 1;
                log::info!("批量导入成功: {} (ID: {})", file_path, video.id);
            }
            Err(e) => {
                let error_msg = format!("导入失败 {file_path}: {e}");
                errors.push(error_msg.clone());
                failed_imports += 1;
                log::error!("批量导入失败: {error_msg}");
            }
        }
    }

    // 完成批量导入
    let result_msg = if failed_imports == 0 {
        format!("批量导入完成：成功导入{successful_imports}个文件")
    } else {
        format!("批量导入完成：成功{successful_imports}个，失败{failed_imports}个")
    };
    batch_reporter
        .finish(failed_imports == 0, &result_msg)
        .await;

    // 发送通知消息
    state
        .db
        .new_message("批量视频导入完成", &result_msg)
        .await?;

    Ok(BatchImportResult {
        successful_imports,
        failed_imports,
        imported_video_ids,
        errors,
    })
}

// 查询当前导入进度
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_import_progress(
    state: state_type!(),
) -> Result<Option<serde_json::Value>, String> {
    // 查询进行中的FLV转换任务
    let all_tasks = state.db.get_tasks().await.map_err(|e| e.to_string())?;

    // 查找状态为 "pending" 或 "running" 的 import_flv_conversion 任务
    for task in &all_tasks {
        if task.task_type == "import_flv_conversion"
            && (task.status == "pending" || task.status == "running")
        {
            // 解析任务元数据
            let metadata: serde_json::Value =
                serde_json::from_str(&task.metadata).unwrap_or_default();

            return Ok(Some(serde_json::json!({
                "task_id": task.id,
                "file_name": metadata.get("file_name").and_then(|v| v.as_str()).unwrap_or("未知文件"),
                "file_size": metadata.get("file_size").and_then(serde_json::Value::as_u64).unwrap_or(0),
                "message": task.message,
                "status": task.status,
                "created_at": task.created_at
            })));
        }
    }

    Ok(None)
}

#[cfg(test)]
mod material_range_tests {
    use super::*;

    #[test]
    fn material_source_retains_measured_placements_and_reads_legacy_rows() {
        use crate::database::video::MaterialSource;
        let legacy: MaterialSource =
            serde_json::from_str(r#"{"ranges":[{"start":5.0,"end":15.0}],"local_offset":2}"#)
                .unwrap();
        assert!(legacy.timing.is_empty());
        let timing = ffmpeg::ClipTiming {
            source: ffmpeg::Range {
                start: 3.95,
                end: 11.72,
            },
            offset: 7.733333,
        };
        assert_eq!(timing.map_millis(3949), None);
        assert_eq!(timing.map_millis(3950), Some(7733));
        assert_eq!(timing.map_millis(5000), Some(8783));
        assert_eq!(timing.map_millis(11720), None);
        let source = MaterialSource {
            ranges: vec![timing.source.clone()],
            local_offset: 2,
            timing: vec![timing],
        };
        let decoded: MaterialSource =
            serde_json::from_str(&serde_json::to_string(&source).unwrap()).unwrap();
        assert_eq!(decoded.timing[0].offset, 7.733333);
        assert_eq!(decoded.ranges[0].start, 3.95);
    }
}

#[cfg(test)]
mod subtitle_encoding_tests {
    use super::*;

    const ASS: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\
        [V4+ Styles]\nStyle: Default,Arial,48,&H00FFFFFF\n\
        [Events]\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,字幕\\N第二行\n";

    #[test]
    fn srt_input_snapshots_content_and_style_and_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let source = video.with_extension("srt");
        let original = "1\n00:00:00,000 --> 00:00:01,000\nOriginal\n";
        std::fs::write(&source, original).unwrap();
        let path;
        {
            let input =
                prepare_subtitle_encoding_input(&video, "FontName=Arial,FontSize=24".to_string())
                    .unwrap();
            path = input.path.clone();
            std::fs::write(&source, "Later edits").unwrap();
            assert_ne!(input.path, source);
            assert_eq!(std::fs::read_to_string(&input.path).unwrap(), original);
            assert_eq!(input.force_style, "FontName=Arial,FontSize=24");
        }
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(source).unwrap(), "Later edits");
    }

    #[test]
    fn srt_rejects_missing_and_empty_input_before_enqueuing() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        assert!(prepare_subtitle_encoding_input(&video, String::new()).is_err());
        std::fs::write(video.with_extension("srt"), " \n").unwrap();
        assert!(prepare_subtitle_encoding_input(&video, String::new()).is_err());
    }

    #[test]
    fn ass_validation_rejects_missing_sections_empty_events_nul_and_oversized_documents() {
        assert!(scan_ass_document(ASS).unwrap().has_required_structure);
        assert!(
            scan_ass_document(&format!("\u{feff}{ASS}"))
                .unwrap()
                .has_required_structure
        );
        for invalid in [
            "",
            "[Script Info]\n[V4+ Styles]\n[Events]",
            "[Script Info]\n[V4+ Styles]\nStyle: Default,Arial\n[Events]",
            "[Script Info]\n[V4+ Styles]\n[Events]\nStyle: Default,Arial\nDialogue: example",
            "[Script Info]\n[V4+ Styles]\nStyle : Default,Arial\n[Events]\nDialogue: example",
            " \u{feff}[Script Info]\n[V4+ Styles]\nStyle: A\n[Events]\nDialogue: example",
        ] {
            assert!(
                !scan_ass_document(invalid).unwrap().has_required_structure,
                "{invalid}"
            );
        }
        assert!(scan_ass_document(&format!("{ASS}\0")).is_err());
        assert!(scan_ass_document(&" ".repeat(MAX_ASS_DOCUMENT_BYTES + 1)).is_err());
    }

    #[test]
    fn ass_font_name_uses_style_format_order_and_ignores_other_sections() {
        let standard = "[Script Info]\nFontname: Wrong\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default, Microsoft YaHei, 48\n[Events]\n";
        assert_eq!(
            scan_ass_document(standard).unwrap().primary_font,
            Some("Microsoft YaHei")
        );
        let reordered =
            "[V4+ Styles]\nFormat: Fontsize,Name,Fontname\nStyle: 48,Default,思源黑体\n";
        assert_eq!(
            scan_ass_document(reordered).unwrap().primary_font,
            Some("思源黑体")
        );
        for invalid in [
            "[V4+ Styles]\nStyle: Default,Arial,48",
            "[V4+ Styles]\nFormat: Name,Fontsize\nStyle: Default,48",
            "[V4+ Styles]\nFormat: Name,Fontname\nStyle: Default, ",
        ] {
            assert_eq!(scan_ass_document(invalid).unwrap().primary_font, None);
        }
    }

    #[test]
    fn ass_export_uses_first_valid_font_across_repeated_formats_and_sections() {
        let ass = "\u{feff}\u{feff} [script INFO] \r\n\
            [V4+ Styles]\nFormat: Fontname\nFormat: Name, Size\nStyle: Wrong, 12\n\
            fOrMaT: Name, FONTNAME , Size\nStyle: Missing\nStyle: Empty, , 12\n\
            [Events]\nFormat: Fontname\nStyle: Wrong\nDialogue: example\n\
            [v4+ sTYLES]\n  sTyLe: Default,  思源 黑体  , 48\n\
            Format: Fontname\nStyle: Later";
        assert_eq!(ass_export_font_name(ass).unwrap(), "思源 黑体");
    }

    #[test]
    fn ass_export_checks_size_before_nul_even_after_finding_a_font() {
        let mut ass = ASS.replace("Style:", "Format: Name, Fontname\nStyle:");
        ass.push_str(&"x".repeat(MAX_ASS_DOCUMENT_BYTES - ass.len()));
        assert_eq!(ass_export_font_name(&ass).unwrap(), "Arial");
        ass.pop();
        ass.push('\0');
        assert_eq!(
            ass_export_font_name(&ass).unwrap_err(),
            "ASS 字幕文件不能包含 NUL 字符"
        );
        ass.push('x');
        assert_eq!(
            ass_export_font_name(&ass).unwrap_err(),
            "ASS 字幕文件不能超过 8 MiB"
        );
    }
}

#[cfg(all(test, feature = "headless"))]
mod queued_subtitle_tests {
    use super::*;
    use crate::{
        config::Config,
        database::{credentials::CredentialCipher, Database},
        events::EventBus,
        mcp::McpServer,
        recorder_manager::RecorderManager,
        task::{Task, TaskManager, TaskManagerConfig, TaskPriority},
        webhook::poster::{WebhookConfig, WebhookPoster},
    };
    use std::sync::Arc;
    use tokio::sync::RwLock;

    async fn fixture(dir: &Path, capacity: usize, start_scheduler: bool) -> State {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE videos (
                id INTEGER PRIMARY KEY, room_id TEXT, cover TEXT, file TEXT,
                note TEXT, length INTEGER, size INTEGER, status INTEGER, bvid TEXT,
                title TEXT, desc TEXT, tags TEXT, area INTEGER, created_at TEXT, platform TEXT,
                live_id TEXT DEFAULT '', source TEXT DEFAULT '', duration REAL DEFAULT 0,
                needs_project INTEGER DEFAULT 0
            );
            CREATE TABLE tasks (
                id TEXT PRIMARY KEY, type TEXT, status TEXT, message TEXT,
                metadata TEXT, created_at TEXT
            );
            INSERT INTO videos (id, room_id, cover, file, note, length, size, status, bvid, title, desc, tags, area, created_at, platform)
                VALUES (1, 'room', '', 'clip.mp4', '', 1, 0, 0, '', '', '', '', 0, '', 'bilibili');",
        ).execute(&pool).await.unwrap();
        std::fs::write(
            dir.join("clip.srt"),
            "1\n00:00:00,000 --> 00:00:01,000\nOriginal\n",
        )
        .unwrap();
        let events = EventBus::new();
        let db = Arc::new(Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            events.clone(),
        ));
        let config: Config = serde_json::from_value(json!({
            "output": dir, "cache": dir,
            "live_start_notify": false, "live_end_notify": false,
            "clip_notify": false, "post_notify": false,
        }))
        .unwrap();
        let config = Arc::new(RwLock::new(config));
        let mut task_manager = TaskManager::with_config(TaskManagerConfig {
            max_queue_size: capacity,
            check_interval_ms: 5,
            ..Default::default()
        });
        if start_scheduler {
            task_manager.start();
        }
        let task_manager = Arc::new(task_manager);
        let webhook_poster = WebhookPoster::new(WebhookConfig::default()).unwrap();
        let recorder_manager = Arc::new(RecorderManager::new(
            events.clone(),
            db.clone(),
            config.clone(),
            task_manager.clone(),
            dir.to_path_buf(),
            webhook_poster.clone(),
        ));
        State {
            mcp_server: Arc::new(McpServer::default()),
            agent: Default::default(),
            temp_storage: crate::temp_storage::TempStorage::new().unwrap(),
            db,
            config,
            webhook_poster,
            recorder_manager,
            task_manager,
            resource_dir: dir.to_path_buf(),
            events,
            readonly: false,
        }
    }

    #[tokio::test]
    async fn consecutive_submissions_return_pending_jobs_and_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        // Submission must return even when the scheduler is stopped.
        let state = fixture(dir.path(), 2, false).await;
        for id in ["first", "second"] {
            let task = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                encode_video_subtitle(state.clone(), id.into(), 1, String::new(), None),
            )
            .await
            .expect("submission must return without running the job")
            .unwrap();
            assert_eq!(task.id, id);
            assert_eq!(task.status, "pending");
            assert_eq!(state.db.get_task(id).await.unwrap().status, "pending");
        }
        assert_eq!(state.task_manager.queue_size().await, 2);
        cancel(state.clone(), "second".into()).await.unwrap();
        assert_eq!(state.task_manager.queue_size().await, 1);
        assert_eq!(
            state.db.get_task("second").await.unwrap().status,
            "cancelled"
        );
        // Repeated cancellation is harmless; it must not affect the first job.
        cancel(state.clone(), "second".into()).await.unwrap();
        assert_eq!(state.task_manager.queue_size().await, 1);
        assert_eq!(state.db.get_task("first").await.unwrap().status, "pending");
        cancel(state, "first".into()).await.unwrap();
    }

    #[tokio::test]
    async fn subtitle_submission_snapshots_resolution_and_rejects_invalid_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 2, false).await;
        let settings = crate::project::RenderSettings {
            resolution: crate::project::RenderResolution::Original,
            ..crate::project::RenderSettings::default()
        };
        let task = encode_video_subtitle(
            state.clone(),
            "portrait".into(),
            1,
            String::new(),
            Some(settings.clone()),
        )
        .await
        .unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&task.metadata).unwrap();
        assert_eq!(
            metadata["render_settings"],
            serde_json::to_value(&settings).unwrap()
        );
        let invalid = crate::project::RenderSettings {
            bitrate_kbps: 0,
            ..settings
        };
        assert!(encode_video_subtitle(
            state.clone(),
            "invalid".into(),
            1,
            String::new(),
            Some(invalid)
        )
        .await
        .is_err());
        assert!(state.db.get_task("invalid").await.is_err());
        cancel(state, "portrait".into()).await.unwrap();
    }

    #[tokio::test]
    async fn subtitle_generation_rejected_upfront_leaves_no_pending_task() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        // A missing video fails before the task row exists.
        assert!(generate_video_subtitle_inner(
            &state,
            "missing".into(),
            404,
            PowerLiveOverrides::default()
        )
        .await
        .is_err());
        // So does an unknown subtitle generator.
        state.config.write().await.subtitle_generator_type = "unknown".into();
        assert!(generate_video_subtitle_inner(
            &state,
            "unknown".into(),
            1,
            PowerLiveOverrides::default()
        )
        .await
        .is_err());
        assert!(state.db.get_tasks().await.unwrap().is_empty());
    }

    async fn subtitle_reporter(state: &State) -> ProgressReporter {
        let task = state
            .db
            .generate_task("generate_video_subtitle", "", r#"{"video_id":1}"#)
            .await
            .unwrap();
        ProgressReporter::new(state.db.clone(), &state.events, &task.id)
            .await
            .unwrap()
    }

    fn generated_subtitle() -> GenerateResult {
        GenerateResult {
            generator_type: SubtitleGeneratorType::Whisper,
            subtitle_id: "remote-id".into(),
            subtitle_content: srtparse::from_str("1\n00:00:00,000 --> 00:00:01,000\nNew\n\n")
                .unwrap(),
        }
    }

    #[tokio::test]
    async fn subtitle_success_replaces_the_srt_and_commits_metadata_before_finish() {
        use crate::events::{AppEvent, DataChange};
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let path = dir.path().join("clip.srt");
        // An in-place truncate would change what a reader of the old file sees.
        let reader = std::fs::File::open(&path).unwrap();
        let reporter = subtitle_reporter(&state).await;
        let mut events = state.events.subscribe();
        let generated = generated_subtitle();
        let expected = generated.to_srt();
        let saved = run_subtitle_generation(&state, &reporter, 1, async { Ok(generated) })
            .await
            .unwrap();
        assert_eq!(saved, expected);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert!(std::io::read_to_string(reader)
            .unwrap()
            .contains("Original"));
        let row = state.db.get_task(&reporter.event_id).await.unwrap();
        assert_eq!(row.status, "success");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&row.metadata).unwrap(),
            json!({"video_id": 1, "task_id": "remote-id", "service": "whisper"})
        );
        assert!(matches!(
            events.recv().await.unwrap(),
            AppEvent::DataChanged(DataChange::Tasks)
        ));
        assert!(matches!(
            events.recv().await.unwrap(),
            AppEvent::ProgressFinished { id, success: true, message } if id == row.id && message == row.message
        ));
    }

    #[tokio::test]
    async fn subtitle_publish_failure_propagates_and_only_announces_failure() {
        use crate::events::{AppEvent, DataChange};
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let reporter = subtitle_reporter(&state).await;
        // Fail the final rename (even as root), not creation of the staged file.
        let path = dir.path().join("clip.srt");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut events = state.events.subscribe();
        let error =
            run_subtitle_generation(&state, &reporter, 1, async { Ok(generated_subtitle()) })
                .await
                .unwrap_err();
        assert!(error.contains("写入字幕文件失败") && error.contains("clip.srt"));
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let row = state.db.get_task(&reporter.event_id).await.unwrap();
        assert_eq!(row.status, "failed");
        assert!(row.message.contains(&error));
        assert_eq!(row.metadata, r#"{"video_id":1}"#);
        assert!(matches!(
            events.recv().await.unwrap(),
            AppEvent::DataChanged(DataChange::Tasks)
        ));
        assert!(matches!(
            events.recv().await.unwrap(),
            AppEvent::ProgressFinished { id, success: false, message } if id == row.id && message == row.message
        ));
    }

    #[tokio::test]
    async fn cancelled_subtitle_cannot_replace_old_srt_or_announce_completion() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let reporter = subtitle_reporter(&state).await;
        assert!(state
            .db
            .cancel_task_if_active(&reporter.event_id)
            .await
            .unwrap());
        let mut events = state.events.subscribe();
        for result in [Ok(generated_subtitle()), Err("transcription failed".into())] {
            let error = run_subtitle_generation(&state, &reporter, 1, async { result })
                .await
                .unwrap_err();
            assert_eq!(error, "字幕生成任务已取消");
        }
        let row = state.db.get_task(&reporter.event_id).await.unwrap();
        assert_eq!(row.status, "cancelled");
        assert_eq!(row.metadata, r#"{"video_id":1}"#);
        assert!(std::fs::read_to_string(dir.path().join("clip.srt"))
            .unwrap()
            .contains("Original"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), events.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn dropping_inline_transcription_closes_its_own_task() {
        use crate::events::{AppEvent, DataChange};
        use tokio::time::{timeout, Duration};
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let reporter = subtitle_reporter(&state).await;
        let mut events = state.events.subscribe();
        let job = run_subtitle_generation(&state, &reporter, 1, std::future::pending());
        assert!(timeout(Duration::from_millis(10), job).await.is_err());
        assert!(matches!(
            timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap(),
            AppEvent::DataChanged(DataChange::Tasks)
        ));
        let row = state.db.get_task(&reporter.event_id).await.unwrap();
        assert_eq!(row.status, "cancelled");
        assert!(timeout(Duration::from_millis(10), events.recv())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn queue_full_marks_submission_failed_instead_of_leaving_it_pending() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        encode_video_subtitle(state.clone(), "first".into(), 1, String::new(), None)
            .await
            .unwrap();
        assert_eq!(
            encode_video_subtitle(state.clone(), "overflow".into(), 1, String::new(), None)
                .await
                .unwrap_err(),
            "Queue is full"
        );
        let rejected = state.db.get_task("overflow").await.unwrap();
        assert_eq!(rejected.status, "failed");
        assert_eq!(rejected.message, "加入压制队列失败: Queue is full");
        assert_eq!(state.task_manager.queue_size().await, 1);
        cancel(state, "first".into()).await.unwrap();
    }

    #[tokio::test]
    async fn queue_rejection_preserves_already_finished_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        state
            .task_manager
            .add_task(Task::new_with_default_priority("held".into(), async {
                Ok(())
            }))
            .await
            .unwrap();
        for status in ["cancelled", "success", "failed"] {
            let task = state
                .db
                .generate_task("export_project", "", "{}")
                .await
                .unwrap();
            assert!(state
                .db
                .finish_active_task(&task.id, status, "original", None)
                .await
                .unwrap());
            let error = state
                .task_manager
                .enqueue_recorded(&state.db, &task.id, "加入导出队列失败", async {
                    Ok(())
                })
                .await
                .unwrap_err();
            assert_eq!(error, "Queue is full");
            let stored = state.db.get_task(&task.id).await.unwrap();
            assert_eq!(stored.status, status);
            assert_eq!(stored.message, "original");
        }
    }

    #[tokio::test]
    async fn cancelling_pending_and_running_tasks_closes_result_without_failure_progress() {
        use crate::{
            events::{AppEvent, DataChange},
            task::TaskStatus,
        };
        use tokio::{
            sync::oneshot,
            time::{timeout, Duration},
        };

        for running in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), 1, running).await;
            let task = state
                .db
                .generate_task("clip_range", "waiting", "{}")
                .await
                .unwrap();
            let (started_tx, started_rx) = oneshot::channel();
            let (result_tx, result_rx) = oneshot::channel();
            state
                .task_manager
                .add_task(Task::new(
                    task.id.clone(),
                    TaskPriority::Normal,
                    async move {
                        started_tx.send(()).unwrap();
                        let result = std::future::pending::<Result<(), String>>().await;
                        let _ = result_tx.send(result);
                        Ok(())
                    },
                ))
                .await
                .unwrap();
            if running {
                timeout(Duration::from_secs(1), started_rx)
                    .await
                    .unwrap()
                    .unwrap();
            }
            let mut events = state.events.subscribe();

            cancel(state.clone(), task.id.clone()).await.unwrap();

            assert_eq!(
                state.db.get_task(&task.id).await.unwrap().status,
                "cancelled"
            );
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Cancelled)
            );
            assert!(timeout(Duration::from_secs(1), result_rx)
                .await
                .expect("dropping the task must unblock its result receiver")
                .is_err());
            assert!(matches!(
                timeout(Duration::from_secs(1), events.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                AppEvent::DataChanged(DataChange::Tasks)
            ));
            assert!(
                timeout(Duration::from_millis(10), events.recv())
                    .await
                    .is_err(),
                "cancellation must refresh tasks without publishing failure progress"
            );
        }
    }

    #[tokio::test]
    async fn clip_completion_is_persisted_before_its_only_finish_event() {
        use crate::events::{AppEvent, DataChange};
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        for error in [None, Some("cut failed")] {
            let task = state
                .db
                .generate_task("clip_range", "", "{}")
                .await
                .unwrap();
            let reporter = ProgressReporter::new(state.db.clone(), &state.events, &task.id)
                .await
                .unwrap();
            for status in ["pending", "processing"] {
                state
                    .db
                    .update_task(&task.id, status, "", None)
                    .await
                    .unwrap();
                let deletion = crate::handlers::task::delete_task(state.clone(), &task.id).await;
                assert_eq!(
                    deletion.unwrap_err(),
                    crate::database::DatabaseError::TaskNotFinished.to_string()
                );
                assert_eq!(state.db.get_task(&task.id).await.unwrap().status, status);
            }
            let mut events = state.events.subscribe();
            let result = error.map_or(Ok(()), |error| Err(error.to_string()));
            reporter.finish_task("切片", &result).await.unwrap();
            assert!(reporter.finish_task("切片", &result).await.is_err());
            assert!(matches!(
                events.recv().await.unwrap(),
                AppEvent::DataChanged(DataChange::Tasks)
            ));
            assert!(
                matches!(events.recv().await.unwrap(), AppEvent::ProgressFinished { id, success, .. } if id == task.id && success == error.is_none())
            );
            assert_eq!(
                state.db.get_task(&task.id).await.unwrap().status,
                if error.is_none() { "success" } else { "failed" }
            );
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), events.recv())
                    .await
                    .is_err()
            );
            crate::handlers::task::delete_task(state.clone(), &task.id)
                .await
                .unwrap();
            assert!(state.db.get_task(&task.id).await.is_err());
        }
    }

    fn clip_params() -> ClipRangeParams {
        serde_json::from_value(json!({
            "title": "Clip", "note": "", "cover": "", "platform": "bilibili",
            "room_id": "room", "live_id": "live", "ranges": [],
            "danmu": false, "local_offset": 0, "fix_encoding": false,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn clip_request_distinguishes_cancelled_tasks_from_unexpected_worker_drops() {
        use tokio::time::{timeout, Duration};

        for cancelled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), 1, false).await;
            let request_state = state.clone();
            let request = tokio::spawn(async move {
                clip_range(request_state, "clip-request".into(), clip_params()).await
            });
            timeout(Duration::from_secs(3), async {
                while state.task_manager.queue_size().await == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("clip request must enqueue before cancellation");

            if cancelled {
                cancel(state.clone(), "clip-request".into()).await.unwrap();
            } else {
                // Drop the worker without a persisted cancellation, as with an
                // unexpected worker exit. This must remain a visible failure.
                state
                    .task_manager
                    .cancel_task("clip-request")
                    .await
                    .unwrap();
            }

            let error = timeout(Duration::from_secs(1), request)
                .await
                .expect("clip request must unblock when its worker is dropped")
                .unwrap()
                .unwrap_err();
            assert_eq!(
                error,
                if cancelled {
                    "切片任务已取消"
                } else {
                    "切片任务失败"
                }
            );
            assert_eq!(
                state.db.get_task("clip-request").await.unwrap().status,
                if cancelled { "cancelled" } else { "failed" }
            );
        }
    }

    #[tokio::test]
    async fn clip_range_rejected_by_a_full_queue_is_marked_failed() {
        use tokio::time::{timeout, Duration};

        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let first_state = state.clone();
        let first = tokio::spawn(clip_range(first_state, "first".into(), clip_params()));
        timeout(Duration::from_secs(3), async {
            while state.task_manager.queue_size().await == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("first clip request must occupy the queue");

        assert_eq!(
            clip_range(state.clone(), "overflow".into(), clip_params())
                .await
                .unwrap_err(),
            "Queue is full"
        );
        let rejected = state.db.get_task("overflow").await.unwrap();
        assert_eq!(rejected.status, "failed");
        assert_eq!(rejected.message, "加入队列失败: Queue is full");

        cancel(state.clone(), "first".into()).await.unwrap();
        timeout(Duration::from_secs(1), first)
            .await
            .expect("cancelled clip request must unblock")
            .unwrap()
            .unwrap_err();
    }

    #[tokio::test]
    async fn auto_generate_updates_preserve_settings_and_reject_without_mutation() {
        use crate::handlers::config::update_auto_generate;
        use crate::project::{EncodingPriority, RenderSettings, VideoCodec};

        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let path = dir.path().join("config.toml");
        state.config.write().await.config_path = path.to_string_lossy().into_owned();
        let selected = RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 16_000,
            resolution: crate::project::RenderResolution::Original,
        };
        update_auto_generate(state.clone(), true, true, Some(selected.clone()))
            .await
            .unwrap();
        update_auto_generate(state.clone(), false, false, None)
            .await
            .unwrap();
        let before = state.config.read().await.auto_generate.clone();
        assert_eq!(before.render_settings, selected);
        assert!(!before.enabled && !before.encode_danmu);
        let saved = std::fs::read(&path).unwrap();
        for bitrate_kbps in [0, 499, 100_001] {
            let invalid = RenderSettings {
                bitrate_kbps,
                ..selected.clone()
            };
            let error = update_auto_generate(state.clone(), true, true, Some(invalid.clone()))
                .await
                .unwrap_err();
            assert_eq!(error, invalid.validate().unwrap_err());
            assert_eq!(state.config.read().await.auto_generate, before);
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }
        let loaded = Config::load(&path, dir.path(), dir.path()).unwrap();
        assert_eq!(loaded.auto_generate, before);
        // A save error must also leave the active settings untouched.
        state.config.write().await.config_path = dir.path().to_string_lossy().into_owned();
        assert!(update_auto_generate(state.clone(), true, true, None)
            .await
            .is_err());
        assert_eq!(state.config.read().await.auto_generate, before);
    }

    #[tokio::test]
    async fn whole_clip_settings_are_validated_before_queueing_and_saved_in_metadata() {
        use crate::project::RenderSettings;
        use crate::recorder_manager::GenerateWholeClipParams;

        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        for bitrate_kbps in [0, 499, 100_001] {
            let invalid = RenderSettings {
                bitrate_kbps,
                ..RenderSettings::default()
            };
            let error = crate::handlers::recorder::generate_whole_clip(
                state.clone(),
                false,
                "bilibili".into(),
                "room".into(),
                "parent".into(),
                None,
                None,
                Some(invalid.clone()),
            )
            .await
            .unwrap_err();
            assert_eq!(error, invalid.validate().unwrap_err());
            assert!(state.db.get_tasks().await.unwrap().is_empty());
            assert_eq!(state.task_manager.queue_size().await, 0);
            assert!(state
                .recorder_manager
                .generate_whole_clip(
                    None,
                    GenerateWholeClipParams {
                        encode_danmu: false,
                        platform: "bilibili".into(),
                        room_id: "room".into(),
                        parent_id: "parent".into(),
                        selected_live_ids: None,
                        output_name: None,
                        render_settings: Some(invalid),
                    }
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("500"));
        }
        let settings = RenderSettings::default();
        let task = crate::handlers::recorder::generate_whole_clip(
            state.clone(),
            false,
            "bilibili".into(),
            "room".into(),
            "parent".into(),
            None,
            None,
            Some(settings.clone()),
        )
        .await
        .unwrap();
        let stored = state.db.get_task(&task.id).await.unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&stored.metadata).unwrap();
        assert_eq!(
            metadata["render_settings"],
            serde_json::to_value(settings).unwrap()
        );
        assert_eq!(state.task_manager.queue_size().await, 1);
        cancel(state, task.id).await.unwrap();
    }

    #[tokio::test]
    async fn whole_clip_worker_reports_failure_on_the_submitted_task() {
        use crate::events::AppEvent;
        use tokio::time::{timeout, Duration};

        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, true).await;
        let mut events = state.events.subscribe();
        // Platform parsing happens in the worker, before it needs a recording.
        let task = crate::handlers::recorder::generate_whole_clip(
            state.clone(),
            false,
            "unknown".into(),
            "room".into(),
            "parent".into(),
            Some(vec!["part".into()]),
            Some("output".into()),
            None,
        )
        .await
        .unwrap();
        let (id, success, message) = timeout(Duration::from_secs(3), async {
            loop {
                if let AppEvent::ProgressFinished {
                    id,
                    success,
                    message,
                } = events.recv().await.unwrap()
                {
                    break (id, success, message);
                }
            }
        })
        .await
        .expect("the queued worker must publish its result");
        assert_eq!(id, task.id);
        assert!(!success);
        assert_eq!(message, "素材生成失败: Invalid platform type: unknown");
        let stored = state.db.get_task(&id).await.unwrap();
        assert_eq!(stored.status, "failed");
        assert_eq!(stored.message, message);
        assert_eq!(stored.metadata, task.metadata);
    }

    #[tokio::test]
    async fn whole_clip_rejected_by_a_full_queue_is_marked_failed() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        encode_video_subtitle(state.clone(), "first".into(), 1, String::new(), None)
            .await
            .unwrap();

        let error = crate::handlers::recorder::generate_whole_clip(
            state.clone(),
            false,
            "bilibili".into(),
            "room".into(),
            "parent".into(),
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error, "Queue is full");
        let tasks = state.db.get_tasks().await.unwrap();
        let whole_clip = tasks
            .iter()
            .find(|task| task.task_type == "generate_whole_clip")
            .expect("the rejected whole clip task is still recorded");
        assert_eq!(whole_clip.status, "failed");
        assert_eq!(whole_clip.message, "加入队列失败: Queue is full");
        cancel(state, "first".into()).await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_preserves_committed_result_while_worker_is_still_running() {
        use crate::task::TaskStatus;
        use tokio::{
            sync::oneshot,
            time::{timeout, Duration},
        };

        for status in ["success", "failed"] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), 1, true).await;
            let task = state
                .db
                .generate_task("encode_video_subtitle", "waiting", "{}")
                .await
                .unwrap();
            let task_id = task.id.clone();
            let worker_db = state.db.clone();
            let (committed_tx, committed_rx) = oneshot::channel();
            let (release_tx, release_rx) = oneshot::channel();
            state
                .task_manager
                .add_task(Task::new(
                    task.id.clone(),
                    TaskPriority::Normal,
                    async move {
                        worker_db
                            .update_task(&task_id, status, "finished", Some("{\"finished\":true}"))
                            .await
                            .unwrap();
                        committed_tx.send(()).unwrap();
                        // Hold the worker after the terminal DB commit, reproducing the
                        // window before the scheduler removes its running handle.
                        release_rx.await.unwrap();
                        if status == "failed" {
                            Err("encode failed".to_string())
                        } else {
                            Ok(())
                        }
                    },
                ))
                .await
                .unwrap();
            timeout(Duration::from_secs(1), committed_rx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Running)
            );
            let mut events = state.events.subscribe();

            cancel(state.clone(), task.id.clone()).await.unwrap();

            let row = state.db.get_task(&task.id).await.unwrap();
            assert_eq!(row.status, status);
            assert_eq!(row.message, "finished");
            assert_eq!(row.metadata, "{\"finished\":true}");
            assert_eq!(
                state.task_manager.get_task_status(&task.id).await,
                Some(TaskStatus::Running)
            );
            assert!(
                timeout(Duration::from_millis(10), events.recv())
                    .await
                    .is_err(),
                "ignored cancellation must not publish cancelled progress"
            );
            release_tx
                .send(())
                .expect("completed worker must not be aborted");
            let expected = if status == "failed" {
                TaskStatus::Failed("encode failed".into())
            } else {
                TaskStatus::Completed
            };
            timeout(Duration::from_secs(1), async {
                while state.task_manager.get_task_status(&task.id).await != Some(expected.clone()) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn cancelling_an_unmanaged_task_does_not_claim_it_was_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), 1, false).await;
        let task = state
            .db
            .generate_task("upload_procedure", "working", "{}")
            .await
            .unwrap();
        assert!(cancel(state.clone(), task.id.clone()).await.is_err());
        assert_eq!(state.db.get_task(&task.id).await.unwrap().status, "pending");
    }
}
