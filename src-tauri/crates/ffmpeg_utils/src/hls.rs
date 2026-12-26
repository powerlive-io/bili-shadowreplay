//! Stream-copy a live input into an event HLS playlist. The demuxer can be
//! interrupted by the recording switch; outputs remain alive to finish the
//! last segment before the caller closes the playlist.

use std::{
    ffi::CString,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use ffmpeg_next::{self as ffmpeg, codec, ffi, format, media, Dictionary, Packet, Rational};

use crate::{
    audio::remux::AudioPacketClock,
    discontinuity::{Clock, InputClock},
    metadata::{initialize, run_media},
    output::NativeOutput,
    path_str,
};

mod objects;
pub use objects::HlsObjectStore;

/// Remux one downloaded TS or initialized fMP4 fragment before it reaches the
/// recording backend. Keep the source packet clock across segment boundaries.
pub async fn audio_segment_ts(init: Vec<u8>, media: Vec<u8>) -> Result<Vec<u8>, String> {
    run_media(move |cancelled| {
        let mut input = crate::metadata::open_segment_bytes(init, media, cancelled.clone())?;
        let index = crate::audio::audio_stream(&input).ok_or("纯音频录制需要输入包含音轨")?;
        let stream = input.stream(index).ok_or("找不到录制音轨")?;
        let base = stream.time_base();
        let temp = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
        let mut mux = NativeOutput::new(temp.path(), "mpegts", cancelled.clone())?;
        let mut out = mux
            .output
            .add_stream(ffmpeg::encoder::find(codec::Id::None))
            .map_err(|e| e.to_string())?;
        out.set_parameters(stream.parameters());
        out.set_time_base(base);
        unsafe { (*(*out.as_mut_ptr()).codecpar).codec_tag = 0 };
        let mut options = Dictionary::new();
        options.set("mpegts_copyts", "1");
        mux.output
            .write_header_with(options)
            .map_err(|e| e.to_string())?;
        let out_base = mux.output.stream(0).ok_or("找不到输出音轨")?.time_base();
        let mut wrote_audio = false;
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("录制已取消".into());
            }
            let mut packet = Packet::empty();
            match packet.read(&mut input) {
                Ok(()) => (),
                Err(ffmpeg::Error::Eof) => break,
                Err(e) => return Err(e.to_string()),
            }
            if packet.stream() == index {
                packet.rescale_ts(base, out_base);
                packet.set_stream(0);
                packet.set_position(-1);
                packet
                    .write_interleaved(&mut mux.output)
                    .map_err(|e| e.to_string())?;
                wrote_audio = true;
            }
        }
        if !wrote_audio {
            return Err("录制分片没有音频数据".into());
        }
        mux.output.write_trailer().map_err(|e| e.to_string())?;
        mux.close()?;
        std::fs::read(temp.path()).map_err(|e| e.to_string())
    })
    .await
}

#[derive(Debug, Clone, Default)]
pub struct HlsRecordingOptions {
    pub audio_only: bool,
    pub ipv4_only: bool,
    pub user_agent: Option<String>,
    pub http_headers: Vec<(String, String)>,
    pub read_timeout: Option<Duration>,
}

const INPUT_OPEN: &str = "打开录制输入失败:";
const INPUT_READ: &str = "读取录制数据失败:";

/// Only classify the primary error, never the native diagnostics appended to it.
/// Muxer and output failures are not evidence against a live source.
pub fn recording_input_failure_stage(error: &str) -> Option<&'static str> {
    if error.starts_with(INPUT_OPEN) {
        Some("input_open")
    } else if error.starts_with(INPUT_READ) {
        Some("input_read")
    } else {
        None
    }
}

/// Record the automatically selected video/audio streams, omitting subtitles.
/// Disabling `enabled` stops input I/O and finishes the current segment. Dropping
/// this future instead cancels all I/O; the blocking worker still owns its files.
pub async fn record_to_hls(
    source: &str,
    playlist: &Path,
    segment_pattern: &Path,
    options: HlsRecordingOptions,
    enabled: Arc<AtomicBool>,
) -> Result<(), String> {
    let source = source.to_owned();
    let playlist = playlist.to_owned();
    let segment_pattern = segment_pattern.to_owned();
    run_media(move |cancelled| {
        record_sync(
            &source,
            Destination::Files(&playlist, &segment_pattern),
            options,
            enabled,
            cancelled,
        )
    })
    .await
}

/// Record directly to `playlist.m3u8` and numbered `.ts` objects, without local
/// output files. The store runs only on the native blocking worker. An existing
/// event playlist is read from the same store to resume numbering.
///
/// Disabling `enabled` finishes the pending segment; dropping the future cancels
/// backend I/O and discards unpublished data. See [`HlsObjectStore`] for limits.
pub async fn record_to_hls_objects(
    source: &str,
    store: Arc<dyn HlsObjectStore>,
    options: HlsRecordingOptions,
    enabled: Arc<AtomicBool>,
) -> Result<(), String> {
    let source = source.to_owned();
    run_media(move |cancelled| {
        record_sync(
            &source,
            Destination::Objects(store),
            options,
            enabled,
            cancelled,
        )
    })
    .await
}

