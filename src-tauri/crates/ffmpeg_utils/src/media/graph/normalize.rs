//! Only the converter for a changed file stream may restart. The shared
//! graph must retain its trim counters, overlay frames and concat timeline.
use super::{util, DecodedFrame};
use crate::audio::AudioFormat;
use crate::media::audio_encoder::fixed_format_filter;
use ffmpeg_next::{self as ffmpeg, ffi, filter, frame, Rational};

pub(super) struct InputNormalizer {
    input: DecodedFrame,
    graph: filter::Graph,
}

type Submit<'a> = dyn FnMut(DecodedFrame) -> Result<(), String> + 'a;

pub(super) fn feed(
    current: &mut Option<InputNormalizer>,
    frame: DecodedFrame,
    template: &DecodedFrame,
    base: Rational,
    rate: Rational,
    submit: &mut Submit<'_>,
) -> Result<(), String> {
    if let Some(converter) = current {
        if converter.input.matches_format(&frame)? {
            return converter.push(frame, submit);
        }
        // Flush delayed resampler samples even when returning to passthrough.
        converter.drain(submit)?;
        *current = None;
    }
    if template.matches_format(&frame)? {
        return submit(frame);
    }
    let converter = InputNormalizer::new(&frame, template, base, rate)?;
    current.insert(converter).push(frame, submit)
}

impl InputNormalizer {
    fn new(
        input: &DecodedFrame,
        template: &DecodedFrame,
        base: Rational,
        rate: Rational,
    ) -> Result<Self, String> {
        let (source, sink, spec) = match (input, template) {
            (DecodedFrame::Video(from), DecodedFrame::Video(to)) => {
                ("buffer", "buffersink", video_filter(from, to)?)
            }
            (DecodedFrame::Audio(_), DecodedFrame::Audio(to)) => (
                "abuffer",
                "abuffersink",
                fixed_format_filter(&AudioFormat::from_frame(to)?)?,
            ),
            _ => return Err("共享图输入类型发生变化".into()),
        };
        let mut graph = filter::Graph::new();
        unsafe { (*graph.as_mut_ptr()).nb_threads = 1 };
        graph
            .add(
                &filter::find(source).ok_or("缺少格式转换输入滤镜")?,
                "in",
                &input.buffer_args(base, rate)?,
            )
            .map_err(|e| util::error("创建格式转换输入失败", e))?;
        graph
            .add(
                &filter::find(sink).ok_or("缺少格式转换输出滤镜")?,
                "out",
                "",
            )
            .map_err(|e| util::error("创建格式转换输出失败", e))?;
        graph
            .output("in", 0)
            .and_then(|p| p.input("out", 0))
            .and_then(|p| p.parse(&spec))
            .and_then(|_| graph.validate())
            .map_err(|e| util::error("配置共享图输入格式转换失败", e))?;
        Ok(Self {
            input: input.reference()?,
            graph,
        })
    }

    fn push(&mut self, frame: DecodedFrame, submit: &mut Submit<'_>) -> Result<(), String> {
        let mut source = self.graph.get("in").ok_or("格式转换输入不存在")?;
        match frame {
            DecodedFrame::Video(f) => source.source().add(&f),
            DecodedFrame::Audio(f) => source.source().add(&f),
        }
        .map_err(|e| util::error("提交格式转换帧失败", e))?;
        self.pull(submit)
    }

    pub(super) fn drain(&mut self, submit: &mut Submit<'_>) -> Result<(), String> {
        self.graph
            .get("in")
            .ok_or("格式转换输入不存在")?
            .source()
            .flush()
            .map_err(|e| util::error("结束格式转换输入失败", e))?;
        self.pull(submit)
    }

    fn pull(&mut self, submit: &mut Submit<'_>) -> Result<(), String> {
        let mut sink = self.graph.get("out").ok_or("格式转换输出不存在")?;
        loop {
            let mut frame = match self.input {
                DecodedFrame::Video(_) => DecodedFrame::Video(frame::Video::empty()),
                DecodedFrame::Audio(_) => DecodedFrame::Audio(frame::Audio::empty()),
            };
            let result = match &mut frame {
                DecodedFrame::Video(f) => sink.sink().frame(f),
                DecodedFrame::Audio(f) => sink.sink().frame(f),
            };
            match result {
                Ok(()) => submit(frame)?,
                Err(ffmpeg::Error::Eof) => return Ok(()),
                Err(e) if util::again(e) => return Ok(()),
                Err(e) => return Err(util::error("读取格式转换帧失败", e)),
            }
        }
    }
}

fn video_filter(from: &frame::Video, to: &frame::Video) -> Result<String, String> {
    // Fit the new display aspect into the original pixel grid, including
    // anamorphic sources. VideoSar has already resolved missing ratios.
    let sar = to.aspect_ratio();
    let aspect = f64::from(from.width()) / f64::from(from.height())
        * f64::from(from.aspect_ratio())
        / f64::from(sar);
    let (w, h) = (to.width(), to.height());
    let width = (f64::from(h) * aspect).round().clamp(1., f64::from(w)) as u32;
    let height = (f64::from(w) / aspect).round().clamp(1., f64::from(h)) as u32;
    let pixel = to.format().descriptor().ok_or("视频像素格式无效")?.name();
    let target = unsafe { &*to.as_ptr() };
    let space = target.colorspace as i32;
    let range = target.color_range as i32;
    // FFmpeg 6 accepts matrix names rather than numeric IDs for scale.
    let matrix = match target.colorspace {
        ffi::AVColorSpace::AVCOL_SPC_BT709 => ":out_color_matrix=bt709",
        ffi::AVColorSpace::AVCOL_SPC_BT470BG | ffi::AVColorSpace::AVCOL_SPC_SMPTE170M => {
            ":out_color_matrix=bt601"
        }
        ffi::AVColorSpace::AVCOL_SPC_SMPTE240M => ":out_color_matrix=smpte240m",
        ffi::AVColorSpace::AVCOL_SPC_BT2020_NCL => ":out_color_matrix=bt2020",
        _ => "",
    };
    Ok(format!(
        "scale={width}:{height}{matrix}:out_range={range},format=pix_fmts={pixel},\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar={}/{}:max=2147483647,\
         setparams=colorspace={space}:range={range}",
        sar.numerator(),
        sar.denominator()
    ))
}
