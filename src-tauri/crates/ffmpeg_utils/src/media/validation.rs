//! Share plan checks, but keep their order explicit in each executor: the
//! first failure is reported to the caller.
use super::*;
use ffmpeg_next::{encoder, media};
use std::{collections::BTreeSet, path::Path};

pub(super) fn single_input(plan: &MediaPlan) -> Result<(), String> {
    if plan.inputs.len() != 1 || plan.outputs.len() != 1 {
        return Err("当前执行器仅支持一个输入和一个输出".into());
    }
    if plan.routes.is_empty() {
        return Err("媒体计划必须至少指定一个流路由".into());
    }
    let input = &plan.inputs[0];
    let output = &plan.outputs[0];
    input_options(input)?;
    distinct_paths(input.file_path()?, &output.path)?;
    input_times(input)?;
    output_times(output)?;
    util::options(&output.options)?;
    progress_total(plan.progress_total)?;
    crate::metadata::initialize()?;
    for route in &plan.routes {
        if !matches!(route.source, StreamSource::Input { input: 0, .. }) || route.output != 0 {
            return Err("媒体路由引用了不存在的输入或输出".into());
        }
        match &route.mode {
            StreamMode::Copy => (),
            StreamMode::Video(options) => video_encoder(options)?,
            StreamMode::Audio(options) => audio_encoder(options)?,
            StreamMode::Subtitle(options) => {
                if let Some(name) = &options.encoder {
                    let codec = encoder::find_by_name(name)
                        .ok_or_else(|| format!("找不到字幕编码器 {name}"))?;
                    if codec.medium() != media::Type::Subtitle {
                        return Err("字幕路由必须使用字幕编码器".into());
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn graph(plan: &MediaPlan, sources: &MediaBindings) -> Result<(), String> {
    progress_total(plan.progress_total)?;
    crate::metadata::initialize()?;
    if plan.inputs.is_empty() || plan.outputs.is_empty() || plan.routes.is_empty() {
        return Err("媒体计划必须包含输入、输出和路由".into());
    }
    graph_outputs(plan)?;
    for input in &plan.inputs {
        graph_input(input)?;
    }
    raw_video_bindings(&plan.inputs, sources)?;
    let processed = processor_bindings(&plan.routes, sources)?;
    graph_routes(plan, &processed)?;
    filter_graph(plan)
}

pub(super) fn progress_total(total: MediaProgressTotal) -> Result<(), String> {
    if matches!(total, MediaProgressTotal::Known(value) if !value.is_finite() || value < 0.0) {
        return Err("媒体进度总时长无效".into());
    }
    Ok(())
}

fn distinct_paths(input: &Path, output: &Path) -> Result<(), String> {
    if input == output
        || input
            .canonicalize()
            .ok()
            .zip(output.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
    {
        return Err("媒体输出不能覆盖输入".into());
    }
    Ok(())
}

fn input_options(input: &MediaInput) -> Result<(), String> {
    util::options(&input.options)?;
    util::options(&input.decoder_options)?;
    Ok(())
}

fn input_times(input: &MediaInput) -> Result<(), String> {
    if let Some(seek) = input.seek {
        util::time(seek.seconds)?;
    }
    if let Some(duration) = input.duration {
        util::time(duration)?;
    }
    Ok(())
}

fn output_times(output: &MediaOutput) -> Result<(), String> {
    for value in [output.seek, output.duration].into_iter().flatten() {
        util::time(value)?;
    }
    Ok(())
}

fn audio_encoder(options: &AudioEncodeOptions) -> Result<(), String> {
    let codec = encoder::find_by_name(&options.encoder)
        .ok_or_else(|| format!("找不到音频编码器 {}", options.encoder))?;
    if codec.medium() != media::Type::Audio {
        return Err("音频路由必须使用音频编码器".into());
    }
    util::validate_options(codec, &options.options)?;
    if options.bit_rate.is_some_and(|v| v > i64::MAX as u64)
        || options
            .sample_rate
            .is_some_and(|v| v == 0 || v > i32::MAX as u32)
    {
        return Err("音频编码参数超出范围".into());
    }
    Ok(())
}

pub(super) fn video_encoder(options: &VideoEncodeOptions) -> Result<(), String> {
    let codec = encoder::find_by_name(&options.encoder)
        .ok_or_else(|| format!("找不到视频编码器 {}", options.encoder))?;
    if codec.medium() != media::Type::Video {
        return Err("视频路由必须使用视频编码器".into());
    }
    util::validate_options(codec, &options.options)?;
    if options.tag.as_ref().is_some_and(|tag| tag.len() != 4) {
        return Err("视频编码标签必须为4字节".into());
    }
    if options.buffer_size.is_some_and(|v| v > i32::MAX as u64)
        || options.gop.is_some_and(|v| v > i32::MAX as u32)
        || options.threads.is_some_and(|v| v > i32::MAX as usize)
        || options.bit_rate.is_some_and(|v| v > i64::MAX as u64)
        || options.max_rate.is_some_and(|v| v > i64::MAX as u64)
    {
        return Err("视频编码参数超出范围".into());
    }
    if let FrameRatePolicy::Constant { num, den } = options.frame_rate {
        if num == 0 || den == 0 || num > i32::MAX as u32 || den > i32::MAX as u32 {
            return Err("视频帧率无效".into());
        }
    }
    if let Some(device) = &options.hardware_device {
        if device.kind.is_empty()
            || device.kind.as_bytes().contains(&0)
            || device
                .device
                .as_ref()
                .is_some_and(|d| d.as_bytes().contains(&0))
        {
            return Err("硬件设备配置无效".into());
        }
    }
    Ok(())
}

fn graph_outputs(plan: &MediaPlan) -> Result<(), String> {
    let mut paths = BTreeSet::new();
    for output in &plan.outputs {
        if !paths.insert(&output.path) {
            return Err("多个媒体输出不能使用同一路径".into());
        }
        execute::format_name(output)?;
        util::options(&output.options)?;
        output_times(output)?;
        for input in &plan.inputs {
            if let MediaSource::File(path) = &input.source {
                distinct_paths(path, &output.path)?;
            }
        }
    }
    Ok(())
}

fn graph_input(input: &MediaInput) -> Result<(), String> {
    input_options(input)?;
    input_times(input)?;
    if input
        .decoder_threads
        .is_some_and(|t| t == 0 || t > i32::MAX as usize)
    {
        return Err("解码线程数无效".into());
    }
    if !matches!(input.source, MediaSource::File(_))
        && (input.seek.is_some()
            || input.copy_timestamps
            || input.format.is_some()
            || !input.options.is_empty()
            || !input.decoder_options.is_empty()
            || input.decoder_threads.is_some())
    {
        return Err("生成/原始帧输入不支持文件定位或解码选项".into());
    }
    match &input.source {
        MediaSource::GeneratedVideo(s) => {
            if s.color.is_empty()
                || s.color
                    .bytes()
                    .any(|c| matches!(c, 0 | b':' | b'\'' | b'[' | b']' | b';'))
                || s.width == 0
                || s.height == 0
                || s.width > i32::MAX as u32
                || s.height > i32::MAX as u32
                || s.frame_rate_num == 0
                || s.frame_rate_den == 0
                || s.frame_rate_num > i32::MAX as u32
                || s.frame_rate_den > i32::MAX as u32
            {
                return Err("生成视频参数无效".into());
            }
        }
        MediaSource::GeneratedAudio(s) => {
            if s.sample_rate == 0
                || s.sample_rate > i32::MAX as u32
                || s.channel_layout.is_empty()
                || s.channel_layout
                    .bytes()
                    .any(|c| matches!(c, 0 | b':' | b'\'' | b'[' | b']' | b';'))
            {
                return Err("生成音频参数无效".into());
            }
        }
        MediaSource::RawVideo(s) => {
            s.validate()?;
        }
        MediaSource::File(_) | MediaSource::GainEnvelope(_) => (),
    }
    Ok(())
}

fn raw_video_bindings(inputs: &[MediaInput], sources: &MediaBindings) -> Result<(), String> {
    let mut bound = BTreeSet::new();
    for (index, source) in &sources.raw_video {
        if !bound.insert(*index) {
            return Err("原始视频输入重复绑定".into());
        }
        match inputs.get(*index).map(|input| &input.source) {
            Some(MediaSource::RawVideo(spec)) if *spec == source.spec() => (),
            _ => return Err("原始视频绑定与声明不一致".into()),
        }
    }
    for (index, input) in inputs.iter().enumerate() {
        if matches!(input.source, MediaSource::RawVideo(_)) && !bound.contains(&index) {
            return Err(format!("原始视频输入{index}没有绑定生产者"));
        }
    }
    Ok(())
}

fn processor_bindings(
    routes: &[StreamRoute],
    sources: &MediaBindings,
) -> Result<BTreeSet<usize>, String> {
    let mut processed = BTreeSet::new();
    for (index, _) in &sources.video_processors {
        if !processed.insert(*index) {
            return Err("视频帧处理器重复绑定".into());
        }
        if !matches!(
            routes.get(*index),
            Some(StreamRoute {
                source: StreamSource::Filter { .. },
                mode: StreamMode::Video(VideoEncodeOptions {
                    frame_processor: true,
                    ..
                }),
                ..
            })
        ) {
            return Err("视频帧处理器必须绑定已声明处理器的滤镜视频路由".into());
        }
    }
    Ok(processed)
}

fn graph_routes(plan: &MediaPlan, processed: &BTreeSet<usize>) -> Result<(), String> {
    for (index, route) in plan.routes.iter().enumerate() {
        if route.output >= plan.outputs.len() {
            return Err("媒体路由引用了不存在的输出".into());
        }
        if matches!(route.source, StreamSource::Input { input, .. } if input >= plan.inputs.len()) {
            return Err("媒体路由引用了不存在的输入".into());
        }
        match &route.mode {
            StreamMode::Video(options) => {
                video_encoder(options)?;
                if options.frame_processor && !processed.contains(&index) {
                    return Err("视频帧处理器缺少绑定".into());
                }
                if options.frame_processor && options.hardware_device.is_some() {
                    return Err("视频帧处理器自行管理硬件设备，不能再指定图设备".into());
                }
            }
            StreamMode::Audio(options) => audio_encoder(options)?,
            StreamMode::Subtitle(_) => {
                return Err("多输入媒体计划尚不支持字幕路由；请显式使用单输入字幕编码计划".into())
            }
            StreamMode::Copy => (),
        }
    }
    Ok(())
}

fn filter_graph(plan: &MediaPlan) -> Result<(), String> {
    let Some(graph) = &plan.filter_graph else {
        if plan
            .routes
            .iter()
            .any(|r| matches!(r.source, StreamSource::Filter { .. }))
        {
            return Err("滤镜输出路由缺少滤镜图".into());
        }
        return Ok(());
    };
    if graph.spec.trim().is_empty() || graph.spec.as_bytes().contains(&0) {
        return Err("复杂滤镜图不能为空或包含NUL".into());
    }
    let mut inputs = BTreeSet::new();
    for binding in &graph.inputs {
        if matches!(binding.selector, StreamSelector::AllAudio) {
            return Err("滤镜输入只能绑定单一音轨；AllAudio仅用于直接流映射".into());
        }
        label(&binding.label)?;
        if !inputs.insert(&binding.label) || binding.input >= plan.inputs.len() {
            return Err("滤镜图输入标签重复或输入索引无效".into());
        }
    }
    let mut outputs = BTreeSet::new();
    for output in &graph.outputs {
        label(&output.label)?;
        if !outputs.insert(&output.label) {
            return Err("滤镜图输出标签重复".into());
        }
    }
    for output in &graph.outputs {
        let routes = plan
            .routes
            .iter()
            .filter(|route| {
                matches!(&route.source, StreamSource::Filter { label } if *label == output.label)
            })
            .collect::<Vec<_>>();
        if routes.len() != 1 {
            return Err(format!(
                "滤镜图输出{}必须且只能映射一次；多路输出请在图内使用split/asplit",
                output.label
            ));
        }
        if !matches!(
            (&routes[0].mode, output.kind),
            (StreamMode::Video(_), MediaKind::Video) | (StreamMode::Audio(_), MediaKind::Audio)
        ) {
            return Err("滤镜输出类型必须匹配视频/音频编码路由".into());
        }
    }
    for route in &plan.routes {
        if let StreamSource::Filter { label } = &route.source {
            if !outputs.contains(label) {
                return Err(format!("滤镜路由引用了未声明的输出{label}"));
            }
        }
    }
    Ok(())
}

fn label(value: &str) -> Result<(), String> {
    if value.is_empty() || value.bytes().any(|v| matches!(v, 0 | b'[' | b']' | b';')) {
        Err("滤镜标签无效".into())
    } else {
        Ok(())
    }
}