enum Destination<'a> {
    Files(&'a Path, &'a Path),
    Objects(Arc<dyn HlsObjectStore>),
}

fn record_sync(
    source: &str,
    destination: Destination<'_>,
    options: HlsRecordingOptions,
    enabled: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
) -> Result<(), String> {
    initialize()?;
    if !enabled.load(Ordering::Acquire) {
        return Ok(());
    }
    let audio_only = options.audio_only;
    let input_options = input_dictionary(source, options)?;
    let input_cancel = cancelled.clone();
    let input_enabled = enabled.clone();
    let mut input = match format::input_with_interrupt_and_dictionary(
        source,
        move || input_cancel.load(Ordering::Acquire) || !input_enabled.load(Ordering::Acquire),
        input_options,
    ) {
        Ok(input) => input,
        Err(_) if !enabled.load(Ordering::Acquire) && !cancelled.load(Ordering::Acquire) => {
            return Ok(())
        }
        Err(error) => return Err(format!("{INPUT_OPEN} {error}")),
    };
    let chosen = select_streams(&input, audio_only)?;
    let (mut output, mut routes) = destination.open(&input, chosen, cancelled.clone())?;
    let mux_flags = unsafe { (*output.output.format().as_ptr()).flags };
    let mut input_clock = InputClock::default();
    let read_result = loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("录制已取消".into());
        }
        if !enabled.load(Ordering::Acquire) {
            break Ok(());
        }
        let mut packet = Packet::empty();
        match packet.read(&mut input) {
            Ok(()) => (),
            Err(ffmpeg::Error::Eof) => break Ok(()),
            Err(_) if !enabled.load(Ordering::Acquire) && !cancelled.load(Ordering::Acquire) => {
                break Ok(())
            }
            Err(ffmpeg::Error::Other { errno }) if errno == ffi::EAGAIN => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(error) => break Err(format!("{INPUT_READ} {error}")),
        }
        let Some(route) = routes.get_mut(packet.stream()).and_then(Option::as_mut) else {
            continue;
        };
        route.prepare_packet(&mut packet, &mut input_clock, &output.output, mux_flags)?;
        output.write_packet(&packet)?;
    };
    if cancelled.load(Ordering::Acquire) {
        return Err("录制已取消".into());
    }
    // A read failure leaves the local muxer writable. Publish its pending tail
    // before reporting that failure so a reconnect can append without reusing it.
    let trailer_result = output.write_trailer();
    let close_result = output.close();
    read_result?;
    trailer_result?;
    close_result
}

fn input_dictionary(
    source: &str,
    options: HlsRecordingOptions,
) -> Result<Dictionary<'static>, String> {
    CString::new(source).map_err(|_| "录制地址包含 NUL".to_string())?;
    let mut input_options = Dictionary::new();
    if options.ipv4_only {
        input_options.set("local_addr", "0.0.0.0");
    }
    if let Some(timeout) = options.read_timeout {
        input_options.set(
            "rw_timeout",
            &timeout.as_micros().min(i64::MAX as u128).to_string(),
        );
    }
    if let Some(agent) = options.user_agent {
        CString::new(agent.as_str()).map_err(|_| "User-Agent 包含 NUL".to_string())?;
        input_options.set("user_agent", &agent);
    }
    if !options.http_headers.is_empty() {
        let mut headers = String::new();
        for (name, value) in options.http_headers {
            headers.push_str(&name);
            headers.push_str(": ");
            headers.push_str(&value);
            headers.push_str("\r\n");
        }
        CString::new(headers.as_str()).map_err(|_| "HTTP 请求头包含 NUL".to_string())?;
        input_options.set("headers", &headers);
    }
    Ok(input_options)
}

fn select_streams(
    input: &format::context::Input,
    audio_only: bool,
) -> Result<[Option<usize>; 2], String> {
    let audio = crate::audio::audio_stream(input);
    if audio_only && audio.is_none() {
        return Err("纯音频录制需要输入包含音轨".into());
    }
    let video = if audio_only {
        None
    } else {
        select_video(input)
    };
    Ok([video, audio])
}

impl Destination<'_> {
    fn open(
        self,
        input: &format::context::Input,
        chosen: [Option<usize>; 2],
        cancelled: Arc<AtomicBool>,
    ) -> Result<(objects::RecordingOutput, Vec<Option<Route>>), String> {
        let origin = unsafe { (*input.as_ptr()).start_time };
        let (playlist, segment_pattern, store) = match self {
            Self::Files(playlist, pattern) => (playlist, path_str(pattern)?, None),
            Self::Objects(store) => (
                Path::new(objects::PLAYLIST_URL),
                objects::SEGMENT_URL,
                Some(store),
            ),
        };
        let native = NativeOutput::new(playlist, "hls", cancelled.clone())?;
        let mut output = objects::RecordingOutput::new(native, store, cancelled);
        // fftools' default mux delay gives MPEG-TS the same initial PCR/PTS margin.
        unsafe { (*output.output.as_mut_ptr()).max_delay = 700_000 };
        output.output.set_metadata(input.metadata().to_owned());
        let mut routes: Vec<Option<Route>> = (0..input.nb_streams()).map(|_| None).collect();
        for index in chosen.into_iter().flatten() {
            let stream = input.stream(index).ok_or("录制输入流不存在")?;
            routes[index] = Some(Route::add_stream(&stream, &mut output.output, origin)?);
        }
        if routes.iter().all(Option::is_none) {
            return Err("录制输入没有可复制的音视频流".into());
        }
        let mut mux_options = Dictionary::new();
        mux_options.set("hls_time", "4");
        mux_options.set("hls_list_size", "0");
        mux_options.set("hls_playlist_type", "event");
        mux_options.set("hls_flags", "append_list+omit_endlist");
        mux_options.set("hls_segment_filename", segment_pattern);
        output.write_header(mux_options)?;
        Ok((output, routes))
    }
}

