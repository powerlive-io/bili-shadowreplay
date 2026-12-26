use std::path::Path;

use crate::progress::progress_reporter::ProgressReporterTrait;
use crate::project::MAX_VOLUME;

use super::super::{
    project_plan::{Segment, SAMPLE_RATE},
    runner::{first_stream_graph_inputs, run_native_media, ProgressMode, ProgressTotal},
};
use super::cache::{segment_sound_name, segment_video_name};
use super::filter::mix_filter;
use super::segment::seeked_input;
use super::{RenderSound, EPSILON, PREROLL};

/// Each segment rounds samples from its own start. Index the cuts once so
/// every gain knot uses the same clock as item placement, even on long edits.
pub(super) fn project_samples(segments: &[Segment]) -> impl Fn(f64) -> u64 {
    let mut total = 0;
    let mut cuts = Vec::with_capacity(segments.len());
    for segment in segments {
        cuts.push((segment.cut, total));
        total += segment.samples;
    }
    move |time| {
        let i = cuts.partition_point(|&(cut, _)| cut <= time + EPSILON);
        let (cut, before) = if i == 0 { (0.0, 0) } else { cuts[i - 1] };
        let into = ((time - cut).max(0.0) * SAMPLE_RATE).round() as u64;
        (before + into).min(total)
    }
}

/// A sound with where it is heard in the joined sound, in samples.
pub(super) struct PlacedSound<'a> {
    pub(super) sound: &'a RenderSound,
    pub(super) first: u64,
    pub(super) samples: u64,
    pub(super) duck: Vec<(u64, f32)>,
}

impl PlacedSound<'_> {
    /// Where the sound's input is seeked to in its file, and how much of the
    /// input comes before what is heard.
    fn seek(&self) -> (f64, f64) {
        let start = self.sound.source_start.max(0.0);
        let seek = if self.sound.seek {
            (start - PREROLL).max(0.0)
        } else {
            0.0
        };
        (seek, start - seek)
    }
}

/// `sounds` that are heard at all, where they are heard in the joined sound
/// of `segments`, in order.
pub(super) fn place_sounds<'a>(
    sounds: &'a [RenderSound],
    segments: &[Segment],
) -> Vec<PlacedSound<'a>> {
    if sounds.is_empty() {
        return Vec::new();
    }
    let sample = project_samples(segments);
    let mut placed: Vec<PlacedSound> = sounds
        .iter()
        .filter(|sound| sound.volume > 0.0)
        .map(|sound| {
            let first = sample(sound.start);
            let samples = sample(sound.end).saturating_sub(first);
            let mut duck: Vec<(u64, f32)> = Vec::with_capacity(sound.duck.len());
            for &(time, gain) in &sound.duck {
                let at = sample(time).saturating_sub(first).min(samples);
                // Sub-sample cues or trims can put two knots on one sample.
                if duck.last().is_some_and(|&(last, _)| last == at) {
                    duck.pop();
                }
                duck.push((at, gain as f32));
            }
            PlacedSound {
                sound,
                first,
                samples,
                duck,
            }
        })
        .filter(|placed| placed.samples > 0)
        .collect();
    placed.sort_by_key(|placed| placed.first);
    placed
}

/// The samples a sound of `samples` fades in and out over: no more than it
/// has between them.
fn fade_samples(sound: &RenderSound, samples: u64) -> (u64, u64) {
    let at = |seconds: f64| (seconds.max(0.0) * SAMPLE_RATE).round() as u64;
    let (fade_in, fade_out) = (at(sound.fade_in), at(sound.fade_out));
    if fade_in + fade_out <= samples {
        return (fade_in, fade_out);
    }
    let fade_in = (samples as f64 * fade_in as f64 / (fade_in + fade_out) as f64).round() as u64;
    (fade_in, samples - fade_in)
}

