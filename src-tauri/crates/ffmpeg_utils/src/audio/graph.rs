//! Shared audio filter endpoints. Each pipeline builds its own filter chain.

use std::ffi::{c_char, CStr};

use ffmpeg_next::{ffi, filter, frame};

use super::{native_error, AudioFormat};

pub(super) fn describe_layout(layout: &ffi::AVChannelLayout) -> Result<String, String> {
    describe_channel_layout(layout, "无法描述音频声道布局")
}

pub(crate) fn describe_channel_layout(
    layout: &ffi::AVChannelLayout,
    describe_error: &str,
) -> Result<String, String> {
    describe_layout_with_capacity(layout, describe_error, 256)
}

fn describe_layout_with_capacity(
    layout: &ffi::AVChannelLayout,
    describe_error: &str,
    capacity: usize,
) -> Result<String, String> {
    let describe = |buffer: &mut [c_char]| {
        // SAFETY: the layout stays live and FFmpeg writes at most the supplied
        // buffer size, returning the required length if the text was truncated.
        let length =
            unsafe { ffi::av_channel_layout_describe(layout, buffer.as_mut_ptr(), buffer.len()) };
        usize::try_from(length).map_err(|_| describe_error)
    };
    let mut description = vec![0; capacity];
    let length = describe(&mut description)?;
    if length >= description.len() {
        description.resize(length + 1, 0);
        describe(&mut description)?;
    }
    // SAFETY: a successful description in a nonempty buffer is NUL-terminated.
    unsafe { CStr::from_ptr(description.as_ptr()) }
        .to_str()
        .map(str::to_owned)
        .map_err(|error| error.to_string())
}

pub(super) fn with_buffers(
    frame: &frame::Audio,
    format: &AudioFormat,
    input_error: &str,
    output_error: &str,
) -> Result<filter::Graph, String> {
    let layout = describe_layout(&format.layout)?;
    let mut graph = filter::Graph::new();
    // SAFETY: the graph is newly allocated and owns no filters yet.
    unsafe {
        (*graph.as_mut_ptr()).nb_threads = 1;
    }
    graph
        .add(
            &filter::find("abuffer").ok_or("FFmpeg 缺少 abuffer 滤镜")?,
            "in",
            &format!(
                "time_base=1/{0}:sample_rate={0}:sample_fmt={1}:channel_layout={layout}",
                frame.rate(),
                frame.format().name()
            ),
        )
        .map_err(|error| native_error(input_error, error))?;
    graph
        .add(
            &filter::find("abuffersink").ok_or("FFmpeg 缺少 abuffersink 滤镜")?,
            "out",
            "",
        )
        .map_err(|error| native_error(output_error, error))?;
    Ok(graph)
}

pub(super) fn configure(
    mut graph: filter::Graph,
    filters: &str,
    parse_error: &str,
    validate_error: &str,
) -> Result<filter::Graph, String> {
    graph
        .output("in", 0)
        .and_then(|parser| parser.input("out", 0))
        .and_then(|parser| parser.parse(filters))
        .map_err(|error| native_error(parse_error, error))?;
    graph
        .validate()
        .map_err(|error| native_error(validate_error, error))?;
    Ok(graph)
}

/// Return the raw submission status because each pipeline handles EOF differently.
pub(super) fn submit_frame(
    graph: &mut filter::Graph,
    format: &AudioFormat,
    frame: &mut frame::Audio,
    missing_input: &str,
) -> Result<i32, String> {
    format
        .adopt_unspecified_layout(frame)
        .map_err(|error| native_error("复制音频声道失败", error))?;
    let mut source = graph.get("in").ok_or(missing_input)?;
    // SAFETY: the graph owns the live abuffer source. KEEP_REF lets FFmpeg
    // take its own reference without consuming the caller's frame.
    Ok(unsafe {
        ffi::av_buffersrc_add_frame_flags(
            source.as_mut_ptr(),
            frame.as_mut_ptr(),
            ffi::AV_BUFFERSRC_FLAG_KEEP_REF as i32,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg_next::{format, ChannelLayout};

    #[test]
    fn layout_description_grows_to_fit_the_terminator() {
        // SAFETY: initialize a fresh stereo layout and release it after the last borrow.
        let mut layout = unsafe { std::mem::zeroed() };
        unsafe { ffi::av_channel_layout_default(&mut layout, 2) };
        let name = describe_layout_with_capacity(&layout, "layout", "stereo".len());
        unsafe { ffi::av_channel_layout_uninit(&mut layout) };
        assert_eq!(name.unwrap(), "stereo");
    }

    #[test]
    fn single_threaded_graph_uses_the_input_sample_clock() {
        crate::metadata::initialize().unwrap();
        let mut frame = frame::Audio::empty();
        frame.set_rate(44_100);
        frame.set_format(format::Sample::I16(format::sample::Type::Packed));
        frame.set_channel_layout(ChannelLayout::STEREO);
        let format = AudioFormat::from_frame(&frame).unwrap();
        assert_eq!(describe_layout(&format.layout).unwrap(), "stereo");

        let graph = with_buffers(&frame, &format, "input", "output").unwrap();
        let mut graph = configure(graph, "aformat=sample_fmts=s16", "parse", "validate").unwrap();
        // SAFETY: the configured graph is live for this read.
        assert_eq!(unsafe { (*graph.as_mut_ptr()).nb_threads }, 1);
        let base: ffi::AVRational = graph.get("out").unwrap().sink().time_base().into();
        assert_eq!((base.num, base.den), (1, 44_100));
    }

    #[test]
    fn submit_frame_retains_input_samples() {
        crate::metadata::initialize().unwrap();
        let sample = format::Sample::I16(format::sample::Type::Packed);
        let mut frame = frame::Audio::new(sample, 1, ChannelLayout::MONO);
        frame.set_rate(44_100);
        frame.set_pts(Some(0));
        frame.plane_mut::<i16>(0)[0] = 42;
        let format = AudioFormat::from_frame(&frame).unwrap();
        let graph = with_buffers(&frame, &format, "input", "output").unwrap();
        let mut graph = configure(graph, "aformat=sample_fmts=s16", "parse", "validate").unwrap();

        let result = submit_frame(&mut graph, &format, &mut frame, "input").unwrap();
        assert_eq!(result, 0);
        assert_eq!(frame.plane::<i16>(0), &[42]);
    }
}
