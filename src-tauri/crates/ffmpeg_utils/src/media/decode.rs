//! Demand-fed decoders for complex graphs. Only requested inputs are read;
//! pending frames from other streams of the same demuxer have a fixed bound.
use super::{audio, util, video, video_clock::VideoClock, video_sar::VideoSar, MediaInput};
use crate::audio::{AudioClock, AudioFormat, FinalFlacFrame};
use crate::profiling as perf;
use ffmpeg_next::{self as ffmpeg, codec, ffi, filter, format, frame, media, Packet, Rational};
use std::{collections::VecDeque, sync::atomic::AtomicBool};

pub(super) enum DecodedFrame {
    Audio(frame::Audio),
    Video(frame::Video),
}
impl DecodedFrame {
    pub(super) fn as_ptr(&self) -> *const ffi::AVFrame {
        unsafe {
            match self {
                Self::Audio(f) => f.as_ptr(),
                Self::Video(f) => f.as_ptr(),
            }
        }
    }
    pub(super) fn as_mut_ptr(&mut self) -> *mut ffi::AVFrame {
        unsafe {
            match self {
                Self::Audio(f) => f.as_mut_ptr(),
                Self::Video(f) => f.as_mut_ptr(),
            }
        }
    }
    pub(super) fn reference(&self) -> Result<Self, String> {
        let mut result = match self {
            Self::Audio(_) => Self::Audio(frame::Audio::empty()),
            Self::Video(_) => Self::Video(frame::Video::empty()),
        };
        let status = unsafe { ffi::av_frame_ref(result.as_mut_ptr(), self.as_ptr()) };
        if status < 0 {
            return Err(util::error(
                "引用滤镜输入帧失败",
                ffmpeg::Error::from(status),
            ));
        }
        Ok(result)
    }
    fn bytes(&self) -> usize {
        // Account native backing buffers rather than width*height heuristics:
        // an 8K YUV420 frame can still fit the bound, while float/planar formats
        // may use more than eight bytes per pixel.
        unsafe {
            let frame = &*self.as_ptr();
            let mut total = frame
                .buf
                .iter()
                .filter(|p| !p.is_null())
                .fold(0usize, |n, p| n.saturating_add((**p).size));
            for index in 0..frame.nb_extended_buf.max(0) as usize {
                let buffer = *frame.extended_buf.add(index);
                if !buffer.is_null() {
                    total = total.saturating_add((*buffer).size);
                }
            }
            total
        }
    }
    pub(super) fn matches_format(&self, other: &Self) -> Result<bool, String> {
        Ok(match (self, other) {
            (Self::Audio(a), Self::Audio(b)) => {
                AudioFormat::from_frame(a)?.matches(&AudioFormat::from_frame(b)?)
            }
            (Self::Video(a), Self::Video(b)) => unsafe {
                a.width() == b.width()
                    && a.height() == b.height()
                    && a.format() == b.format()
                    && a.aspect_ratio() == b.aspect_ratio()
                    && (*a.as_ptr()).colorspace == (*b.as_ptr()).colorspace
                    && (*a.as_ptr()).color_range == (*b.as_ptr()).color_range
            },
            _ => false,
        })
    }
    pub(super) fn rotation(&self) -> Option<[i32; 9]> {
        match self {
            Self::Video(frame) => frame
                .side_data(frame::side_data::Type::DisplayMatrix)
                .and_then(|data| crate::video_frame::display_matrix(data.data())),
            Self::Audio(_) => None,
        }
    }
    pub(super) fn buffer_args(&self, base: Rational, rate: Rational) -> Result<String, String> {
        match self {
            Self::Audio(f) => audio::buffer_args(f).map(|(_, args)| args),
            Self::Video(f) => {
                let buffer = filter::find("buffer").ok_or("缺少 buffer 滤镜")?;
                let args = video::buffer_args(f, base, rate, &buffer);
                // Only complex graphs pass alpha mode to the buffer source.
                #[cfg(bsr_ffmpeg_9_0)]
                if crate::video_frame::filter_has_option(&buffer, c"alpha_mode") {
                    let mut args = args;
                    args.push_str(&format!(":alpha_mode={}", unsafe {
                        (*f.as_ptr()).alpha_mode as i32
                    }));
                    return Ok(args);
                }
                Ok(args)
            }
        }
    }
}