/// Filter graph mixing `sounds`, inputs from 2 on, into the joined sound of
/// the segments, input 1 and `total` samples long, as `[outa]`.
///
/// Sounds that do not overlap are joined, with silence between them, into one
/// lane, which is as long as the joined sound like every input of the mix.
pub(super) fn sound_filter(
    sounds: &mut [PlacedSound],
    total: u64,
    inputs: &mut Vec<ffmpeg_utils::MediaInput>,
) -> Result<String, String> {
    let mut filter = "[1:a]aformat=sample_fmts=fltp:channel_layouts=stereo[main];\n".to_string();
    let silence = |label: &str, samples: u64| {
        format!(
            "anullsrc=r={SAMPLE_RATE}:cl=stereo,atrim=end_sample={samples},\
             aformat=sample_fmts=fltp:channel_layouts=stereo[{label}];\n"
        )
    };
    // Each lane's parts and where it ends.
    let mut lanes: Vec<(Vec<String>, u64)> = Vec::new();
    for (index, placed) in sounds.iter_mut().enumerate() {
        let (sound, samples) = (placed.sound, placed.samples);
        let (_, skip) = placed.seek();
        let (fade_in, fade_out) = fade_samples(sound, samples);
        let mut fades = String::new();
        if fade_in > 0 {
            fades.push_str(&format!(",afade=t=in:ns={fade_in}"));
        }
        if fade_out > 0 {
            fades.push_str(&format!(
                ",afade=t=out:ss={}:ns={fade_out}",
                samples - fade_out
            ));
        }
        // One streamed multiplier per affected sound, independent of cue count.
        // Apply after trim and fades, before combining with any other sound.
        if !placed.duck.is_empty() {
            let input = inputs.len();
            inputs.push(ffmpeg_utils::MediaInput::gain_envelope(
                SAMPLE_RATE as u32,
                std::mem::take(&mut placed.duck),
            )?);
            fades.push_str(&format!("[dry{index}];\n[dry{index}][{input}:a]amultiply"));
        }
        // Cut to the samples it is heard for, and padded to them if its file
        // ends before.
        filter.push_str(&format!(
            "[{}:a]aresample={SAMPLE_RATE}:async=1:first_pts=0,atrim=start_sample={},\
             aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,\
             apad,atrim=end_sample={samples},volume={:.3}{fades}[sound{index}];\n",
            index + 2,
            (skip * SAMPLE_RATE).round() as u64,
            sound.volume.clamp(0.0, MAX_VOLUME),
        ));
        let lane = match lanes.iter().position(|(_, end)| *end <= placed.first) {
            Some(lane) => lane,
            None => {
                lanes.push((Vec::new(), 0));
                lanes.len() - 1
            }
        };
        let (parts, end) = &mut lanes[lane];
        if placed.first > *end {
            let label = format!("gap{index}");
            filter.push_str(&silence(&label, placed.first - *end));
            parts.push(label);
        }
        parts.push(format!("sound{index}"));
        *end = placed.first + samples;
    }
    let mut labels = Vec::with_capacity(lanes.len());
    for (lane, (parts, _)) in lanes.iter().enumerate() {
        let inputs: String = parts.iter().map(|label| format!("[{label}]")).collect();
        filter.push_str(&format!(
            "{inputs}concat=n={}:v=0:a=1,apad,atrim=end_sample={total}[lane{lane}];\n",
            parts.len(),
        ));
        labels.push(format!("lane{lane}"));
    }
    filter.push_str(&mix_filter("main", &labels));
    Ok(filter)
}