struct Route {
    output_index: usize,
    input_base: Rational,
    parameters: codec::Parameters,
    offset: i64,
    clock: Clock,
    last_dts: Option<i64>,
    audio_clock: Option<AudioPacketClock>,
}

impl Route {
    fn add_stream(
        stream: &format::stream::Stream<'_>,
        output: &mut format::context::Output,
        origin: i64,
    ) -> Result<Self, String> {
        let input_base = stream.time_base();
        if input_base.numerator() <= 0 || input_base.denominator() <= 0 {
            return Err("录制输入时基无效".into());
        }
        let parameters = stream.parameters().clone();
        let mut target = output
            .add_stream(ffmpeg::encoder::find(codec::Id::None))
            .map_err(|error| format!("创建录制输出流失败: {error}"))?;
        target.set_parameters(parameters.clone());
        target.set_time_base(input_base);
        target.set_metadata(stream.metadata().to_owned());
        unsafe {
            (*(*target.as_mut_ptr()).codecpar).codec_tag = 0;
            (*target.as_mut_ptr()).avg_frame_rate = (*stream.as_ptr()).avg_frame_rate;
            (*target.as_mut_ptr()).disposition = (*stream.as_ptr()).disposition;
        }
        let offset = if origin == ffi::AV_NOPTS_VALUE {
            0
        } else {
            unsafe {
                ffi::av_rescale_q(
                    origin.checked_neg().ok_or("录制时间戳溢出")?,
                    ffi::AVRational {
                        num: 1,
                        den: ffi::AV_TIME_BASE,
                    },
                    input_base.into(),
                )
            }
        };
        Ok(Self {
            output_index: target.index(),
            input_base,
            parameters,
            offset,
            clock: Clock::default(),
            last_dts: None,
            audio_clock: (stream.parameters().medium() == media::Type::Audio)
                .then(AudioPacketClock::new),
        })
    }

    fn prepare_packet(
        &mut self,
        packet: &mut Packet,
        input_clock: &mut InputClock,
        output: &format::context::Output,
        mux_flags: i32,
    ) -> Result<(), String> {
        if let Some(pts) = packet.pts() {
            packet.set_pts(Some(pts.checked_add(self.offset).ok_or("录制时间戳溢出")?));
        }
        if let Some(dts) = packet.dts() {
            packet.set_dts(Some(dts.checked_add(self.offset).ok_or("录制时间戳溢出")?));
        }
        // FLV clock resets can also appear as a forward 2^32 ms wrap. Rebase
        // both tracks before audio rescaling and HLS keyframe duration checks.
        self.clock.correct(packet, self.input_base, input_clock)?;
        let output_base = output
            .stream(self.output_index)
            .ok_or("录制输出流不存在")?
            .time_base();
        match self.audio_clock.as_mut() {
            Some(clock) => clock.rescale(packet, self.input_base, output_base, &self.parameters)?,
            None => packet.rescale_ts(self.input_base, output_base),
        }
        packet.set_stream(self.output_index);
        packet.set_position(-1);
        crate::output::repair_packet_dts(packet, mux_flags, &mut self.last_dts, "录制 DTS 溢出")
    }
}

fn select_video(input: &format::context::Input) -> Option<usize> {
    input
        .streams()
        .filter_map(|stream| unsafe {
            let raw = &*stream.as_ptr();
            if stream.parameters().medium() != media::Type::Video
                || raw.discard == ffi::AVDiscard::AVDISCARD_ALL
            {
                return None;
            }
            let score = if raw.disposition & ffi::AV_DISPOSITION_ATTACHED_PIC != 0 {
                1
            } else {
                i64::from((*raw.codecpar).width) * i64::from((*raw.codecpar).height)
                    + if raw.event_flags & ffi::AVSTREAM_EVENT_FLAG_NEW_PACKETS != 0 {
                        100_000_000
                    } else {
                        0
                    }
                    + if raw.disposition & ffi::AV_DISPOSITION_DEFAULT != 0 {
                        5_000_000
                    } else {
                        0
                    }
            };
            Some((stream.index(), score))
        })
        .fold(None, |best: Option<(usize, i64)>, candidate| {
            if best.is_none_or(|(_, score)| candidate.1 > score) {
                Some(candidate)
            } else {
                best
            }
        })
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests;