enum Decoder {
    Audio(codec::decoder::Audio, AudioClock),
    Video(codec::decoder::Video, VideoClock),
}
pub(super) struct GraphDecoder {
    decoder: Decoder,
    pub(super) input: usize,
    pub(super) stream: usize,
    pub(super) base: Rational,
    pub(super) rate: Rational,
    pub(super) rotation: Option<[i32; 9]>,
    pub(super) template: Option<DecodedFrame>,
    sar: VideoSar,
    overlay: Option<video::OverlayScaler>,
    pending: VecDeque<DecodedFrame>,
    pending_bytes: usize,
    packets: VecDeque<Packet>,
    packet_bytes: usize,
    final_flac_frame: Option<FinalFlacFrame>,
    input_ended: bool,
    draining: bool,
    pub(super) eof: bool,
}
impl GraphDecoder {
    pub(super) fn new(
        input: usize,
        stream: &format::stream::Stream<'_>,
        source: &MediaInput,
        context: &format::context::Input,
    ) -> Result<Self, String> {
        let base = stream.time_base();
        let parameters = stream.parameters();
        let decoder = util::open_decoder(parameters, base, source)?;
        if perf::enabled() {
            perf::annotate(
                &format!(
                    "decoder_{input}_{stream_index}",
                    stream_index = stream.index()
                ),
                || unsafe {
                    let context = &*decoder.as_ptr();
                    format!(
                        "thread_count={}, active_thread_type={}",
                        context.thread_count, context.active_thread_type
                    )
                },
            );
        }
        let mut rate = Rational(0, 1);
        let mut rotation = None;
        let mut overlay = None;
        let decoder = match stream.parameters().medium() {
            media::Type::Audio => Decoder::Audio(
                decoder
                    .audio()
                    .map_err(|e| util::error("音频图解码器错误", e))?,
                AudioClock::new(),
            ),
            media::Type::Video => {
                rate = unsafe {
                    ffi::av_guess_frame_rate(
                        context.as_ptr().cast_mut(),
                        stream.as_ptr().cast_mut(),
                        std::ptr::null_mut(),
                    )
                }
                .into();
                rotation = stream
                    .side_data()
                    .find(|s| s.kind() == ffmpeg::packet::side_data::Type::DisplayMatrix)
                    .and_then(|s| crate::video_frame::display_matrix(s.data()));
                if let Some(filter) = &source.overlay_filter {
                    // Rotate before fitting the canvas, not again in the shared graph.
                    overlay = Some(video::OverlayScaler::new(filter.clone(), rotation.take()));
                }
                let decoder = decoder
                    .video()
                    .map_err(|e| util::error("视频图解码器错误", e))?;
                let clock = VideoClock::new(
                    base,
                    stream.avg_frame_rate(),
                    decoder.frame_rate().unwrap_or(Rational(0, 1)),
                    unsafe { (*context.format().as_ptr()).flags & ffi::AVFMT_NOTIMESTAMPS != 0 },
                );
                Decoder::Video(decoder, clock)
            }
            _ => return Err("复杂图仅接受音频或视频输入".into()),
        };
        Ok(Self {
            decoder,
            input,
            stream: stream.index(),
            base,
            rate,
            rotation,
            template: None,
            sar: VideoSar::default(),
            overlay,
            pending: VecDeque::new(),
            pending_bytes: 0,
            packets: VecDeque::new(),
            packet_bytes: 0,
            final_flac_frame: None,
            input_ended: false,
            draining: false,
            eof: false,
        })
    }
    pub(super) fn enqueue(
        &mut self,
        packet: &Packet,
        final_flac_frame: Option<FinalFlacFrame>,
    ) -> Result<(), String> {
        use ffmpeg::packet::{Mut, Ref};
        let bytes = self
            .packet_bytes
            .checked_add(packet.size())
            .ok_or("图输入压缩包队列溢出")?;
        if bytes > 64 * 1024 * 1024 || self.packets.len() >= 16_384 {
            return Err("复杂图同一输入的流读取速度不匹配，压缩包队列超出上限".into());
        }
        let mut copy = Packet::empty();
        let result = unsafe { ffi::av_packet_ref(copy.as_mut_ptr(), packet.as_ptr()) };
        if result < 0 {
            return Err(util::error(
                "引用图输入压缩包失败",
                ffmpeg::Error::from(result),
            ));
        }
        self.packet_bytes = bytes;
        self.final_flac_frame = final_flac_frame;
        self.packets.push_back(copy);
        Ok(())
    }
    pub(super) fn end_input(&mut self) {
        self.input_ended = true;
    }
    /// Decode only when this binding is requested. Other streams of the same
    /// demuxer remain compressed until their own graph request arrives.
    pub(super) fn advance(&mut self, cancelled: &AtomicBool) -> Result<bool, String> {
        if self.eof {
            return Ok(false);
        }
        if self.draining {
            self.receive(cancelled)?;
            return Ok(true);
        }
        if let Some(packet) = self.packets.pop_front() {
            self.packet_bytes -= packet.size();
            self.packet(Some(&packet), cancelled)?;
            return Ok(true);
        }
        if self.input_ended {
            self.packet(None, cancelled)?;
            return Ok(true);
        }
        Ok(false)
    }
    pub(super) fn packet(
        &mut self,
        packet: Option<&Packet>,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let result = perf::measure("decode_send", || match &mut self.decoder {
            Decoder::Audio(d, _) => match packet {
                Some(p) => d.send_packet(p),
                None => d.send_eof(),
            },
            Decoder::Video(d, _) => match packet {
                Some(p) => d.send_packet(p),
                None => d.send_eof(),
            },
        });
        match result {
            Ok(()) => (),
            Err(ffmpeg::Error::Eof) if packet.is_none() => {
                self.eof = true;
                return Ok(());
            }
            Err(e) if util::again(e) => {
                self.receive(cancelled)?;
                let retry = perf::measure("decode_send", || match &mut self.decoder {
                    Decoder::Audio(d, _) => match packet {
                        Some(p) => d.send_packet(p),
                        None => d.send_eof(),
                    },
                    Decoder::Video(d, _) => match packet {
                        Some(p) => d.send_packet(p),
                        None => d.send_eof(),
                    },
                });
                retry.map_err(|e| util::error("提交复杂图解码输入失败", e))?;
            }
            Err(e) => return Err(util::error("提交复杂图解码输入失败", e)),
        }
        self.draining = packet.is_none();
        self.receive(cancelled)?;
        Ok(())
    }
    fn receive(&mut self, cancelled: &AtomicBool) -> Result<(), String> {
        loop {
            util::check(cancelled)?;
            let mut output = match self.decoder {
                Decoder::Audio(..) => DecodedFrame::Audio(frame::Audio::empty()),
                Decoder::Video(..) => DecodedFrame::Video(frame::Video::empty()),
            };
            let result = perf::measure("decode_receive", || {
                match (&mut self.decoder, &mut output) {
                    (Decoder::Audio(d, _), DecodedFrame::Audio(f)) => d.receive_frame(f),
                    (Decoder::Video(d, _), DecodedFrame::Video(f)) => d.receive_frame(f),
                    _ => unreachable!(),
                }
            });
            match result {
                Ok(()) => (),
                Err(ffmpeg::Error::Eof) => {
                    self.eof = true;
                    break;
                }
                Err(e) if util::again(e) => {
                    if self.draining {
                        return Err("复杂图解码器结束后仍要求输入".into());
                    }
                    break;
                }
                Err(e) => return Err(util::error("复杂图解码失败", e)),
            }
            match (&mut self.decoder, &mut output) {
                (Decoder::Audio(_, clock), DecodedFrame::Audio(f)) => {
                    if self
                        .final_flac_frame
                        .as_ref()
                        .is_some_and(|last| last.matches(f))
                    {
                        self.eof = true;
                    }
                    clock.normalize(f, self.base.into())?;
                    AudioFormat::from_frame(f)?
                        .adopt_unspecified_layout(f)
                        .map_err(|error| util::error("设置图输入声道失败", error))?;
                }
                (Decoder::Video(d, clock), DecodedFrame::Video(f)) => {
                    clock.set_decoder_rate(d.frame_rate().unwrap_or(Rational(0, 1)));
                    clock.normalize(f)?;
                    self.sar.normalize(f);
                    if let Some(overlay) = &mut self.overlay {
                        perf::measure("cpu_filter", || overlay.apply(f, self.base, self.rate))?;
                    }
                }
                _ => unreachable!(),
            }
            if self.template.is_none() {
                self.template = Some(output.reference()?);
            }
            let size = output.bytes();
            let bytes = self
                .pending_bytes
                .checked_add(size)
                .ok_or("图输入帧队列溢出")?;
            // A maximum-size BGRA canvas already uses 64 MiB before FFmpeg
            // padding. Admit one such frame, never a backlog over budget.
            let single_canvas = self.pending.is_empty()
                && self.overlay.is_some()
                && matches!(&output, DecodedFrame::Video(f)
                    if f.format() == format::Pixel::BGRA
                        && super::raw_video::valid_canvas(f.width(), f.height()));
            if (bytes > 64 * 1024 * 1024 && !single_canvas) || self.pending.len() >= 1024 {
                return Err("复杂图同一输入的流读取速度不匹配，帧队列超出上限".into());
            }
            self.pending_bytes = bytes;
            self.pending.push_back(output);
            // Frame threading holds a tail of decoded frames inside libavcodec.
            // Let the scheduler consume each EOF frame before receiving another,
            // keeping the pending budget independent of decoder thread count.
            if self.draining || self.eof {
                break;
            }
        }
        Ok(())
    }
    /// Audio-only empty streams can still negotiate an encoder and produce
    /// container headers. Video needs a real decoded format frame.
    pub(super) fn empty_template(&self) -> Result<Option<DecodedFrame>, String> {
        let Decoder::Audio(decoder, _) = &self.decoder else {
            return Ok(None);
        };
        if decoder.rate() == 0 || decoder.format() == format::Sample::None {
            return Ok(None);
        }
        let mut frame = frame::Audio::empty();
        frame.set_rate(decoder.rate());
        frame.set_format(decoder.format());
        unsafe {
            let result = ffi::av_channel_layout_copy(
                &mut (*frame.as_mut_ptr()).ch_layout,
                &(*decoder.as_ptr()).ch_layout,
            );
            if result < 0 {
                return Err(util::error(
                    "复制空音轨声道失败",
                    ffmpeg::Error::from(result),
                ));
            }
            if (*frame.as_ptr()).ch_layout.nb_channels == 0 {
                return Ok(None);
            }
            (*frame.as_mut_ptr()).time_base = ffi::AVRational {
                num: 1,
                den: decoder.rate() as i32,
            };
        }
        Ok(Some(DecodedFrame::Audio(frame)))
    }
    pub(super) fn pop(&mut self) -> Option<DecodedFrame> {
        let f = self.pending.pop_front()?;
        self.pending_bytes -= f.bytes();
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_frame::filter_has_option;

    #[test]
    fn audio_buffer_uses_sample_clock_and_resolves_unspecified_layout() {
        let mut frame = frame::Audio::empty();
        frame.set_format(format::Sample::F32(format::sample::Type::Planar));
        frame.set_rate(44_100);
        assert!(audio::buffer_args(&frame).is_err());
        unsafe { (*frame.as_mut_ptr()).ch_layout.nb_channels = 2 };
        let expected = "time_base=1/44100:sample_rate=44100:sample_fmt=fltp:channel_layout=stereo";
        assert_eq!(audio::buffer_args(&frame).unwrap().1, expected);
        assert_eq!(
            DecodedFrame::Audio(frame)
                .buffer_args(Rational(1, 1000), Rational(25, 1))
                .unwrap(),
            expected
        );
    }

    #[test]
    fn audio_buffer_requires_a_rate_and_preserves_packed_format() {
        let mut frame = frame::Audio::empty();
        frame.set_format(format::Sample::I16(format::sample::Type::Packed));
        frame.set_channel_layout(ffmpeg::ChannelLayout::MONO);
        assert!(audio::buffer_args(&frame).is_err());
        frame.set_rate(48_000);
        assert_eq!(
            audio::buffer_args(&frame).unwrap().1,
            "time_base=1/48000:sample_rate=48000:sample_fmt=s16:channel_layout=mono"
        );
    }

    #[test]
    fn video_buffer_preserves_metadata_and_only_complex_graphs_pass_alpha() {
        crate::metadata::initialize().unwrap();
        let buffer = filter::find("buffer").unwrap();
        let mut frame = frame::Video::empty();
        frame.set_width(720);
        frame.set_height(576);
        frame.set_format(format::Pixel::BGRA);
        unsafe {
            let raw = &mut *frame.as_mut_ptr();
            raw.sample_aspect_ratio = Rational(16, 15).into();
            raw.colorspace = ffi::AVColorSpace::AVCOL_SPC_BT709;
            raw.color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
            #[cfg(bsr_ffmpeg_9_0)]
            {
                raw.alpha_mode = ffi::AVAlphaMode::AVALPHA_MODE_PREMULTIPLIED;
            }
        }
        let base = Rational(1, 90_000);
        let rate = Rational(30_000, 1001);
        let mut expected = format!(
            "video_size=720x576:pix_fmt={}:time_base=1/90000:pixel_aspect=16/15:frame_rate=30000/1001",
            ffi::AVPixelFormat::AV_PIX_FMT_BGRA as i32
        );
        if filter_has_option(&buffer, c"colorspace") {
            expected.push_str(":colorspace=1");
        }
        if filter_has_option(&buffer, c"range") {
            expected.push_str(":range=2");
        }
        assert_eq!(video::buffer_args(&frame, base, rate, &buffer), expected);
        #[cfg(bsr_ffmpeg_9_0)]
        if filter_has_option(&buffer, c"alpha_mode") {
            expected.push_str(&format!(
                ":alpha_mode={}",
                ffi::AVAlphaMode::AVALPHA_MODE_PREMULTIPLIED as i32
            ));
        }
        assert_eq!(
            DecodedFrame::Video(frame).buffer_args(base, rate).unwrap(),
            expected
        );
    }

    #[test]
    fn video_buffer_defaults_invalid_sar_and_omits_invalid_rate() {
        crate::metadata::initialize().unwrap();
        let buffer = filter::find("buffer").unwrap();
        let mut frame = frame::Video::empty();
        let base = Rational(1, 1000);
        for invalid in [
            Rational(0, 1),
            Rational(1, 0),
            Rational(-1, 2),
            Rational(2, -1),
        ] {
            unsafe { (*frame.as_mut_ptr()).sample_aspect_ratio = invalid.into() };
            let args = video::buffer_args(&frame, base, Rational(25, 1), &buffer);
            assert!(args.contains(":pixel_aspect=1/1:frame_rate=25/1"));

            unsafe { (*frame.as_mut_ptr()).sample_aspect_ratio = Rational(4, 3).into() };
            let args = video::buffer_args(&frame, base, invalid, &buffer);
            assert!(args.split(':').any(|arg| arg == "pixel_aspect=4/3"));
            assert!(!args.contains("frame_rate="));
        }
    }
}