/// Join the rendered segments, with the files named by `keys`, into
/// `output`, encoding their sound as one with `mixed` mixed in.
pub(super) async fn join_segments<R: ProgressReporterTrait>(
    reporter: &R,
    directory: &Path,
    (segments, keys): (&[Segment], &[String]),
    mixed: &[RenderSound],
    fps: f64,
    output: &Path,
    resource: ffmpeg_utils::MediaResourceLease,
) -> Result<(), String> {
    // Durations in the microseconds the demuxer reads, from the frames'
    // times, so that they add up to them.
    let micros = |frame: u64| (frame as f64 / fps * 1e6).round() as u64;
    let mut videos = String::new();
    let mut sounds = String::new();
    for (segment, key) in segments.iter().zip(keys) {
        let duration = micros(segment.first_frame + segment.frames) - micros(segment.first_frame);
        videos.push_str(&format!(
            "file '{}'\nduration {}.{:06}\n",
            segment_video_name(key),
            duration / 1_000_000,
            duration % 1_000_000,
        ));
        sounds.push_str(&format!("file '{}'\n", segment_sound_name(key)));
    }
    for (name, list) in [("videos.txt", videos), ("sounds.txt", sounds)] {
        tokio::fs::write(directory.join(name), list)
            .await
            .map_err(|error| error.to_string())?;
    }
    let total = segments.iter().map(|segment| segment.frames).sum::<u64>() as f64 / fps;
    let mut inputs = Vec::new();
    for name in ["videos.txt", "sounds.txt"] {
        let mut input = ffmpeg_utils::MediaInput::file(directory.join(name));
        input.format = Some("concat".into());
        inputs.push(input);
    }
    let mut mixed = place_sounds(mixed, segments);
    let (filter_graph, audio_source) = if mixed.is_empty() {
        (
            None,
            ffmpeg_utils::StreamSource::Input {
                input: 1,
                selector: ffmpeg_utils::StreamSelector::FirstAudio,
            },
        )
    } else {
        for placed in &mixed {
            let (seek, skip) = placed.seek();
            inputs.push(seeked_input(
                &placed.sound.path,
                (seek > 0.0).then_some(seek),
                skip + placed.samples as f64 / SAMPLE_RATE,
            )?);
        }
        let samples = segments.iter().map(|segment| segment.samples).sum();
        let filter = sound_filter(&mut mixed, samples, &mut inputs)?;
        tokio::fs::write(directory.join("mix.txt"), &filter)
            .await
            .map_err(|error| error.to_string())?;
        log::debug!("Project sound filter graph:\n{filter}");
        let graph_inputs = first_stream_graph_inputs(&filter, inputs.len());
        (
            Some(ffmpeg_utils::FilterGraphPlan {
                spec: filter,
                inputs: graph_inputs,
                outputs: vec![ffmpeg_utils::GraphOutput {
                    label: "outa".into(),
                    kind: ffmpeg_utils::MediaKind::Audio,
                }],
            }),
            ffmpeg_utils::StreamSource::Filter {
                label: "outa".into(),
            },
        )
    };
    let mut target = ffmpeg_utils::MediaOutput::file(output);
    target.faststart = true;
    let plan = ffmpeg_utils::MediaPlan {
        inputs,
        outputs: vec![target],
        filter_graph,
        routes: vec![
            ffmpeg_utils::StreamRoute {
                source: ffmpeg_utils::StreamSource::Input {
                    input: 0,
                    selector: ffmpeg_utils::StreamSelector::FirstVideo,
                },
                output: 0,
                required: true,
                mode: ffmpeg_utils::StreamMode::Copy,
            },
            ffmpeg_utils::StreamRoute {
                source: audio_source,
                output: 0,
                required: true,
                mode: ffmpeg_utils::StreamMode::Audio(ffmpeg_utils::AudioEncodeOptions {
                    encoder: "aac".into(),
                    bit_rate: Some(192_000),
                    ..Default::default()
                }),
            },
        ],
        resources: vec![resource],
        ..Default::default()
    };
    log::info!("Join project segments: {plan:?}");
    run_native_media(
        plan,
        ProgressMode::stage("合并片段", ProgressTotal::Known(total)),
        "Join project segments",
        Some(reporter),
    )
    .await?;
    Ok(())
}
