//! Shared audio filter endpoints. Each pipeline builds its own filter chain.

use std::ffi::{c_char, CStr};

use ffmpeg_next::{ffi, filter, frame};

use super::{native_error, AudioFormat};

pub(super) fn describe_layout(layout: &ffi::AVChannelLayout) -> Result<String, String> {
    let describe = |buffer: &mut [c_char]| {
        // SAFETY: the layout stays live and FFmpeg writes at most the supplied
        // buffer size, returning the required length if the text was truncated.
        let length =
            unsafe { ffi::av_channel_layout_describe(layout, buffer.as_mut_ptr(), buffer.len()) };
        usize::try_from(length).map_err(|_| "无法描述音频声道布局")
    };
    let mut description = vec![0; 256];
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

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg_next::{format, ChannelLayout};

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
}
