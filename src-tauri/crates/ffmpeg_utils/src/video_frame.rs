//! JPEG extraction with FFmpeg's automatic video selection, accurate
//! input seek, autorotation and MJPEG format negotiation.

use std::{
    ffi::CString,
    io::Write,
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use ffmpeg_next::{self as ffmpeg, codec, ffi, filter, format, frame, Packet};

use crate::metadata::{open_bytes, open_input, open_local_input, run_media};

/// Extract the first frame at or after an input-relative timestamp. `None`
/// retains MJPEG's default rate control; `Some(2)` is the former `-q:v 2`.
pub async fn extract_jpeg(
    input: &Path,
    timestamp: f64,
    quality: Option<u32>,
) -> Result<Vec<u8>, String> {
    extract_jpeg_scaled(input, timestamp, quality, None).await
}

/// Like `extract_jpeg`, shrinking frames wider than `max_width` to it (never
/// upscaling), keeping the aspect ratio.
pub async fn extract_jpeg_scaled(
    input: &Path,
    timestamp: f64,
    quality: Option<u32>,
    max_width: Option<u32>,
) -> Result<Vec<u8>, String> {
    let timestamp = parse_timestamp(timestamp)?;
    validate_quality(quality)?;
    let input = input.to_path_buf();
    run_media(move |cancelled| extract_sync(&input, timestamp, quality, max_width, cancelled)).await
}

/// Extract up to ten input-relative samples in caller order, including duplicates.
/// The longer edge is capped even for portrait or autorotated footage. All
/// samples share one interruptible worker, input and decoder.
pub async fn extract_jpeg_previews(
    input: &Path,
    timestamps: &[f64],
    quality: Option<u32>,
    max_edge: u32,
) -> Result<Vec<Vec<u8>>, String> {
    previews(input, timestamps, quality, max_edge, false).await
}

/// Sample the first video stream as displayed at project source times, without
/// enabling manifests or network protocols. A lower-rate source may supply
/// several consecutive project frames from the same decoded picture.
pub async fn extract_local_jpeg_previews(
    input: &Path,
    timestamps: &[f64],
    quality: Option<u32>,
    max_edge: u32,
) -> Result<Vec<Vec<u8>>, String> {
    previews(input, timestamps, quality, max_edge, true).await
}

async fn previews(
    input: &Path,
    timestamps: &[f64],
    quality: Option<u32>,
    max_edge: u32,
    project: bool,
) -> Result<Vec<Vec<u8>>, String> {
    if timestamps.len() > 10 {
        return Err("一次最多提取 10 张预览图".into());
    }
    if !(2..=2048).contains(&max_edge) {
        return Err("预览图长边必须在 2 到 2048 之间".into());
    }
    validate_quality(quality)?;
    let starts = timestamps
        .iter()
        .copied()
        .map(parse_timestamp)
        .collect::<Result<Vec<_>, _>>()?;
    if starts.is_empty() {
        return Ok(Vec::new());
    }
    let input = input.to_path_buf();
    run_media(move |cancelled| {
        let open = if project {
            open_local_input
        } else {
            open_input
        };
        let input = open(&input, cancelled.clone())?;
        extract_targets(
            input,
            &starts,
            quality,
            JpegMode::Preview { max_edge, project },
            &cancelled,
        )
    })
    .await
}

#[derive(Clone, Copy)]
enum JpegMode {
    Single { max_width: Option<u32> },
    Preview { max_edge: u32, project: bool },
}

impl JpegMode {
    /// Scale before rotation. Bounding the longer edge also covers a later
    /// transpose, while the single-image API keeps its original width rule.
    fn scaled_size(self, width: u32, height: u32) -> Option<(u32, u32)> {
        match self {
            Self::Single { max_width } => {
                let limit = max_width.filter(|limit| width > *limit)?;
                let scale = f64::from(limit) / f64::from(width);
                let height = ((f64::from(height) * scale) / 2.0).round() * 2.0;
                Some((limit, height.max(2.0) as u32))
            }
            Self::Preview { max_edge, .. } if width.max(height) > max_edge => {
                let scale = f64::from(max_edge) / f64::from(width.max(height));
                let shrink =
                    |side| ((f64::from(side) * scale / 2.0).round() as u32 * 2).clamp(2, max_edge);
                Some((shrink(width), shrink(height)))
            }
            Self::Preview { .. } => None,
        }
    }
}

/// Extract a JPEG from owned recording bytes, without opening local files.
/// Supports TS, MP4/MOV, FLV and Matroska/WebM, not playlists or external references.
pub async fn extract_jpeg_from_bytes(
    data: Vec<u8>,
    timestamp: f64,
    quality: Option<u32>,
) -> Result<Vec<u8>, String> {
    let timestamp = parse_timestamp(timestamp)?;
    validate_quality(quality)?;
    run_media(move |cancelled| {
        let input = open_bytes(data, cancelled.clone())?;
        extract_input(input, timestamp, quality, None, cancelled)
    })
    .await
}

/// Save a JPEG only after extraction and all writes have succeeded. The worker
/// owns the temporary file, so cancellation cannot publish an incomplete image.
pub async fn write_jpeg(
    input: &Path,
    timestamp: f64,
    quality: Option<u32>,
    output: &Path,
) -> Result<(), String> {
    let timestamp = parse_timestamp(timestamp)?;
    validate_quality(quality)?;
    let input = input.to_path_buf();
    let output = output.to_path_buf();
    let target = output.clone();
    let temporary = run_media(move |cancelled| {
        let canonical_input = input.canonicalize().ok();
        if input == output
            || (canonical_input.is_some() && canonical_input == output.canonicalize().ok())
        {
            return Err("JPEG 输出不能覆盖输入媒体".into());
        }
        let data = extract_sync(&input, timestamp, quality, None, cancelled.clone())?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temporary = tempfile::Builder::new()
            .prefix(".bsr-frame-")
            .suffix(".jpg")
            .tempfile_in(parent)
            .map_err(|error| format!("创建 JPEG 临时文件失败: {error}"))?;
        temporary
            .write_all(&data)
            .map_err(|error| format!("写入 JPEG 失败: {error}"))?;
        temporary
            .flush()
            .map_err(|error| format!("写入 JPEG 失败: {error}"))?;
        check_cancelled(&cancelled)?;
        Ok(temporary)
    })
    .await?;
    // No await between receiving the worker-owned file and publishing it.
    temporary
        .persist(target)
        .map_err(|error| format!("保存 JPEG 失败: {}", error.error))?;
    Ok(())
}

fn parse_timestamp(value: f64) -> Result<i64, String> {
    if !value.is_finite() || value < 0.0 {
        return Err("视频提帧时间必须是非负有限数".into());
    }
    let argument = CString::new(value.to_string()).map_err(|error| error.to_string())?;
    let mut micros = 0;
    if unsafe { ffi::av_parse_time(&mut micros, argument.as_ptr(), 1) } < 0 || micros < 0 {
        return Err("视频提帧时间无效".into());
    }
    Ok(micros)
}

fn validate_quality(quality: Option<u32>) -> Result<(), String> {
    if quality.is_some_and(|value| !(1..=31).contains(&value)) {
        return Err("JPEG 质量必须在 1 到 31 之间".into());
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        Err("视频提帧已取消".into())
    } else {
        Ok(())
    }
}

fn native_error(context: &str, error: ffmpeg::Error) -> String {
    format!("{context}: {error}")
}

fn again(error: ffmpeg::Error) -> bool {
    matches!(error, ffmpeg::Error::Other { errno } if errno == ffmpeg::error::EAGAIN)
}

/// Match fftools' auto-video mapping for an ordinary image output, including
/// default tracks, newly seen packets, and attached cover art.
pub(crate) fn video_stream(input: &format::context::Input) -> Option<usize> {
    let mut best = None;
    let mut best_score = 0;
    for stream in input.streams() {
        if stream.parameters().medium() != ffmpeg::media::Type::Video
            || stream.discard() == ffmpeg::Discard::All
        {
            continue;
        }
        let raw = unsafe { &*stream.as_ptr() };
        let parameters = unsafe { &*stream.parameters().as_ptr() };
        // AV_CODEC_PROP_ENHANCEMENT was introduced after FFmpeg 6.1. Keep
        // references to its newer enum definitions out of the common ABI.
        let descriptor = unsafe { ffi::avcodec_descriptor_get(parameters.codec_id) };
        if codec::version() >> 16 >= 63
            && !descriptor.is_null()
            && unsafe { (*descriptor).props & (1 << 5) != 0 }
        {
            continue;
        }
        let mut score = i64::from(parameters.width) * i64::from(parameters.height);
        if raw.event_flags & ffi::AVSTREAM_EVENT_FLAG_NEW_PACKETS != 0 {
            score += 100_000_000;
        }
        if stream
            .disposition()
            .contains(format::stream::Disposition::DEFAULT)
        {
            score += 5_000_000;
        }
        if stream
            .disposition()
            .contains(format::stream::Disposition::ATTACHED_PIC)
        {
            score = 1;
        }
        if score > best_score {
            best_score = score;
            best = Some(stream.index());
        }
    }
    best
}

const MICROS: ffi::AVRational = ffi::AVRational {
    num: 1,
    den: ffi::AV_TIME_BASE,
};

fn extract_sync(
    path: &Path,
    start: i64,
    quality: Option<u32>,
    max_width: Option<u32>,
    cancelled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let input = open_input(path, cancelled.clone())?;
    extract_input(input, start, quality, max_width, cancelled)
}

fn extract_input(
    input: format::context::Input,
    start: i64,
    quality: Option<u32>,
    max_width: Option<u32>,
    cancelled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let mut images = extract_targets(
        input,
        &[start],
        quality,
        JpegMode::Single { max_width },
        &cancelled,
    )?;
    images
        .pop()
        .ok_or_else(|| "指定时间没有可提取的视频帧".into())
}

struct FrameTarget {
    slot: usize,
    start: i64,
    seek: i64,
    offset: i64,
    keyframe: Option<i64>,
}

impl FrameTarget {
    fn shares_decode(&self, next: &Self) -> bool {
        // Nearby requests don't warrant a seek/flush. On indexed media, avoid
        // decoding the same long GOP again even when the requests are sparse.
        next.start - self.start <= i64::from(ffi::AV_TIME_BASE) / 2
            || (self.keyframe.is_some() && self.keyframe == next.keyframe)
    }
}

fn indexed_keyframe(stream: &format::stream::Stream<'_>, seek: i64) -> Option<i64> {
    // SAFETY: the stream is borrowed from the live input. Copy the timestamp
    // before any further demuxer call can invalidate the index entry.
    unsafe {
        let timestamp = ffi::av_rescale_q(seek, MICROS, stream.time_base().into());
        let stream = stream.as_ptr() as *mut _;
        // A partially built index may contain only the initial keyframe. Don't
        // infer a single enormous GOP beyond the known end of that index.
        if ffi::avformat_index_get_entry_from_timestamp(stream, timestamp, ffi::AVSEEK_FLAG_ANY)
            .is_null()
        {
            return None;
        }
        let entry = ffi::avformat_index_get_entry_from_timestamp(
            stream,
            timestamp,
            ffi::AVSEEK_FLAG_BACKWARD,
        );
        entry.as_ref().map(|entry| entry.timestamp)
    }
}

fn plan_targets(
    input: &format::context::Input,
    index: usize,
    starts: &[i64],
) -> Result<Vec<FrameTarget>, String> {
    let origin = unsafe { (*input.as_ptr()).start_time };
    let origin = if origin == ffi::AV_NOPTS_VALUE {
        0
    } else {
        origin
    };
    let needs_preroll = unsafe { (*input.format().as_ptr()).flags & ffi::AVFMT_SEEK_TO_PTS == 0 }
        && input
            .streams()
            .any(|stream| unsafe { (*stream.parameters().as_ptr()).video_delay != 0 });
    let preroll = if needs_preroll {
        3 * i64::from(ffi::AV_TIME_BASE) / 23
    } else {
        0
    };
    let stream = input.stream(index).ok_or("找不到视频流")?;
    let base: ffi::AVRational = stream.time_base().into();
    if base.num <= 0 || base.den <= 0 {
        return Err("视频流时基无效".into());
    }
    let mut targets = Vec::with_capacity(starts.len());
    for (slot, &start) in starts.iter().enumerate() {
        let target = start.checked_add(origin).ok_or("视频定位时间溢出")?;
        let seek = target.checked_sub(preroll).ok_or("视频定位时间溢出")?;
        // Rescale each absolute target independently, exactly as in a single
        // extraction. Rounding a delta instead can be off by one stream tick.
        let offset = unsafe {
            ffi::av_rescale_q(
                target.checked_neg().ok_or("视频定位时间溢出")?,
                MICROS,
                base,
            )
        };
        let keyframe = if starts.len() > 1 {
            indexed_keyframe(&stream, seek)
        } else {
            None
        };
        targets.push(FrameTarget {
            slot,
            start,
            seek,
            offset,
            keyframe,
        });
    }
    targets.sort_unstable_by_key(|target| target.start);
    Ok(targets)
}

fn extract_targets(
    mut input: format::context::Input,
    starts: &[i64],
    quality: Option<u32>,
    mode: JpegMode,
    cancelled: &AtomicBool,
) -> Result<Vec<Vec<u8>>, String> {
    let project = matches!(mode, JpegMode::Preview { project: true, .. });
    let index = if project {
        // Match the stream used by the project probe and export's [i:v].
        input
            .streams()
            .find(|stream| stream.parameters().medium() == ffmpeg::media::Type::Video)
            .map(|stream| stream.index())
    } else {
        video_stream(&input)
    }
    .ok_or("媒体没有可提取的视频流")?;
    let targets = plan_targets(&input, index, starts)?;
    let Some(first) = targets.first() else {
        return Ok(Vec::new());
    };
    // FFmpeg 6's image2 seek(0) drops its only buffered image. As for a single
    // frame, a failed initial seek still allows trimming from the beginning.
    if first.start != 0 || input.format().name() != "image2" {
        let result = input.seek(first.seek, ..first.seek);
        if project && first.start > i64::from(ffi::AV_TIME_BASE) {
            // Don't fall back to decoding an entire long recording on a bad seek.
            result.map_err(|error| native_error("定位视频失败", error))?;
        }
    }
    check_cancelled(cancelled)?;
    // A preroll before the first keyframe can fail even on seekable inputs.
    // Only force a single forward pass if the underlying I/O isn't seekable.
    // SAFETY: the input owns its AVIOContext for the duration of this read.
    let seekable = unsafe {
        let io = (*input.as_ptr()).pb;
        !io.is_null() && (*io).seekable & ffi::AVIO_SEEKABLE_NORMAL != 0
    };
    let stream = input.stream(index).ok_or("找不到视频流")?;
    let base: ffi::AVRational = stream.time_base().into();
    let rotation = stream
        .side_data()
        .find(|side| side.kind() == ffmpeg::packet::side_data::Type::DisplayMatrix)
        .and_then(|side| display_matrix(side.data()));
    let rate = unsafe {
        ffi::av_guess_frame_rate(
            input.as_ptr() as *mut _,
            stream.as_ptr() as *mut _,
            ptr::null_mut(),
        )
    };
    let context = codec::context::Context::from_parameters(stream.parameters())
        .map_err(|error| native_error("初始化视频解码器失败", error))?;
    let mut decoder = context.decoder();
    decoder.set_packet_time_base(stream.time_base());
    if matches!(mode, JpegMode::Preview { .. }) {
        // Keep libavcodec's choice of frame/slice parallelism, but bound the
        // number of in-flight full-size frames instead of using all CPUs.
        unsafe {
            (*decoder.as_mut_ptr()).thread_count = 4;
            if project {
                (*decoder.as_mut_ptr()).max_pixels = 16_777_216;
            }
        }
    }
    let mut decoder = decoder
        .video()
        .map_err(|error| native_error("打开视频解码器失败", error))?;

    let mut images = vec![Vec::new(); starts.len()];
    let groups = targets.chunk_by(|a, b| !seekable || a.shares_decode(b));
    for (group_index, group) in groups.enumerate() {
        check_cancelled(cancelled)?;
        let first = &group[0];
        if group_index != 0 {
            // Never silently continue from a stale cursor if a later seek fails.
            input
                .seek(first.seek, ..first.seek)
                .map_err(|error| native_error("定位视频失败", error))?;
            decoder.flush();
        }
        let mut clock = VideoClock {
            last: None,
            duration: 1,
            base,
            rate,
            project,
        };
        let mut previous: Option<(i64, usize)> = None;
        for target in group {
            let threshold = first
                .offset
                .checked_sub(target.offset)
                .ok_or("视频定位时间溢出")?;
            if let Some((_, slot)) = previous.filter(|(through, _)| *through >= threshold) {
                images[target.slot] = images[slot].clone();
                continue;
            }
            let (through, decoded) = decode_at_or_after(
                &mut input,
                index,
                &mut decoder,
                &mut clock,
                first.offset,
                threshold,
                cancelled,
            )?;
            images[target.slot] =
                encode_frame(decoded, base, rate, rotation, quality, mode, cancelled)?;
            previous = Some((through, target.slot));
        }
    }
    Ok(images)
}

fn decode_at_or_after(
    input: &mut format::context::Input,
    index: usize,
    decoder: &mut codec::decoder::Video,
    clock: &mut VideoClock,
    offset: i64,
    threshold: i64,
    cancelled: &AtomicBool,
) -> Result<(i64, frame::Video), String> {
    let mut decoded = frame::Video::empty();
    loop {
        check_cancelled(cancelled)?;
        // Drain pending frames first, including delayed B-frames after EOF.
        // libavcodec guarantees send can make progress after receive EAGAIN.
        match decoder.receive_frame(&mut decoded) {
            Ok(()) => {
                let pts = clock.update(&mut decoded);
                // The source inspection API seeks at-or-after; the project
                // instead holds each picture for its presentation interval.
                let through = if clock.project {
                    pts.saturating_add(clock.duration - 1)
                } else {
                    pts
                };
                if through >= threshold {
                    return Ok((through, decoded));
                }
                continue;
            }
            Err(ffmpeg::Error::Eof) => return Err("指定时间没有可提取的视频帧".into()),
            Err(error) if again(error) => {}
            Err(error) => return Err(native_error("解码视频帧失败", error)),
        }
        let mut packet = Packet::empty();
        match packet.read(input) {
            Ok(()) if packet.stream() != index => continue,
            Ok(()) => {}
            Err(ffmpeg::Error::Eof) => {
                decoder
                    .send_eof()
                    .map_err(|error| native_error("结束视频解码失败", error))?;
                continue;
            }
            Err(error) => return Err(native_error("读取视频数据失败", error)),
        }
        for (timestamp, pts) in [(packet.pts(), true), (packet.dts(), false)] {
            if let Some(timestamp) = timestamp {
                let timestamp = timestamp.checked_add(offset).ok_or("视频时间戳溢出")?;
                if pts {
                    packet.set_pts(Some(timestamp));
                } else {
                    packet.set_dts(Some(timestamp));
                }
            }
        }
        decoder
            .send_packet(&packet)
            .map_err(|error| native_error("发送视频数据失败", error))?;
    }
}

struct VideoClock {
    last: Option<i64>,
    duration: i64,
    base: ffi::AVRational,
    rate: ffi::AVRational,
    project: bool,
}

impl VideoClock {
    fn update(&mut self, decoded: &mut frame::Video) -> i64 {
        let pts = decoded.timestamp().unwrap_or_else(|| {
            self.last
                .unwrap_or(-self.duration)
                .saturating_add(self.duration)
        });
        let duration = unsafe { (*decoded.as_ptr()).duration };
        self.duration = if duration > 0 {
            duration
        } else if let Some(previous) = self.last.filter(|previous| pts > *previous) {
            pts.saturating_sub(previous)
        } else if self.rate.num > 0 && self.rate.den > 0 {
            unsafe { ffi::av_rescale_q(1, ffi::av_inv_q(self.rate), self.base) }.max(1)
        } else {
            self.duration
        };
        self.last = Some(pts);
        decoded.set_pts(Some(pts));
        unsafe {
            (*decoded.as_mut_ptr()).time_base = self.base;
        }
        pts
    }
}

pub(crate) fn display_matrix(data: &[u8]) -> Option<[i32; 9]> {
    let bytes = data.get(..36)?;
    Some(std::array::from_fn(|i| {
        i32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

pub(crate) fn rotation_filters(matrix: Option<[i32; 9]>) -> Vec<String> {
    let Some(matrix) = matrix else {
        return Vec::new();
    };
    let theta = unsafe { -ffi::av_display_rotation_get(matrix.as_ptr()) }.round();
    if !theta.is_finite() {
        return Vec::new();
    }
    let theta = theta - 360.0 * (theta / 360.0 + 0.9 / 360.0).floor();
    if (theta - 90.0).abs() < 1.0 {
        vec![format!(
            "transpose={}",
            if matrix[3] > 0 {
                "cclock_flip"
            } else {
                "clock"
            }
        )]
    } else if (theta - 180.0).abs() < 1.0 {
        let mut filters = Vec::new();
        if matrix[0] < 0 {
            filters.push("hflip".into());
        }
        if matrix[4] < 0 {
            filters.push("vflip".into());
        }
        filters
    } else if (theta - 270.0).abs() < 1.0 {
        vec![format!(
            "transpose={}",
            if matrix[3] < 0 {
                "clock_flip"
            } else {
                "cclock"
            }
        )]
    } else if theta.abs() > 1.0 {
        vec![format!("rotate={theta:.6}*PI/180")]
    } else if matrix[4] < 0 {
        vec!["vflip".into()]
    } else {
        Vec::new()
    }
}

/// Predict the canvas produced by our autorotation chain. Use the actual
/// transpose decision rather than maintaining a second angle/flip parser.
/// The general rotate filter keeps its input canvas; flips and 180° do too.
pub(crate) fn rotated_dimensions(
    (width, height): (u32, u32),
    matrix: Option<[i32; 9]>,
) -> (u32, u32) {
    if rotation_filters(matrix)
        .iter()
        .any(|filter| filter.starts_with("transpose="))
    {
        (height, width)
    } else {
        (width, height)
    }
}

pub(crate) fn filter_has_option(filter: &filter::Filter, option: &std::ffi::CStr) -> bool {
    let mut class = unsafe { (*filter.as_ptr()).priv_class };
    !class.is_null()
        && unsafe {
            !ffi::av_opt_find(
                (&mut class as *mut *const ffi::AVClass).cast(),
                option.as_ptr(),
                ptr::null(),
                0,
                ffi::AV_OPT_SEARCH_FAKE_OBJ,
            )
            .is_null()
        }
}

fn encode_frame(
    mut decoded: frame::Video,
    base: ffi::AVRational,
    rate: ffi::AVRational,
    stream_rotation: Option<[i32; 9]>,
    quality: Option<u32>,
    mode: JpegMode,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, String> {
    check_cancelled(cancelled)?;
    let codec = ffmpeg::encoder::find(codec::Id::MJPEG).ok_or("FFmpeg 缺少 MJPEG 编码器")?;
    let source = filter::find("buffer").ok_or("FFmpeg 缺少 buffer 滤镜")?;
    let sink = filter::find("buffersink").ok_or("FFmpeg 缺少 buffersink 滤镜")?;
    let format = filter::find("format").ok_or("FFmpeg 缺少 format 滤镜")?;
    let full_range_option = filter_has_option(&format, c"color_ranges");
    let sar = decoded.aspect_ratio();
    let sar = if sar.numerator() > 0 && sar.denominator() > 0 {
        sar
    } else {
        ffmpeg::Rational(0, 1)
    };
    let mut args = format!(
        "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect={}/{}",
        decoded.width(),
        decoded.height(),
        unsafe { (*decoded.as_ptr()).format },
        base.num,
        base.den,
        sar.numerator(),
        sar.denominator()
    );
    if filter_has_option(&source, c"colorspace") {
        args.push_str(&format!(":colorspace={}", unsafe {
            (*decoded.as_ptr()).colorspace as i32
        }));
    }
    if filter_has_option(&source, c"range") {
        args.push_str(&format!(":range={}", unsafe {
            (*decoded.as_ptr()).color_range as i32
        }));
    }
    let rotation = decoded
        .side_data(frame::side_data::Type::DisplayMatrix)
        .and_then(|side| display_matrix(side.data()))
        .or(stream_rotation);
    let mut filters = rotation_filters(rotation);
    if let Some((width, height)) = mode.scaled_size(decoded.width(), decoded.height()) {
        filters.insert(0, format!("scale={width}:{height}:flags=lanczos"));
    }
    let pixel_formats = codec
        .video()
        .map_err(|error| native_error("读取 MJPEG 格式失败", error))?
        .formats()
        .ok_or("MJPEG 编码器未声明像素格式")?
        .filter(|format| {
            full_range_option
                || matches!(
                    format,
                    ffmpeg::format::Pixel::YUVJ420P
                        | ffmpeg::format::Pixel::YUVJ422P
                        | ffmpeg::format::Pixel::YUVJ444P
                )
        })
        .map(|format| {
            format
                .descriptor()
                .map(|descriptor| descriptor.name().to_owned())
                .ok_or("无效 MJPEG 像素格式")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if pixel_formats.is_empty() {
        return Err("MJPEG 编码器没有可用像素格式".into());
    }
    filters.push(format!(
        "format=pix_fmts={}{}",
        pixel_formats.join("|"),
        if full_range_option {
            ":color_ranges=pc"
        } else {
            ""
        }
    ));
    let mut graph = filter::Graph::new();
    unsafe {
        (*graph.as_mut_ptr()).nb_threads = 1;
    }
    graph
        .add(&source, "in", &args)
        .map_err(|error| native_error("创建视频滤镜输入失败", error))?;
    graph
        .add(&sink, "out", "")
        .map_err(|error| native_error("创建视频滤镜输出失败", error))?;
    graph
        .output("in", 0)
        .and_then(|parser| parser.input("out", 0))
        .and_then(|parser| parser.parse(&filters.join(",")))
        .map_err(|error| native_error("创建 JPEG 滤镜失败", error))?;
    graph
        .validate()
        .map_err(|error| native_error("配置 JPEG 滤镜失败", error))?;
    // The pixels have been autorotated; do not propagate an orientation to the
    // encoded output that could make another consumer rotate them a second time.
    decoded.remove_side_data(frame::side_data::Type::DisplayMatrix);
    graph
        .get("in")
        .ok_or("视频滤镜输入丢失")?
        .source()
        .add(&decoded)
        .map_err(|error| native_error("发送视频滤镜帧失败", error))?;
    let mut filtered = frame::Video::empty();
    graph
        .get("out")
        .ok_or("视频滤镜输出丢失")?
        .sink()
        .frame(&mut filtered)
        .map_err(|error| native_error("读取 JPEG 滤镜帧失败", error))?;
    check_cancelled(cancelled)?;
    let mut encoder = codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .map_err(|error| native_error("创建 JPEG 编码器失败", error))?;
    encoder.set_width(filtered.width());
    encoder.set_height(filtered.height());
    encoder.set_format(filtered.format());
    encoder.set_aspect_ratio(filtered.aspect_ratio());
    encoder.set_colorspace(filtered.color_space());
    encoder.set_color_range(filtered.color_range());
    encoder.set_color_primaries(filtered.color_primaries());
    encoder.set_color_transfer_characteristic(filtered.color_transfer_characteristic());
    encoder.set_time_base(if rate.num > 0 && rate.den > 0 {
        ffmpeg::Rational(rate.den, rate.num)
    } else {
        ffmpeg::Rational(1, 25)
    });
    unsafe {
        // A fresh thread pool for every small preview would cost more than
        // encoding it. Leave the original full-size encoder policy unchanged.
        (*encoder.as_mut_ptr()).thread_count = match mode {
            JpegMode::Single { .. } => 0,
            JpegMode::Preview { .. } => 1,
        };
        if let Some(quality) = quality {
            (*encoder.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_QSCALE as i32;
            (*encoder.as_mut_ptr()).global_quality = quality as i32 * ffi::FF_QP2LAMBDA;
        }
        (*filtered.as_mut_ptr()).quality = (*encoder.as_ptr()).global_quality;
    }
    let mut encoder = encoder
        .open_as(codec)
        .map_err(|error| native_error("打开 JPEG 编码器失败", error))?;
    filtered.set_pts(Some(0));
    encoder
        .send_frame(&filtered)
        .map_err(|error| native_error("编码 JPEG 失败", error))?;
    encoder
        .send_eof()
        .map_err(|error| native_error("结束 JPEG 编码失败", error))?;
    let mut packet = Packet::empty();
    encoder
        .receive_packet(&mut packet)
        .map_err(|error| native_error("读取 JPEG 数据失败", error))?;
    let data = packet
        .data()
        .filter(|data| !data.is_empty())
        .ok_or("JPEG 编码器没有输出图像")?
        .to_vec();
    check_cancelled(cancelled)?;
    Ok(data)
}

#[cfg(test)]
mod tests;
