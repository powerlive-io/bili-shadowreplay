use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use ffmpeg_utils::ffmpeg_command;

use crate::danmu2ass::ImageDanmu;
use crate::progress::progress_reporter::StageProgress;

use super::super::project_plan::{
    anchor_id, plain_ids, plan_segments, PlanClip, Segment, SegmentLimits, SAMPLE_RATE,
};
use super::audio::*;
use super::cache::*;
use super::filter::*;
use super::segment::*;
use super::*;

fn clip(has_audio: bool, fps: f64) -> RenderClip {
    RenderClip {
        id: String::new(),
        path: PathBuf::from("a.mp4"),
        start: 1.0,
        duration: 2.5,
        has_audio,
        fps,
        file_duration: 0.0,
        volume: 1.0,
    }
}

fn one_segment(durations: &[f64], fps: f64) -> Segment {
    let ids = plain_ids(durations.len());
    let clips: Vec<_> = ids
        .iter()
        .zip(durations)
        .map(|(id, duration)| PlanClip {
            id,
            duration: *duration,
        })
        .collect();
    let mut segments = plan_segments(&clips, fps, SEGMENT_LIMITS);
    assert_eq!(segments.len(), 1);
    segments.remove(0)
}

#[test]
fn portrait_and_square_canvases_fit_the_entire_main_picture() {
    use crate::project::RenderResolution;
    let segment = one_segment(&[2.5], 30.0);
    for resolution in [RenderResolution::Portrait, RenderResolution::Square] {
        let canvas = resolution.dimensions(1920, 1080);
        let filter = concat_filter_for_canvas(&[clip(false, 30.0)], &segment, 30.0, "outa", canvas);
        let size = format!("{}:{}", canvas.0, canvas.1);
        assert!(filter.contains(&format!(
                "scale={size}:force_original_aspect_ratio=decrease,pad={size}:(ow-iw)/2:(oh-ih)/2,setsar=1"
            )));
        assert!(!filter.contains("crop"));
    }
}

#[test]
fn overlay_dimensions_require_a_png_signature_and_ihdr() {
    let mut header = *b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x01";
    assert_eq!(overlay_png_dimensions(&header), Some((2, 1)));
    assert_eq!(overlay_png_dimensions(&header[..23]), None);
    header[12] = b'X';
    assert_eq!(overlay_png_dimensions(&header), None);
    header[12] = b'I';
    header[0] = 0;
    assert_eq!(overlay_png_dimensions(&header), None);
}

#[test]
fn portrait_canvas_scales_overlay_coordinates() {
    let overlays = [RenderOverlay {
        start: 0.0,
        end: 1.0,
        layer: OverlayLayer::Image {
            png: [
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(),
                &200_u32.to_be_bytes(),
                &100_u32.to_be_bytes(),
            ]
            .concat(),
            x: 860.0,
            y: 490.0,
            animation: ArtworkAnimation::None,
            keyframes: vec![],
            skip: 0.,
        },
    }];
    let shown = segment_overlays(&overlays, 0.0, 1.0);
    let graph = overlay_filter_for_canvas(&shown, 1, 30.0, (0.0, 48_000), "joined", (1080, 1920));
    assert!(graph
        .filter
        .contains("scale='max(1,round(iw*0.562500000))':'max(1,round(ih*0.562500000))'"));
    assert!(graph
        .filter
        .contains("overlay=x=540.000000000-overlay_w/2:y=960.000000000-overlay_h/2:"));
}

#[tokio::test]
async fn portrait_project_keeps_original_canvas_and_overlay_shape() {
    use crate::project::{RenderResolution, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("portrait.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=180x320:r=30:d=0.2",
            "-c:v",
            "libx264",
        ],
        &source,
    )
    .await;
    let png = directory.path().join("overlay.png");
    run_ffmpeg(
        &["-f", "lavfi", "-i", "color=red:s=400x200", "-frames:v", "1"],
        &png,
    )
    .await;
    let output = directory.path().join("render.mp4");
    let project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            path: source,
            start: 0.0,
            duration: 0.2,
            file_duration: 0.2,
            ..clip(false, 30.0)
        }],
        overlays: vec![RenderOverlay {
            start: 0.0,
            end: 0.2,
            layer: OverlayLayer::Image {
                png: std::fs::read(png).unwrap(),
                x: 760.0,
                y: 440.0,
                animation: ArtworkAnimation::None,
                keyframes: vec![],
                skip: 0.,
            },
        }],
        sounds: Vec::new(),
        subtitle_ass: None,
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            resolution: RenderResolution::Original,
            ..Default::default()
        },
        output: &output,
        segment_cache: None,
    };
    render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (180, 320));
    let frame = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
        .output()
        .await
        .unwrap();
    assert!(
        frame.status.success(),
        "{}",
        String::from_utf8_lossy(&frame.stderr)
    );
    let mut bounds = (180, 320, 0, 0);
    for (index, rgb) in frame.stdout.as_chunks::<3>().0.iter().enumerate() {
        if rgb[0] > 150 && rgb[1] < 50 && rgb[2] < 50 {
            let (x, y) = (index % 180, index / 180);
            bounds = (
                bounds.0.min(x),
                bounds.1.min(y),
                bounds.2.max(x),
                bounds.3.max(y),
            );
        }
    }
    let (left, top, right, bottom) = bounds;
    assert!((36..=40).contains(&(right - left + 1)), "{bounds:?}");
    assert!((17..=21).contains(&(bottom - top + 1)), "{bounds:?}");
    assert!((88..=91).contains(&((left + right) / 2)), "{bounds:?}");
    assert!((158..=161).contains(&((top + bottom) / 2)), "{bounds:?}");
}

#[tokio::test]
async fn rotation_metadata_selects_display_dimensions_for_project_canvas() {
    use crate::project::{RenderResolution, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source =
        super::super::clip::encoding_tests::rotated_landscape_source(directory.path()).await;
    let output = directory.path().join("project.mp4");
    let project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            path: source,
            start: 0.0,
            duration: 0.2,
            file_duration: 0.2,
            ..clip(false, 30.0)
        }],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: None,
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            resolution: RenderResolution::Original,
            ..Default::default()
        },
        output: &output,
        segment_cache: None,
    };
    render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (180, 320));
}

#[test]
fn canvas_dimensions_change_native_frames_and_segment_cache_keys() {
    let project = job(vec![clip(false, 30.0)], 0.0, 0.0);
    let segment = native_segment(1.0, 1.0);
    let mut render = document_render(&project, ASS, ASS);
    let mut keys = std::collections::HashSet::new();
    for canvas in [(1920, 1080), (1080, 1920), (1080, 1080)] {
        render.canvas = canvas;
        assert!(keys.insert(render.key(&segment, &[])), "{canvas:?}");
        let spec = render.native_overlay(&segment).unwrap();
        assert_eq!((spec.width, spec.height), canvas);
    }
}

#[test]
fn clips_are_normalized_and_joined_in_order() {
    let segment = one_segment(&[2.5, 2.5], 60.0);
    let filter = concat_filter(
        &[clip(true, 30.0), clip(false, 60.0)],
        &segment,
        60.0,
        "outa",
    );
    // Read from a second before the in point, which is dropped. Both
    // streams of a clip last exactly its timeline duration.
    assert!(filter.contains(
        "[0:v]setpts=PTS+0.000000/TB,fps=60:start_time=0,\
             tpad=stop_mode=clone:stop_duration=3.500000,\
             trim=start_frame=60:end_frame=210,setpts=PTS-STARTPTS,scale=1920:1080"
    ));
    assert!(filter.contains("setsar=1,format=yuv420p[pv0]"));
    assert!(filter.contains("[0:a]aresample=48000:async=1:first_pts=0,atrim=start_sample=48000,"));
    assert!(filter.contains("apad,atrim=end_sample=120000[pa0]"));
    // A clip without audio gets silence of the same length.
    assert!(filter.contains("anullsrc=r=48000:cl=stereo,atrim=end_sample=120000"));
    assert!(!filter.contains("[1:a]"));
    assert!(filter.contains("[pv0][pv1]concat=n=2:v=1:a=0,setpts=(N+0)/60/TB[joined]"));
    assert!(filter.contains("[pa0][pa1]concat=n=2:v=0:a=1[outa]"));
}

#[test]
fn a_part_cut_within_a_clip_goes_on_in_project_time() {
    let mut long = clip(true, 30.0);
    long.duration = 100.0;
    let clips = [PlanClip {
        id: "long",
        duration: 100.0,
    }];
    let segments = plan_segments(&clips, 30.0, SEGMENT_LIMITS);
    assert_eq!(segments.len(), 2);
    let second = &segments[1];
    assert_eq!(second.parts[0].skip, 50.0);
    // 51 s into the file, read from a second before.
    assert_eq!(part_input(&long, second.parts[0].skip), (50.0, 1.0));
    let filter = concat_filter(&[long], second, 30.0, "outa");
    assert!(filter.contains("[0:v]setpts=PTS+0.000000/TB,fps=30:start_time=0,"));
    assert!(filter.contains("trim=start_frame=30:end_frame=1530,"));
    assert!(filter.contains("concat=n=1:v=1:a=0,setpts=(N+1500)/30/TB[joined]"));
    // Near the start of a file, only what there is before the in point.
    let mut early = clip(true, 30.0);
    early.start = 0.4;
    assert_eq!(part_input(&early, 0.0), (0.0, 0.4));
    // Past the end of a file of 3 s, from its last two seconds.
    early.file_duration = 3.0;
    assert_eq!(part_input(&early, 4.6), (1.0, 4.0));
    let filter = concat_filter(
        &[early],
        &Segment {
            first_frame: 150,
            cut: 5.0,
            frames: 30,
            samples: 48000,
            parts: vec![crate::ffmpeg::project_plan::Part {
                clip: 0,
                skip: 4.6,
                frames: 30,
                samples: 48000,
            }],
        },
        30.0,
        "outa",
    );
    // Its last frame is padded on to the part.
    assert!(filter.contains(
        "[0:v]setpts=PTS+0.000000/TB,fps=30:start_time=0,\
             tpad=stop_mode=clone:stop_duration=5.000000,\
             trim=start_frame=120:end_frame=150,"
    ));
}

fn video_layer(has_audio: bool, rotation: f64) -> OverlayLayer {
    OverlayLayer::Video(VideoLayer {
        path: PathBuf::from("pip.mp4"),
        source_start: 3.0,
        playback_rate: None,
        crop: None,
        duration: 0.0,
        has_audio,
        x: 1500.0,
        y: 800.0,
        width: 641.0,
        rotation,
        motion: None,
        volume: 0.5,
        opacity: 1.0,
    })
}

fn replay(path: PathBuf, rate: f64, from: u32, to: u32, source: u32) -> RenderOverlay {
    RenderOverlay {
        start: f64::from(from) / 30.,
        end: f64::from(to) / 30.,
        layer: OverlayLayer::Video(VideoLayer {
            path,
            source_start: f64::from(source) / 30.,
            playback_rate: Some(rate),
            crop: Some(VideoCrop {
                left: 0.5,
                top: 0.,
                right: 1.,
                bottom: 0.5,
            }),
            duration: 3.,
            has_audio: false,
            x: 960.,
            y: 540.,
            width: 1920.,
            rotation: 0.,
            motion: None,
            volume: 0.,
            opacity: 1.,
        }),
    }
}

#[test]
fn replay_seeks_and_keys_follow_the_segment_source_clock() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    let mut previous = None;
    for rate in [0., 0.25, 1., 4.] {
        project.overlays = vec![replay("pip.mp4".into(), rate, 0, 18, 15)];
        let OverlayLayer::Video(layer) = &mut project.overlays[0].layer else {
            unreachable!()
        };
        layer.has_audio = true;
        let shown = segment_overlays(&project.overlays, 0.5, 0.6);
        let OverlayLayer::Video(layer) = &shown[0].overlay.layer else {
            unreachable!()
        };
        let (seek, skip) = shown[0].seek(layer);
        assert_eq!(seek + skip, 0.5 + 0.5 * rate);
        assert!((shown[0].input_duration(layer, skip) - skip - 0.1 * rate - 0.1).abs() < 1e-6);
        let graph = overlay_filter(&shown, 1, 30., (0.5, 4800), "joined");
        assert!(graph.audio.is_empty() && !graph.filter.contains("[1:a]"));
        assert!(graph.filter.contains("setpts=(N+15)/30/TB,crop="));
        assert!(graph.filter.contains(if rate == 0. {
            "trim=end_frame=1,"
        } else {
            "trim=end_frame=3,"
        }));
        let key = keys(&project, "");
        assert_ne!(previous.as_ref(), Some(&key));
        if let OverlayLayer::Video(layer) = &mut project.overlays[0].layer {
            layer.crop = None;
        }
        assert_ne!(keys(&project, ""), key);
        previous = Some(key);
    }
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn native_replay_export_samples_the_cropped_picture_across_segment_cuts() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("counter.mp4");
    let output = directory.path().join("out.mp4");
    // The top-right quarter encodes the source frame. Elsewhere the
    // picture is black. A left-side probe detects an ignored crop too.
    run_ffmpeg(&[
            "-f", "lavfi", "-i",
            "color=c=black:s=320x180:r=30:d=3,geq=lum='if(gte(X,160)*lt(Y,90),32+mod(N*17,180),16)':cb=128:cr=128",
            "-an", "-c:v", "libx264", "-qp", "0",
        ], &source).await;
    let main = RenderClip {
        path: source.clone(),
        start: 0.,
        duration: 2.,
        file_duration: 3.,
        ..clip(false, 30.)
    };
    let project = ProjectRender {
        overlays: vec![
            replay(source.clone(), 0.5, 2, 22, 10),
            replay(source.clone(), 0., 22, 37, 89),
            replay(source.clone(), 4., 37, 52, 30),
            replay(source, 0.25, 52, 59, 3),
        ],
        output: &output,
        ..job(vec![main], 0., 0.)
    };
    let stats = render_with_encoder(
        &NoopReporter,
        &project,
        SegmentLimits {
            seconds: 0.5,
            parts: 16,
        },
        "libx264",
    )
    .await
    .unwrap();
    assert_eq!(stats.segments, 4);
    let decoded = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args([
            "-an",
            "-vf",
            "extractplanes=y,crop=2:2:20:90,scale=1:1",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .await
        .unwrap();
    assert!(decoded.status.success());
    assert_eq!(decoded.stdout.len(), 60);
    for (frame, actual) in decoded.stdout.into_iter().enumerate() {
        let source = match frame {
            2..22 => Some(10 + (frame - 2) / 2),
            22..37 => Some(89),
            37..52 => Some(30 + (frame - 37) * 4),
            52..59 => Some(3 + (frame - 52) / 4),
            _ => None,
        };
        let expected = source.map_or(16, |n| (32 + n * 17 % 180) as u8);
        assert!(
            actual.abs_diff(expected) < 6,
            "frame {frame}: {actual} != {expected}"
        );
    }
}

fn moving_video(path: PathBuf) -> RenderOverlay {
    let motion = VideoMotion {
        from_x: 960.,
        from_y: 540.,
        from_width: 1920.,
        ease_in_frames: 10,
        ease_out_frames: 10,
    };
    let start = 5. / 30.;
    RenderOverlay {
        start,
        end: 26. / 30.,
        layer: OverlayLayer::Video(VideoLayer {
            path,
            source_start: start,
            playback_rate: None,
            crop: None,
            duration: 1.,
            has_audio: false,
            x: 720.,
            y: 540.,
            width: 2880.,
            rotation: 0.,
            motion: Some((motion, start)),
            volume: 0.,
            opacity: 1.,
        }),
    }
}

#[test]
fn motion_uses_one_input_and_both_original_edges_across_segments() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    project.overlays = vec![moving_video("pip.mp4".into())];
    let shown = segment_overlays(&project.overlays, 0.5, 0.8);
    let graph = overlay_filter(&shown, 1, 30., (0.5, 14400), "joined");
    assert_eq!(graph.filter.matches("[1:v]").count(), 1);
    assert_eq!(graph.filter.matches("eval=frame").count(), 1);
    assert!(graph.filter.contains("setpts=(N+15)/30/TB"));
    assert!(graph.filter.contains("round(t*30)-(5)"));
    assert!(graph.filter.contains("25-round(t*30)"));
    let before = keys(&project, "");
    if let OverlayLayer::Video(layer) = &mut project.overlays[0].layer {
        layer.motion.as_mut().unwrap().0.ease_in_frames = 6;
    }
    assert_ne!(before, keys(&project, ""));
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn native_motion_export_tracks_the_focus_through_a_segment_boundary() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("markers.mp4");
    let output = directory.path().join("out.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x180:r=30:d=1,\
                 drawbox=x=156:y=0:w=8:h=180:c=white:t=fill,\
                 drawbox=x=236:y=0:w=8:h=180:c=white:t=fill",
            "-c:v",
            "libx264",
        ],
        &source,
    )
    .await;
    let main = RenderClip {
        path: source.clone(),
        start: 0.,
        duration: 1.,
        file_duration: 1.,
        ..clip(false, 30.)
    };
    let project = ProjectRender {
        overlays: vec![moving_video(source)],
        output: &output,
        ..job(vec![main], 0., 0.)
    };
    let limits = SegmentLimits {
        seconds: 0.5,
        parts: 16,
    };
    let stats = render_with_encoder(&NoopReporter, &project, limits, "libx264")
        .await
        .unwrap();
    assert_eq!(stats.segments, 2);
    let decoded = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args(["-vf", "crop=320:2:0:90,format=gray", "-f", "rawvideo", "-"])
        .output()
        .await
        .unwrap();
    assert!(decoded.status.success());
    assert_eq!(decoded.stdout.len(), 30 * 640);
    // The center marker moves while the one at 75% stays put. The
    // peak is the first frame in the second segment.
    for (frame, center) in [(5, 160), (10, 140), (15, 120), (20, 140), (25, 160)] {
        let row = &decoded.stdout[frame * 640..frame * 640 + 320];
        assert!(row[center] > 200 && row[240] > 200, "frame {frame}");
        assert!(row[center - 10] < 50 && row[center + 10] < 50);
    }
}

fn motion_layer(skip: f64, delay: f64) -> OverlayLayer {
    let element: MotionElement = serde_json::from_value(serde_json::json!({
        "id": 1, "kind": "sticker", "src": "motion:flight", "x": 960., "y": 540.,
        "rotation": 0, "size": 360, "aspect": 1, "flip": false,
        "motion": {"theme": "orbit", "seconds": 1.3, "delay": delay}
    }))
    .unwrap();
    element.validate().unwrap();
    OverlayLayer::Motion { element, skip }
}

#[test]
fn motion_uses_only_visible_frames_and_keeps_trimmed_phase_at_fractional_fps() {
    let fps = 29.97;
    let overlays = [RenderOverlay {
        start: 0.7 / fps,
        end: 25.2 / fps,
        layer: motion_layer(4.1 / fps, 0.4),
    }];
    let OverlayLayer::Motion { element, skip } = &overlays[0].layer else {
        unreachable!()
    };
    // Untrimmed origin -3.4 rounds up to -3; first visible frame is 1.
    for (from, to, phase, count) in [(0., 15., 4, 14), (15., 30., 18, 11)] {
        let shown = segment_overlays(&overlays, from / fps, to / fps);
        assert_eq!(shown[0].motion_phase(*skip, fps), phase);
        let input = shown[0].motion_input(element, *skip, fps).unwrap();
        let spec = input.spec();
        assert_eq!((spec.width, spec.height), element.dimensions());
        assert_eq!(spec.alpha, ffmpeg_utils::RawVideoAlpha::Straight);
        assert_eq!(spec.frame_count, count);
    }
}

#[test]
fn motion_keys_include_parameters_and_phase_but_not_absolute_segment_time() {
    let key = |start: f64, skip, delay| {
        let mut project = job(vec![clip(false, 30.)], start, 0.);
        project.overlays[0].layer = motion_layer(skip, delay);
        let segment = native_segment(start + 0.5, 0.5);
        let render = document_render(&project, "", "");
        render.key(&segment, &shown_in_segment(&project, &segment))
    };
    let original = key(0., 0.1, 0.4);
    assert_eq!(original, key(2., 0.1, 0.4));
    assert_ne!(original, key(0., 0.2, 0.4));
    assert_ne!(original, key(0., 0.1, 0.5));
}

#[test]
fn motion_preserves_layer_order_video_audio_and_native_input_indices() {
    let mut project = job(vec![clip(true, 30.)], 0., 0.);
    let motion = |start, end| RenderOverlay {
        start,
        end,
        layer: motion_layer(0., 0.4),
    };
    project.overlays = vec![
        motion(0.2, 0.85),
        motion(0.501, 0.502), // no visible frame
        RenderOverlay {
            start: 0.5,
            end: 1.0,
            layer: video_layer(true, 0.),
        },
        motion(0.7, 1.3),
        motion(1.3, 1.5),
    ];
    let shown = shown_in_segment(&project, &native_segment(0.5, 1.));
    assert_eq!(shown.len(), 4);
    let graph = overlay_filter_for_canvas(&shown, 2, 30., (0.5, 48000), "joined", (1080, 1920));
    assert_eq!(graph.audio, ["oa1"]);
    assert!(graph.filter.contains("[3:a]aresample="));
    assert!(graph
        .filter
        .contains("[2:v]settb=AVTB,setpts=(N+15)/30/TB,scale='max(1,round(iw*0.562500000))'"));
    assert!(graph.filter.contains("[layer1][ov2]overlay=x=540.000000000-overlay_w/2:y=960.000000000-overlay_h/2:alpha=straight:eof_action=pass:repeatlast=0:enable='gte(round(t*30),21)*lt(round(t*30),39)'"));
    assert!(graph.filter.contains("[5:v]settb=AVTB,setpts=(N+39)/30/TB"));
    let native = native_overlay_filter(&graph.video, 2 + shown.len(), 0.5);
    assert!(native.contains("[layer3]format=bgra"));
    assert!(native.contains("[6:v]"));
}

#[test]
fn native_effects_scale_to_canvas_and_keep_fade_phase_across_segments() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    project.overlays[0].layer = OverlayLayer::Effect {
        effect: FrameEffect::Flash,
        skip: 0.,
    };
    let flash = keys(&project, "");
    let shown = segment_overlays(&project.overlays, 0.5, 1.);
    let graph = overlay_filter_for_canvas(&shown, 1, 30., (0.5, 24000), "joined", (1080, 1920));
    assert!(graph.audio.is_empty());
    assert!(graph
        .filter
        .contains("fade=in:s=0:n=15:alpha=1,fade=out:s=16:n=15:alpha=1"));
    assert!(graph
        .filter
        .contains("trim=start_frame=16,settb=AVTB,setpts='(N+15)/30/TB',scale=1080:1920"));
    assert!(graph.filter.contains("overlay=x=0:y=0:"));
    project.overlays[0].layer = OverlayLayer::Effect {
        effect: FrameEffect::Flash,
        skip: 0.1,
    };
    assert_ne!(keys(&project, ""), flash);
    project.overlays[0].layer = OverlayLayer::Effect {
        effect: FrameEffect::FadeToBlack,
        skip: 0.,
    };
    assert_ne!(keys(&project, ""), flash);
    let effect =
        serde_json::from_value(serde_json::json!({"src":"effect:spotlight","x":960,"y":540,
            "effect":{"width":480,"height":300,"opacity":0.6}}))
        .unwrap();
    project.overlays[0].layer = OverlayLayer::Effect { effect, skip: 0. };
    let shown = segment_overlays(&project.overlays, 0., 1.);
    let graph = overlay_filter_for_canvas(&shown, 1, 30., (0., 48000), "joined", (1080, 1080));
    assert!(graph.filter.contains("scale=1080:1080"));
    assert!(!graph.filter.contains("fade="));
}

#[test]
fn backdrop_uses_static_full_canvas_scaling_across_segments_and_keys_its_color() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    let layer = |fill: &str, opacity: f64| OverlayLayer::Effect {
        effect: serde_json::from_value(serde_json::json!({
            "src":"effect:backdrop", "effect":{"fill":fill,"opacity":opacity}
        }))
        .unwrap(),
        skip: 0.5,
    };
    project.overlays[0].layer = layer("#112233", 0.4);
    let original = keys(&project, "");
    let shown = segment_overlays(&project.overlays, 0.5, 1.);
    let graph = overlay_filter_for_canvas(&shown, 1, 30., (0.5, 24000), "joined", (1080, 1920));
    assert!(graph
        .filter
        .contains("format=yuva420p,scale=1080:1920,setsar=1"));
    assert!(graph
        .filter
        .contains("overlay=x=0:y=0:enable='gte(round(t*30),15)*lt(round(t*30),30)'"));
    assert!(!graph.filter.contains("fade="));
    project.overlays[0].layer = layer("#112234", 0.4);
    assert_ne!(keys(&project, ""), original);
    project.overlays[0].layer = layer("#112233", 1.);
    assert_ne!(keys(&project, ""), original);
}

#[test]
fn shape_png_keys_include_fill_and_motion_and_map_the_center_on_both_canvases() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    let layer = |fill: &str| {
        let element: ::native_overlay::cover::Element = serde_json::from_value(serde_json::json!({
            "id":1,"kind":"sticker","src":"shape:rect","x":960,"y":540,
            "rotation":0,"size":900,"aspect":450,"flip":false,
            "shape":{"fill":fill,"radius":0}
        }))
        .unwrap();
        let image = element.render_overlay(|_| panic!("asset lookup")).unwrap();
        OverlayLayer::Image {
            png: STANDARD
                .decode(image.image.split_once(',').unwrap().1)
                .unwrap(),
            x: image.x,
            y: image.y,
            animation: ArtworkAnimation::None,
            keyframes: vec![],
            skip: 0.,
        }
    };
    project.overlays[0].layer = layer("#FFFFFF");
    let white = keys(&project, "");
    project.overlays[0].layer = layer("#85E3FF");
    let cyan = keys(&project, "");
    assert_ne!(white, cyan);
    let OverlayLayer::Image { keyframes, .. } = &mut project.overlays[0].layer else {
        unreachable!()
    };
    *keyframes = serde_json::from_value(serde_json::json!([
        {"frame":0,"opacity":0}, {"frame":12,"dx":100}
    ]))
    .unwrap();
    assert_ne!(cyan, keys(&project, ""));
    let shown = segment_overlays(&project.overlays, 0., 1.);
    for (canvas, center) in [
        ((1920, 1080), "960.000000000-overlay_w/2"),
        ((1080, 1920), "540.000000000-overlay_w/2"),
    ] {
        let graph = overlay_filter_for_canvas(&shown, 1, 30., (0., 48000), "joined", canvas);
        assert!(graph.audio.is_empty());
        assert_eq!(graph.filter.matches("[1:v]").count(), 1);
        assert!(graph.filter.contains(center));
        assert!(graph.filter.contains("alpha(X,Y)"));
    }
}

#[test]
fn artwork_clones_one_picture_and_keys_the_original_animation_phase() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    let still = keys(&project, "");
    let update = |project: &mut ProjectRender, kind, hidden| {
        let OverlayLayer::Image {
            animation, skip, ..
        } = &mut project.overlays[0].layer
        else {
            unreachable!()
        };
        *animation = kind;
        *skip = hidden;
        keys(project, "")
    };
    assert_eq!(still, update(&mut project, ArtworkAnimation::None, 0.1));
    let pop = update(&mut project, ArtworkAnimation::Pop, 0.);
    assert_ne!(still, pop);
    assert_ne!(pop, update(&mut project, ArtworkAnimation::Rise, 0.));
    assert_ne!(pop, update(&mut project, ArtworkAnimation::Pop, 0.1));
    let shown = segment_overlays(&project.overlays, 0., 0.5);
    let graph = overlay_filter(&shown, 1, 30., (0., 24000), "joined");
    assert_eq!(graph.filter.matches("[1:v]").count(), 1);
    assert!(graph.filter.contains("tpad=stop_mode=clone:stop=7"));
    assert!(graph
        .filter
        .contains("trim=start_frame=4,settb=AVTB,setpts='(N+0+11*gt(N,3))/30/TB'"));
    assert!(graph.filter.contains("if(eq(round(t*30),0),1.037500000,"));
    let tail = segment_overlays(&project.overlays, 0.9, 1.);
    let graph = overlay_filter(&tail, 1, 30., (0.9, 4800), "joined");
    assert!(graph
        .filter
        .contains("fade=out:s=0:n=5:alpha=1,trim=start_frame=2"));
    assert!(!graph.filter.contains("fade=in"));
}

#[test]
fn artwork_keyframes_key_the_curve_and_phase_without_expanding_long_holds() {
    let mut project = job(vec![clip(false, 30.)], 0., 0.);
    let still = keys(&project, "");
    let update = |project: &mut ProjectRender, ease: &str, dx: f64, hidden: f64| {
        let OverlayLayer::Image {
            keyframes, skip, ..
        } = &mut project.overlays[0].layer
        else {
            unreachable!()
        };
        *skip = hidden;
        *keyframes = serde_json::from_value(serde_json::json!([
            {"frame":2, "opacity":0.5, "easing":ease}, {"frame":12, "dx":dx}
        ]))
        .unwrap();
        keys(project, "")
    };
    let original = update(&mut project, "linear", 80., 0.);
    assert_ne!(original, still);
    assert_ne!(original, update(&mut project, "ease", 80., 0.));
    let full = keys(&project, "");
    let OverlayLayer::Image { keyframes, .. } = &mut project.overlays[0].layer else {
        unreachable!()
    };
    keyframes[0].ease_range = Some([0.25, 1.]);
    assert_ne!(full, keys(&project, ""));
    assert_ne!(original, update(&mut project, "linear", 81., 0.));
    assert_ne!(original, update(&mut project, "linear", 80., 0.1));
    let shown = segment_overlays(&project.overlays, 0.5, 1.);
    let graph = overlay_filter(&shown, 1, 30., (0.5, 24000), "joined");
    assert_eq!(graph.filter.matches("[1:v]").count(), 1);
    assert!(graph.filter.contains("tpad=stop_mode=clone:stop=0,"));
    assert!(graph.filter.contains("round(T*30)"));
    assert!(graph.filter.contains("round(t*30)"));
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn native_artwork_export_animates_one_png_across_a_segment_cut() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("black.mp4");
    let png = directory.path().join("marker.png");
    let output = directory.path().join("out.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x180:r=30:d=1",
            "-c:v",
            "libx264",
        ],
        &source,
    )
    .await;
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=white:s=600x240",
            "-frames:v",
            "1",
        ],
        &png,
    )
    .await;
    let main = RenderClip {
        path: source,
        start: 0.,
        duration: 1.,
        file_duration: 1.,
        ..clip(false, 30.)
    };
    let marker = |animation, x| RenderOverlay {
        start: 12. / 30.,
        end: 25. / 30.,
        layer: OverlayLayer::Image {
            png: std::fs::read(&png).unwrap(),
            x,
            y: 420.,
            animation,
            keyframes: vec![],
            skip: 0.,
        },
    };
    // Trim two frames permanently, then hide one with a main-track
    // trim. The surviving ease must still sample original frames 3–12.
    let mut artwork: crate::project::Overlay = serde_json::from_value(serde_json::json!({
        "id":"marker", "clip_id":"clip", "kind":"text", "element":{},
        "start":0, "duration":14. / 30.,
        "keyframes":[
            {"frame":0,"dx":-480,"dy":-60,"scale":0.5,"opacity":0.2,"easing":"ease"},
            {"frame":12,"dx":480,"dy":60},
            {"frame":14,"dx":240,"scale":0.6,"opacity":0.5}
        ]
    }))
    .unwrap();
    artwork.trim_keyframes(2, 30.).unwrap();
    let project = ProjectRender {
        overlays: vec![
            marker(ArtworkAnimation::Pop, 180.),
            marker(ArtworkAnimation::Rise, 1140.),
            // Top row: a cropped PNG with a partially trimmed ease.
            // The custom curve overrides the preset, even across the cut.
            RenderOverlay {
                start: 12. / 30.,
                end: 25. / 30.,
                layer: OverlayLayer::Image {
                    png: std::fs::read(&png).unwrap(),
                    x: 660.,
                    y: 60.,
                    animation: ArtworkAnimation::Rise,
                    skip: 1. / 30.,
                    keyframes: artwork.keyframes,
                },
            },
        ],
        output: &output,
        ..job(vec![main], 0., 0.)
    };
    let limits = SegmentLimits {
        seconds: 0.5,
        parts: 16,
    };
    let stats = render_with_encoder(&NoopReporter, &project, limits, "libx264")
        .await
        .unwrap();
    assert_eq!(stats.segments, 2);
    let decoded = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args(["-vf", "format=gray", "-f", "rawvideo", "-"])
        .output()
        .await
        .unwrap();
    assert!(decoded.status.success());
    assert_eq!(decoded.stdout.len(), 30 * 320 * 180);
    let pixel = |frame: usize, x: usize, y: usize| decoded.stdout[(frame * 180 + y) * 320 + x];
    // The first frame after the cut is the overshoot, not a second entrance.
    for (frame, width, top, alpha) in [
        (12, 80, 76, 36),
        (15, 104, 71, 146),
        (18, 100, 70, 255),
        (24, 92, 67, 51),
    ] {
        let measured = (0..160).filter(|&x| pixel(frame, x, 90) > 16).count();
        assert!(
            measured.abs_diff(width) <= 3,
            "frame {frame}: width {measured}"
        );
        let y = (62..180).find(|&y| pixel(frame, 240, y) > 16).unwrap();
        assert!(y.abs_diff(top) <= 2, "frame {frame}: top {y}");
        assert!(pixel(frame, 240, 90).abs_diff(alpha) <= 10);
    }
    assert!(pixel(11, 80, 90) < 10 && pixel(25, 240, 90) < 10);
    // Measure the decoded result against the original, untrimmed
    // smoothstep on every eased frame, including the segment join.
    let eased = (12..=21).map(|frame| {
        let t = (frame - 9) as f64 / 12.;
        let s = t * t * (3. - 2. * t);
        (
            frame,
            (80. + 160. * s).round() as usize,
            (20. + 20. * s).round() as usize,
            (50. + 50. * s).round() as usize,
            (51. + 204. * s).round() as u8,
        )
    });
    for (frame, x, y, width, alpha) in eased.chain([
        (22, 220, 35, 80, 191), // linear return
        (24, 200, 30, 60, 128), // held endpoint
    ]) {
        let row: Vec<_> = (0..320).filter(|&i| pixel(frame, i, y) > 16).collect();
        assert!(row.len().abs_diff(width) <= 3, "width at frame {frame}");
        assert!(row[0].abs_diff(x - width / 2) <= 3, "x at frame {frame}");
        let top = (0..62).find(|&i| pixel(frame, x, i) > 16).unwrap();
        assert!(top.abs_diff(y - width / 5) <= 3, "y at frame {frame}");
        assert!(
            pixel(frame, x, y).abs_diff(alpha) <= 10,
            "opacity at frame {frame}"
        );
    }
    assert!(pixel(11, 105, 23) < 10 && pixel(25, 200, 30) < 10);
}

#[test]
fn overlays_are_laid_over_the_joined_clips_in_order() {
    let overlays = [
        RenderOverlay {
            start: 1.0,
            end: 4.0,
            layer: video_layer(true, 0.0),
        },
        RenderOverlay {
            start: 2.0,
            end: 3.5,
            layer: OverlayLayer::Image {
                png: Vec::new(),
                x: -10.4,
                y: 20.6,
                animation: ArtworkAnimation::None,
                keyframes: vec![],
                skip: 0.,
            },
        },
        RenderOverlay {
            start: 0.0,
            end: 9.0,
            layer: video_layer(false, 90.0),
        },
    ];
    let shown = segment_overlays(&overlays, 0.0, 10.0);
    let graph = overlay_filter(&shown, 2, 30.0, (0.0, 480_000), "joined");
    let filter = &graph.filter;
    // The video is read from a second before its in point, scaled to an
    // even width and moved to its place in time.
    assert!(filter.contains(
            "[2:v]fps=30:start_time=0,tpad=stop_mode=clone:stop_duration=4.000000,\
             trim=start=1.000000:duration=3.000000,setpts=PTS-STARTPTS,scale=642:-2,setsar=1,format=yuva420p,\
             setpts=PTS+1.000000/TB[ov0]"
        ));
    assert!(filter.contains(
        "[joined][ov0]overlay=x=1500.000-overlay_w/2:y=800.000-overlay_h/2:eof_action=repeat:\
             enable='gte(t,1.000000)*lt(t,4.000000)'[layer0]"
    ));
    // Its sound starts with it and lasts the whole segment.
    assert!(filter.contains("[2:a]aresample=48000:async=1:first_pts=0,atrim=start_sample=48000,"));
    assert!(filter.contains(
        "atrim=duration=3.000000,volume=0.500,adelay=1000|1000,apad,atrim=end_sample=480000[oa0]"
    ));
    // Pictures are placed by their top left, each over the layer before.
    assert!(filter.contains("[3:v]format=rgba[ov1]"));
    assert!(filter.contains(
        "[layer0][ov1]overlay=x=-10:y=21:enable='gte(t,2.000000)*lt(t,3.500000)'[layer1]"
    ));
    assert!(filter.contains("rotate=1.570796:c=black@0:ow=rotw(1.570796):oh=roth(1.570796)"));
    assert!(!filter.contains("[4:a]"));
    assert_eq!(
        (graph.video.as_str(), graph.audio.as_slice()),
        ("layer2", &["oa0".to_string()][..])
    );
    assert_eq!(
        mix_filter("maina", &graph.audio),
        "[maina][oa0]amix=inputs=2:duration=first:dropout_transition=0,volume=2[outa];\n"
    );
    // Without overlays the joined clips are used as they are.
    let none = overlay_filter(&[], 2, 30.0, (0.0, 480_000), "joined");
    assert_eq!((none.filter.as_str(), none.video.as_str()), ("", "joined"));
}

#[test]
fn a_see_through_video_overlay_fades_its_alpha_after_rotating() {
    let mut faded = video_layer(false, 90.0);
    if let OverlayLayer::Video(layer) = &mut faded {
        layer.opacity = 0.4;
    }
    let overlays = [RenderOverlay {
        start: 0.0,
        end: 3.0,
        layer: faded,
    }];
    let shown = segment_overlays(&overlays, 0.0, 10.0);
    let graph = overlay_filter(&shown, 1, 30.0, (0.0, 480_000), "joined");
    assert!(graph
        .filter
        .contains("oh=roth(1.570796),lutyuv=a=val*0.400,setpts=PTS+0.000000/TB[ov0]"));
    // Opaque, it is laid on as it is.
    let opaque = [RenderOverlay {
        start: 0.0,
        end: 3.0,
        layer: video_layer(false, 0.0),
    }];
    let graph = overlay_filter(
        &segment_overlays(&opaque, 0.0, 10.0),
        1,
        30.0,
        (0.0, 480_000),
        "joined",
    );
    assert!(!graph.filter.contains("lutyuv"));
}

#[test]
fn overlays_go_on_in_the_segments_after_the_one_they_start_in() {
    let mut held = video_layer(true, 0.0);
    if let OverlayLayer::Video(layer) = &mut held {
        layer.duration = 5.0;
    }
    let overlays = [
        RenderOverlay {
            start: 0.0,
            end: 2.5,
            layer: video_layer(true, 0.0),
        },
        RenderOverlay {
            start: 1.0,
            end: 4.0,
            layer: video_layer(true, 0.0),
        },
        RenderOverlay {
            start: 1.0,
            end: 9.0,
            layer: held,
        },
    ];
    // The first ends where the segment starts.
    let shown = segment_overlays(&overlays, 2.5, 10.0);
    let spans: Vec<_> = shown
        .iter()
        .map(|item| (item.index, item.start, item.end))
        .collect();
    assert_eq!(spans, [(1, 2.5, 4.0), (2, 2.5, 9.0)]);
    let OverlayLayer::Video(layer) = &overlays[1].layer else {
        unreachable!()
    };
    // 1.5 s past its in point at 3 s, read from a second before.
    assert_eq!(shown[0].seek(layer), (3.5, 1.0));
    let graph = overlay_filter(&shown, 1, 30.0, (2.5, 360_000), "joined");
    assert!(graph.filter.contains(
            "[1:v]fps=30:start_time=0,tpad=stop_mode=clone:stop_duration=2.500000,trim=start=1.000000:duration=1.500000,"
        ));
    assert!(graph.filter.contains("setpts=PTS+2.500000/TB[ov0]"));
    assert!(graph
        .filter
        .contains("enable='gte(t,2.500000)*lt(t,4.000000)'[layer0]"));
    // Its sound goes on at the start of the segment.
    assert!(graph.filter.contains(
        "atrim=duration=1.500000,volume=0.500,adelay=0|0,apad,atrim=end_sample=360000[oa0]"
    ));
    // 4.5 s into a file of 5 s: read from its last two seconds, so that
    // its last frame is there to hold.
    let OverlayLayer::Video(layer) = &overlays[2].layer else {
        unreachable!()
    };
    let (seek, skip) = shown[1].seek(layer);
    assert_eq!(seek, 3.0);
    assert!((skip - 1.5).abs() < 1e-9);
    assert!(graph.filter.contains(
        "tpad=stop_mode=clone:stop_duration=8.000000,trim=start=1.500000:duration=6.500000,"
    ));
}

/// Keeps the progress it is given.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<StageProgress>>>);

#[async_trait::async_trait]
impl ProgressReporterTrait for Recorder {
    async fn update(&self, _content: &str) {}
    async fn progress(&self, progress: StageProgress) {
        self.0.lock().unwrap().push(progress);
    }
    async fn finish(&self, _success: bool, _message: &str) {}
}

#[tokio::test]
async fn segments_rendering_at_once_report_one_progress() {
    let recorder = Recorder::default();
    let progress = SegmentProgress::new(&recorder, 2, 10.0);
    let (first, second) = (progress.segment(0, 4.0), progress.segment(1, 6.0));
    let at = |processed: f64, speed: f64| StageProgress {
        stage: "导出切片".to_string(),
        processed,
        total: Some(6.0),
        speed: Some(speed),
    };
    first.progress(at(2.0, 1.5)).await;
    second.progress(at(3.0, 2.0)).await;
    first.finished().await;
    // Past its end, as FFmpeg can report, it counts as done.
    second.progress(at(7.0, 2.5)).await;
    let reported: Vec<_> = recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|progress| (progress.processed, progress.total, progress.speed))
        .collect();
    assert_eq!(
        reported,
        [
            (2.0, Some(10.0), Some(1.5)),
            (5.0, Some(10.0), Some(3.5)),
            // The first reports itself done, and no longer adds its speed.
            (7.0, Some(10.0), Some(2.0)),
            (10.0, Some(10.0), Some(2.5)),
        ]
    );
}

#[test]
fn segments_take_the_image_danmaku_on_screen_during_them() {
    let image = |start: f64| ImageDanmu {
        image: crate::danmu2ass::DanmuImage {
            path: PathBuf::from("emoji.png"),
            width: 40.0,
            height: 40.0,
        },
        start,
        end: start + 8.0,
        top: 0.0,
        from: 1280.0,
        to: -40.0,
    };
    let images = [image(0.0), image(5.0), image(20.0)];
    let starts = |from: f64, to: f64| -> Vec<f64> {
        segment_danmaku(&images, from, to)
            .iter()
            .map(|image| image.start)
            .collect()
    };
    // Scrolling from its start to its end.
    assert_eq!(starts(10.0, 20.0), [5.0]);
    assert_eq!(starts(19.0, 21.0), [20.0]);
    assert_eq!(starts(0.0, 30.0), [0.0, 5.0, 20.0]);
}

const ASS: &str = "[Script Info]\nPlayResX: 1920\n\n[V4+ Styles]\nFormat: Name, Fontname\n\
        Style: Default,Arial\n\n[Events]\nFormat: Layer, Start, End, Style, Text\n\
        Dialogue: 0,0:00:01.00,0:00:02.50,Default,one, two\n\
        Comment: 0,0:00:00.00,0:00:09.00,Default,note\n\
        Dialogue: 0,0:01:00.00,0:01:01.00,Default,later\n";

#[test]
fn ass_events_are_read_with_their_times() {
    let document = AssDocument::parse(ASS);
    assert_eq!(document.events.len(), 2);
    assert_eq!(
        (document.events[0].start, document.events[0].end),
        (1.0, 2.5)
    );
    assert_eq!(document.events[0].content, "0,Default,one, two");
    assert_eq!(document.events[1].start, 60.0);
    // An excerpt keeps everything but the events not shown.
    let excerpt = document.excerpt(0.0, 10.0);
    assert!(excerpt.contains("Style: Default,Arial"));
    assert!(excerpt.contains("Format: Layer, Start, End, Style, Text"));
    assert!(excerpt.contains("Comment:"));
    assert!(excerpt.contains("one, two") && !excerpt.contains("later"));
    // Described by the frames it is on, from the start, and what it shows.
    let mut key = String::new();
    document.describe(&mut key, 0.5, 30.0, 60);
    assert!(key.ends_with("\n15 60 0,Default,one, two\n"), "{key}");
    // A segment with none of the events shown has nothing of them, not
    // even their styles, in its key.
    let mut none = String::new();
    document.describe(&mut none, 20.0, 30.0, 30);
    assert!(none.is_empty(), "{none}");
}

fn timed(id: &str, duration: f64) -> RenderClip {
    RenderClip {
        id: id.to_string(),
        path: PathBuf::from("a.mp4"),
        start: 0.0,
        duration,
        has_audio: true,
        fps: 30.0,
        file_duration: 0.0,
        volume: 1.0,
    }
}

fn sound(start: f64, end: f64, source_start: f64, seek: bool) -> RenderSound {
    RenderSound {
        path: PathBuf::from("music.wav"),
        start,
        end,
        source_start,
        seek,
        volume: 0.5,
        fade_in: 0.0,
        fade_out: 0.0,
        duck: Vec::new(),
    }
}

fn timed_segment(cut: f64, samples: u64) -> Segment {
    Segment {
        first_frame: 0,
        cut,
        frames: 0,
        samples,
        parts: Vec::new(),
    }
}

#[test]
fn sounds_are_placed_by_the_samples_of_the_segment_they_fall_in() {
    // The first segment's sound came out a sample longer than a second.
    let segments = [timed_segment(0.0, 48_001), timed_segment(1.0, 48_000)];
    let sample = project_samples(&segments);
    assert_eq!(sample(0.0), 0);
    assert_eq!(sample(0.5), 24_000);
    assert_eq!(sample(1.0), 48_001);
    assert_eq!(sample(1.5), 72_001);
    assert_eq!(sample(5.0), 96_001);
}

#[test]
fn ducking_has_one_multiplier_even_for_hours_of_dialogue() {
    let seconds = 36_000;
    let total = seconds * 48_000;
    let segments = [timed_segment(0.0, total)];
    let mut music = sound(0.0, seconds as f64, 5.0, false);
    music.fade_in = 1.0;
    music.duck = (0..=seconds)
        .map(|i| (i as f64, if i % 2 == 0 { 1.0 } else { 0.25 }))
        .collect();
    let other = sound(0.0, 2.0, 0.0, true);
    let sounds = [music, other];
    let mut placed = place_sounds(&sounds, &segments);
    let mut inputs = vec![ffmpeg_utils::MediaInput::file("dummy"); 4];
    let filter = sound_filter(&mut placed, total, &mut inputs).unwrap();
    assert_eq!(inputs.len(), 5);
    assert_eq!(filter.matches("amultiply").count(), 1);
    assert!(filter.contains("afade=t=in:ns=48000[dry0];\n[dry0][4:a]amultiply[sound0]"));
    assert!(filter.len() < 1500);
}

#[test]
fn ducking_rounds_each_knot_on_the_segment_clock_and_coalesces_equal_samples() {
    let segments = [timed_segment(0.0, 48_001), timed_segment(1.0, 48_000)];
    let mut music = sound(0.5, 2.0, 8.0, false);
    music.duck = vec![(0.5, 1.0), (1.0, 0.25), (1.000001, 0.25), (2.0, 1.0)];
    let sounds = [music];
    let placed = place_sounds(&sounds, &segments);
    assert_eq!(placed[0].duck, [(0, 1.0), (24_001, 0.25), (72_001, 1.0)]);
}

#[test]
fn sounds_are_mixed_on_as_few_lanes_as_they_overlap() {
    let segments = [timed_segment(0.0, 96_000)];
    let mut first = sound(0.0, 1.0, 3.0, false);
    first.fade_in = 0.25;
    let overlapping = sound(0.5, 1.5, 3.0, true);
    let mut after = sound(1.25, 2.0, 0.0, false);
    // Longer than the sound: all of it fades out.
    after.fade_out = 2.0;
    let mut silent = sound(0.0, 2.0, 0.0, false);
    silent.volume = 0.0;
    let sounds = [after, silent, overlapping, first];
    let mut placed = place_sounds(&sounds, &segments);
    assert_eq!(
        placed
            .iter()
            .map(|placed| (placed.first, placed.samples))
            .collect::<Vec<_>>(),
        vec![(0, 48_000), (24_000, 48_000), (60_000, 36_000)]
    );
    let mut inputs = Vec::new();
    let filter = sound_filter(&mut placed, 96_000, &mut inputs).unwrap();
    assert!(inputs.is_empty() && !filter.contains("amultiply"));
    // Read from the start of its file to 3 s in, or seeked to 1 s before.
    assert!(filter.contains("[2:a]aresample=48000:async=1:first_pts=0,atrim=start_sample=144000,"));
    assert!(filter.contains("[3:a]aresample=48000:async=1:first_pts=0,atrim=start_sample=48000,"));
    assert!(filter.contains("atrim=end_sample=48000,volume=0.500,afade=t=in:ns=12000[sound0]"));
    assert!(
        filter.contains("atrim=end_sample=36000,volume=0.500,afade=t=out:ss=0:ns=36000[sound2]")
    );
    // The first and the last on one lane with 0.25 s of silence between
    // them, the one overlapping both on another after 0.5 s.
    assert!(filter.contains("anullsrc=r=48000:cl=stereo,atrim=end_sample=12000,"));
    assert!(filter
        .contains("[sound0][gap2][sound2]concat=n=3:v=0:a=1,apad,atrim=end_sample=96000[lane0]"));
    assert!(filter.contains("[gap1][sound1]concat=n=2:v=0:a=1,apad,atrim=end_sample=96000[lane1]"));
    assert!(filter.ends_with(
        "[main][lane0][lane1]amix=inputs=3:duration=first:dropout_transition=0,volume=3[outa];\n"
    ));
    assert!(place_sounds(&[sound(1.0, 1.0, 0.0, false)], &segments).is_empty());
}

#[test]
fn a_clip_turned_down_sounds_so_in_segments_of_its_own() {
    let segment = one_segment(&[2.5], 30.0);
    let mut quiet = clip(true, 30.0);
    quiet.volume = 0.5;
    let filter = concat_filter(&[quiet], &segment, 30.0, "outa");
    assert!(filter.contains("asetpts=PTS-STARTPTS,volume=0.500,apad,"));
    let mut muted = clip(true, 30.0);
    muted.volume = 0.0;
    let filter = concat_filter(&[muted], &segment, 30.0, "outa");
    assert!(filter.contains("anullsrc") && !filter.contains("[0:a]"));

    let key = |volume: f64| {
        let mut clip = clip(true, 30.0);
        clip.volume = volume;
        keys(&job(vec![clip], 0.0, 0.0), "")
    };
    assert_eq!(key(0.5), key(0.5));
    assert_ne!(key(0.5), key(1.0));
    // The sounds of audio tracks are mixed in after the segments.
    let mut with_sounds = job(vec![clip(true, 30.0)], 0.0, 0.0);
    with_sounds.sounds = vec![sound(0.0, 2.0, 0.0, false)];
    assert_eq!(keys(&with_sounds, ""), key(1.0));
}

fn native_segment(start: f64, duration: f64) -> Segment {
    Segment {
        first_frame: (start * 30.0).round() as u64,
        cut: start,
        frames: (duration * 30.0).round() as u64,
        samples: (duration * SAMPLE_RATE).round() as u64,
        parts: Vec::new(),
    }
}

fn document_render<'a>(job: &'a ProjectRender<'a>, subtitle: &str, danmu: &str) -> Render<'a> {
    Render {
        job,
        directory: Path::new("."),
        resource: None,
        canvas: (1920, 1080),
        pipeline: hwaccel::RenderPipeline::cpu("libx264"),
        files: HashMap::new(),
        pictures: vec![None; job.overlays.len()],
        subtitles: Some(Subtitles {
            document: AssDocument::parse(subtitle),
        }),
        danmaku: Some(Danmaku {
            document: AssDocument::parse(danmu),
            images: Vec::new(),
            pictures: HashMap::new(),
        }),
        native_fonts: NativeFonts::default(),
    }
}

#[test]
fn native_documents_keep_project_time_and_subtitle_danmaku_order() {
    use ::native_overlay::SourceKind;
    let project = job(vec![clip(false, 30.0)], 0.0, 0.0);
    let render = document_render(&project, ASS, ASS);
    let segment = native_segment(2.0, 1.0);
    let spec = render.native_overlay(&segment).unwrap();
    assert_eq!((spec.start, spec.duration), (2.0, 1.0));
    assert_eq!((spec.width, spec.height, spec.fps), (1920, 1080, 30.0));
    assert_eq!(spec.input.documents.len(), 2);
    assert!(matches!(spec.input.documents[0].kind, SourceKind::Subtitle));
    assert!(matches!(spec.input.documents[1].kind, SourceKind::Danmaku));
    for document in &spec.input.documents {
        assert!(document.text.contains("0:00:01.00,0:00:02.50"));
        assert!(!document.text.contains("Default,later"));
    }
    assert_eq!(
            native_overlay_filter("subtitled", 5, spec.start),
            "[subtitled]format=bgra[native_base];\n\
             [5:v]setpts=PTS+2.000000/TB[native];\n\
             [native_base][native]overlay=x=0:y=0:eof_action=pass:repeatlast=0:format=rgb:alpha=premultiplied[native_overlaid];\n"
        );
}

#[test]
fn native_stream_skips_empty_segments() {
    let project = job(vec![clip(false, 30.0)], 0.0, 0.0);
    let segment = native_segment(1.0, 1.0);
    let render = document_render(&project, ASS, ASS);
    assert!(render.native_overlay(&native_segment(3.0, 1.0)).is_none());
    assert!(document_render(&project, "[Script Info]\n[Events]\n", "")
        .native_overlay(&segment)
        .is_none());
}

#[test]
fn image_only_danmaku_uses_the_native_stream() {
    let project = job(vec![clip(false, 30.0)], 0.0, 0.0);
    let mut render = document_render(&project, "", "");
    render.danmaku.as_mut().unwrap().images.push(ImageDanmu {
        image: crate::danmu2ass::DanmuImage {
            path: PathBuf::from("emoji.png"),
            width: 40.0,
            height: 40.0,
        },
        start: 1.0,
        end: 4.0,
        top: 0.0,
        from: 1280.0,
        to: -40.0,
    });
    let spec = render.native_overlay(&native_segment(2.0, 1.0)).unwrap();
    assert!(spec.input.documents.is_empty());
    assert_eq!(spec.input.images.len(), 1);
    assert!(render.native_overlay(&native_segment(4.0, 1.0)).is_none());
}

#[test]
fn native_font_identity_invalidates_only_subtitled_segments() {
    let project = job(vec![clip(false, 30.0)], 0.0, 0.0);
    let mut render = document_render(&project, ASS, "");
    let segment = native_segment(1.0, 1.0);
    let before = render.key(&segment, &[]);
    render.native_fonts.identity = "updated font".into();
    assert_ne!(before, render.key(&segment, &[]));
    let empty = native_segment(3.0, 1.0);
    let before = render.key(&empty, &[]);
    render.native_fonts.identity = "another font".into();
    assert_eq!(before, render.key(&empty, &[]));
}

#[tokio::test]
async fn native_font_cache_identity_uses_contents_not_temporary_paths() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    tokio::fs::write(first.path().join("font.TTF"), b"font one")
        .await
        .unwrap();
    tokio::fs::write(first.path().join("ignore.txt"), b"not a font")
        .await
        .unwrap();
    tokio::fs::write(second.path().join("font.TTF"), b"font one")
        .await
        .unwrap();
    let before = NativeFonts::load(Some(first.path())).await.unwrap();
    let moved = NativeFonts::load(Some(second.path())).await.unwrap();
    assert!(!before.identity.is_empty());
    assert_eq!(before.identity, moved.identity);
    tokio::fs::write(first.path().join("font.TTF"), b"font two")
        .await
        .unwrap();
    assert_ne!(
        before.identity,
        NativeFonts::load(Some(first.path()))
            .await
            .unwrap()
            .identity
    );
}

#[test]
fn empty_danmaku_does_not_share_segments_across_frame_rates() {
    let mut project = job(vec![clip(true, 25.0)], 0.0, 0.0);
    let original = keys(&project, "");
    project.fps = output_fps(&project.clips, true);
    assert_eq!(project.fps, 60.0);
    assert_ne!(original, keys(&project, ""));
}

#[test]
fn changing_output_settings_invalidates_cached_segments() {
    let mut project = job(vec![clip(true, 30.0)], 0.0, 0.0);
    let original = keys(&project, "");
    project.render_settings.priority = crate::project::EncodingPriority::Quality;
    let high = keys(&project, "");
    assert_ne!(original, high);
    project.render_settings.bitrate_kbps = 12_000;
    let bitrate = keys(&project, "");
    assert_ne!(high, bitrate);
    project.render_settings.codec = crate::project::VideoCodec::H264;
    assert_ne!(bitrate, keys(&project, ""));
    let codec = keys(&project, "");
    project.render_settings.resolution = crate::project::RenderResolution::FullHd1080p;
    assert_ne!(codec, keys(&project, ""));
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn selected_output_settings_render_and_replace_cached_video() {
    use crate::project::{EncodingPriority, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.mp4");
    let output = directory.path().join("output.mp4");
    let cache = directory.path().join("segments");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &source,
    )
    .await;
    let mut project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            id: "clip".into(),
            path: source,
            start: 0.0,
            duration: 1.0,
            has_audio: false,
            fps: 30.0,
            file_duration: 1.0,
            volume: 1.0,
        }],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: None,
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 10_000,
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    async fn render(project: &ProjectRender<'_>) -> RenderStats {
        render_with_encoder(&NoopReporter, project, SEGMENT_LIMITS, "libx264")
            .await
            .unwrap()
    }
    assert_eq!(render(&project).await.reused, 0);
    assert_eq!(render(&project).await.reused, 1);
    project.render_settings.bitrate_kbps = 4000;
    assert_eq!(render(&project).await.reused, 0);
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (320, 180));
    assert!((metadata.duration - 1.0).abs() < 0.1);
}

#[tokio::test]
async fn portrait_project_resolution_switches_to_landscape_1080p_with_pillarboxing() {
    use crate::project::{RenderResolution, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("portrait.mp4");
    let output = directory.path().join("output.mp4");
    let cache = directory.path().join("segments");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=white:s=180x320:r=30:d=0.2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &source,
    )
    .await;
    let mut project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            id: "portrait".into(),
            path: source,
            start: 0.0,
            duration: 0.2,
            has_audio: false,
            fps: 30.0,
            file_duration: 0.2,
            volume: 1.0,
        }],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: None,
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    for (resolution, dimensions) in [
        (RenderResolution::Original, (180, 320)),
        (RenderResolution::Square, (1080, 1080)),
        (RenderResolution::Portrait, (1080, 1920)),
        (RenderResolution::FullHd1080p, (1920, 1080)),
    ] {
        project.render_settings.resolution = resolution;
        let stats = render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
            .await
            .unwrap();
        assert_eq!(stats.reused, 0);
        let probe = ffmpeg_utils::probe_media(&output).await.unwrap();
        assert_eq!((probe.metadata.width, probe.metadata.height), dimensions);
        assert_eq!(probe.display_dimensions, dimensions);
    }

    // Decode independently and verify the portrait fills the canvas height,
    // remains centered at its original aspect ratio, and has black side bars.
    let frame = ffmpeg_command()
        .arg("-i")
        .arg(&output)
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        frame.status.success(),
        "{}",
        String::from_utf8_lossy(&frame.stderr)
    );
    assert_eq!(frame.stdout.len(), 1920 * 1080 * 3);
    let pixel = |x: usize, y: usize| &frame.stdout[(y * 1920 + x) * 3..][..3];
    for y in [10, 540, 1070] {
        for x in [10, 640, 1280, 1910] {
            assert!(pixel(x, y).iter().all(|channel| *channel < 10));
        }
        for x in [680, 960, 1240] {
            assert!(pixel(x, y).iter().all(|channel| *channel > 240));
        }
    }
}

#[tokio::test]
async fn native_generated_segments_keep_exact_pcm_cache_and_previous_export_without_cli() {
    assert_generated_segments(hwaccel::RenderPipeline::cpu("libx264")).await;
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[tokio::test]
#[ignore = "Requires a Vulkan Video GPU and the FFmpeg 9 SDK"]
async fn native_gpu_project_segments_keep_audio_cache_and_previous_export() {
    #[cfg(target_os = "windows")]
    let encoders = ["h264_vulkan", "hevc_vulkan"];
    #[cfg(target_os = "macos")]
    let encoders = ["h264_videotoolbox", "hevc_videotoolbox"];
    for encoder in encoders {
        eprintln!("native_gpu_project backend=vulkan encoder={encoder}");
        assert_generated_segments(hwaccel::RenderPipeline::gpu(encoder)).await;
    }
}

async fn assert_generated_segments(pipeline: hwaccel::RenderPipeline) {
    let encoder = pipeline.encoder;
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache [项目]'s");
    let output = directory.path().join("export.mp4");
    let mut project = ProjectRender {
        fps: DEFAULT_FPS,
        clips: vec![RenderClip::blank(0.2)],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: None,
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: crate::project::RenderSettings {
            codec: if encoder.starts_with("hevc_") {
                crate::project::VideoCodec::Hevc
            } else {
                crate::project::VideoCodec::H264
            },
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    let limits = SegmentLimits {
        seconds: 0.1,
        parts: 16,
    };
    let first =
        render_with_pipeline_and_resources(&NoopReporter, &project, limits, pipeline, Vec::new())
            .await
            .unwrap();
    assert_eq!(
        first,
        RenderStats {
            segments: 2,
            reused: 0
        }
    );
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (1920, 1080));
    assert_eq!(
        metadata.video_codec,
        if encoder.starts_with("hevc_") {
            "hevc"
        } else {
            "h264"
        }
    );
    assert_eq!(metadata.audio_codec, "aac");
    assert!((metadata.duration - 0.2).abs() < 1e-6);
    let mut wavs = 0;
    for entry in std::fs::read_dir(&cache).unwrap() {
        let path = entry.unwrap().path();
        assert!(is_segment_file(path.file_name().unwrap()));
        if path.extension().is_some_and(|extension| extension == "wav") {
            wavs += 1;
            let mut reader = hound::WavReader::open(path).unwrap();
            assert_eq!(reader.spec().sample_rate, 48_000);
            assert_eq!(reader.spec().channels, 2);
            assert_eq!(reader.spec().bits_per_sample, 16);
            assert_eq!(reader.spec().sample_format, hound::SampleFormat::Int);
            assert_eq!(reader.duration(), 4_800);
            assert!(reader.samples::<i16>().all(|sample| sample.unwrap() == 0));
        }
    }
    assert_eq!(wavs, 2);
    let again =
        render_with_pipeline_and_resources(&NoopReporter, &project, limits, pipeline, Vec::new())
            .await
            .unwrap();
    assert_eq!(
        again,
        RenderStats {
            segments: 2,
            reused: 2
        }
    );
    let previous = std::fs::read(&output).unwrap();
    let mut missing = sound(0.0, 0.2, 0.0, false);
    missing.path = directory.path().join("missing.wav");
    project.sounds.push(missing);
    assert!(render_with_pipeline_and_resources(
        &NoopReporter,
        &project,
        limits,
        pipeline,
        Vec::new()
    )
    .await
    .is_err());
    assert_eq!(std::fs::read(&output).unwrap(), previous);
    assert!(std::fs::read_dir(&cache)
        .unwrap()
        .all(|entry| is_segment_file(&entry.unwrap().file_name())));
}

#[tokio::test]
async fn cancelled_native_project_cleans_worker_assets_and_keeps_previous_export_without_cli() {
    assert_cancelled_native_project(hwaccel::RenderPipeline::cpu("libx264")).await;
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[tokio::test]
#[ignore = "Requires a Vulkan Video GPU and the FFmpeg 9 SDK"]
async fn native_gpu_project_cancellation_keeps_previous_export_and_releases_assets() {
    #[cfg(target_os = "windows")]
    let encoders = ["h264_vulkan", "hevc_vulkan"];
    #[cfg(target_os = "macos")]
    let encoders = ["h264_videotoolbox", "hevc_videotoolbox"];
    for encoder in encoders {
        eprintln!("native_gpu_cancel backend=vulkan encoder={encoder}");
        assert_cancelled_native_project(hwaccel::RenderPipeline::gpu(encoder)).await;
    }
}

async fn assert_cancelled_native_project(pipeline: hwaccel::RenderPipeline) {
    #[derive(Clone)]
    struct PauseOnProgress(Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>);
    #[async_trait]
    impl ProgressReporterTrait for PauseOnProgress {
        async fn update(&self, _: &str) {}
        async fn finish(&self, _: bool, _: &str) {}
        async fn progress(&self, _: StageProgress) {
            if let Some(ready) = self.0.lock().unwrap().take() {
                let _ = ready.send(());
            }
            std::future::pending::<()>().await;
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache");
    let output = directory.path().join("export.mp4");
    std::fs::write(&output, b"previous export").unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (render_output, render_cache) = (output.clone(), cache.clone());
    let task = tokio::spawn(async move {
        let project = ProjectRender {
            fps: DEFAULT_FPS,
            clips: vec![RenderClip::blank(60.0)],
            overlays: Vec::new(),
            sounds: Vec::new(),
            subtitle_ass: None,
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings {
                codec: crate::project::VideoCodec::H264,
                ..Default::default()
            },
            output: &render_output,
            segment_cache: Some(&render_cache),
        };
        render_with_pipeline_and_resources(
            &PauseOnProgress(Arc::new(Mutex::new(Some(ready)))),
            &project,
            SEGMENT_LIMITS,
            pipeline,
            Vec::new(),
        )
        .await
    });
    let observed = tokio::time::timeout(std::time::Duration::from_secs(20), started).await;
    task.abort();
    let stopped = task.await;
    assert!(
        matches!(&stopped, Err(error) if error.is_cancelled()),
        "unexpected render exit: {stopped:?}"
    );
    observed
        .expect("native project did not report progress")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if std::fs::read_dir(&cache)
                .unwrap()
                .all(|entry| is_segment_file(&entry.unwrap().file_name()))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("cancelled worker left partial files or graph assets");
    assert_eq!(std::fs::read(&output).unwrap(), b"previous export");
}

/// A job of `clips`, with a picture from `picture` to a second later at
/// `x`, without rendering it.
fn job(clips: Vec<RenderClip>, picture: f64, x: f64) -> ProjectRender<'static> {
    ProjectRender {
        fps: output_fps(&clips, false),
        clips,
        overlays: vec![RenderOverlay {
            start: picture,
            end: picture + 1.0,
            layer: OverlayLayer::Image {
                png: Vec::new(),
                x,
                y: 0.0,
                animation: ArtworkAnimation::None,
                keyframes: vec![],
                skip: 0.,
            },
        }],
        subtitle_ass: None,
        sounds: Vec::new(),
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: crate::project::RenderSettings::default(),
        output: Path::new("out.mp4"),
        segment_cache: None,
    }
}

fn keys(job: &ProjectRender, ass: &str) -> Vec<String> {
    let fps = job.fps;
    let danmaku = (!job.danmus.is_empty()).then(|| {
        let plan = crate::danmu2ass::danmu_render_plan(&job.danmus, &job.danmu_options, |_| None);
        Danmaku {
            document: AssDocument::parse(&plan.ass),
            images: plan.images,
            pictures: HashMap::new(),
        }
    });
    let render = Render {
        job,
        directory: Path::new("."),
        resource: None,
        canvas: (1920, 1080),
        pipeline: hwaccel::RenderPipeline::cpu("libx264"),
        files: HashMap::new(),
        pictures: job
            .overlays
            .iter()
            .map(|overlay| match &overlay.layer {
                OverlayLayer::Image { png, .. } => Some(digest(png)),
                _ => None,
            })
            .collect(),
        subtitles: Some(Subtitles {
            document: AssDocument::parse(ass),
        }),
        danmaku,
        native_fonts: NativeFonts::default(),
    };
    let clips: Vec<_> = job
        .clips
        .iter()
        .map(|clip| PlanClip {
            id: &clip.id,
            duration: clip.duration,
        })
        .collect();
    plan_segments(&clips, fps, SEGMENT_LIMITS)
        .iter()
        .map(|segment| {
            let overlays = shown_in_segment(job, segment);
            render.key(segment, &overlays)
        })
        .collect()
}

/// Subtitles at 1 s and 6 s, `shift` later.
fn subtitles(shift: f64, text: &str) -> String {
    let clock = |seconds: f64| {
        let centis = (seconds * 100.0).round() as u64;
        format!(
            "0:{:02}:{:02}.{:02}",
            centis / 6000,
            centis / 100 % 60,
            centis % 100
        )
    };
    format!(
        "[Script Info]\n\n[Events]\nFormat: Layer, Start, End, Style, Text\n\
             Dialogue: 0,{},{},Default,first\nDialogue: 0,{},{},Default,{text}\n",
        clock(1.0 + shift),
        clock(2.0 + shift),
        clock(6.0 + shift),
        clock(7.0 + shift),
    )
}

#[test]
fn segments_moved_by_whole_frames_keep_their_keys() {
    let ids = [
        anchor_id(0),
        plain_ids(1)[0].clone(),
        anchor_id(100),
        plain_ids(2)[1].clone(),
    ];
    let clips = |before: Option<f64>| {
        let mut clips: Vec<_> = ids
            .iter()
            .zip([2.0, 3.0, 2.5, 1.5])
            .map(|(id, duration)| timed(id, duration))
            .collect();
        if let Some(duration) = before {
            clips.insert(0, timed(&plain_ids(3)[2], duration));
        }
        clips
    };
    // Two segments: the clips from 0 s and from 5 s.
    let first = keys(&job(clips(None), 5.5, 10.0), &subtitles(0.0, "third"));
    assert_eq!(first.len(), 2);
    // A clip of 30 frames before them: they are the same, a second later.
    let moved = keys(&job(clips(Some(1.0)), 6.5, 10.0), &subtitles(1.0, "third"));
    assert_eq!(&moved[1..], &first[..]);
    // Moved by part of a frame, they are not.
    let nudged = keys(
        &job(clips(Some(1.0137)), 6.5137, 10.0),
        &subtitles(1.0137, "third"),
    );
    assert_ne!(&nudged[1..], &first[..]);
    // What a segment shows is in its key, and only in its own.
    let retitled = keys(&job(clips(None), 5.5, 10.0), &subtitles(0.0, "changed"));
    assert_eq!(
        (retitled[0] == first[0], retitled[1] == first[1]),
        (true, false)
    );
    let moved_picture = keys(&job(clips(None), 5.5, 20.0), &subtitles(0.0, "third"));
    assert_eq!(
        (moved_picture[0] == first[0], moved_picture[1] == first[1]),
        (true, false)
    );
}

#[test]
fn subtitles_and_danmaku_moved_by_whole_frames_keep_their_keys() {
    // Burning danmaku, at 60 FPS.
    let fps = 60.0;
    let ids = [anchor_id(0), plain_ids(1)[0].clone(), anchor_id(100)];
    let lead = plain_ids(3)[2].clone();
    // Material times of the subtitles, on the second clip, and the danmaku.
    let cues = [(0.4567, 1.2345), (2.0123, 2.7777)];
    let danmu_times = [123, 777, 1_450, 2_901];
    let render = |frames: u32, between_frames: bool| {
        let clips: Vec<_> = std::iter::once((lead.as_str(), 1.0 + f64::from(frames) / fps))
            .chain(ids.iter().map(String::as_str).zip([2.0, 3.0, 2.5]))
            .collect();
        let timeline = crate::project::Timeline {
            clips: clips
                .iter()
                .enumerate()
                .map(|(index, (id, duration))| crate::project::TimelineClip {
                    id: id.to_string(),
                    material_id: index as i64,
                    start: 0.0,
                    end: *duration,
                    volume: 1.0,
                })
                .collect(),
            ..crate::project::Timeline::default()
        };
        let material = |ts: &[i64]| -> Vec<DanmuEntry> {
            ts.iter()
                .map(|ts| DanmuEntry {
                    ts: *ts,
                    event_type: "danmu".into(),
                    content: format!("弹幕{ts}"),
                    emoji_content: None,
                    user_name: None,
                    price: None,
                    sc_duration: None,
                })
                .collect()
        };
        let on_second = material(&danmu_times);
        let danmus = timeline.map_danmus(fps, |id| (id == 2).then_some(&on_second[..]));
        // As the editor writes them, between frames, or as they are.
        let offset = clips[0].1 + clips[1].1;
        let at = |time: f64| {
            let time = offset + time;
            let time = if between_frames {
                ((time * fps - EPSILON).ceil() - 0.5) / fps
            } else {
                time
            };
            let centis = (time * 100.0).round() as u64;
            format!(
                "0:{:02}:{:02}.{:02}",
                centis / 6000,
                centis / 100 % 60,
                centis % 100
            )
        };
        let mut ass =
            "[Script Info]\n\n[Events]\nFormat: Layer, Start, End, Style, Text\n".to_string();
        for (start, end) in cues {
            ass.push_str(&format!(
                "Dialogue: 0,{},{},Default,cue\n",
                at(start),
                at(end)
            ));
        }
        let job = ProjectRender {
            fps,
            clips: clips
                .iter()
                .map(|(id, duration)| timed(id, *duration))
                .collect(),
            overlays: Vec::new(),
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus,
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: Path::new("out.mp4"),
            segment_cache: None,
        };
        // The lead clip's segment changes; those after it are compared.
        keys(&job, &ass)[1..].to_vec()
    };
    // The lead clip's segment, one with the subtitles and danmaku, and one
    // after.
    let before = render(0, true);
    assert_eq!(before.len(), 2);
    for frames in 1..=12 {
        assert_eq!(render(frames, true), before, "moved by {frames} frames");
    }
    // Subtitles at their own times change their segment's key for some
    // of these moves, as they fall on other frames once rounded.
    let loose = render(0, false);
    assert!((1..=12).any(|frames| render(frames, false)[0] != loose[0]));
}

#[tokio::test]
async fn only_the_segments_of_a_render_stay_before_it_writes_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let (kept, other) = ("a".repeat(32), "b".repeat(32));
    for name in [
        format!("{kept}.mp4"),
        format!("{kept}.wav"),
        format!("{other}.mp4"),
        format!("{other}.wav"),
        format!("image-{}.png", "c".repeat(32)),
        "segment0.txt".to_string(),
    ] {
        std::fs::write(directory.path().join(name), b"x").unwrap();
    }
    let segments: HashSet<&str> = [kept.as_str()].into_iter().collect();
    clean_cache(directory.path(), &segments, CacheKeep::BeforeRender).await;
    let mut left: Vec<_> = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    // Danmaku images and the render's own files are left to the cleanup
    // after it.
    assert_eq!(
        left,
        [
            format!("{kept}.mp4"),
            format!("{kept}.wav"),
            format!("image-{}.png", "c".repeat(32)),
            "segment0.txt".to_string(),
        ]
    );
}

#[tokio::test]
async fn the_cache_cleanup_after_a_render_keeps_and_marks_only_what_it_used() {
    let directory = tempfile::tempdir().unwrap();
    let (used, other, kept_image, other_image) = (
        "a".repeat(32),
        "b".repeat(32),
        format!("image-{}.png", "c".repeat(32)),
        format!("image-{}.png", "d".repeat(32)),
    );
    let old = UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    // (name, stays, marked used), covering names that only look like cache
    // files: a key of another length or not hex, and other extensions.
    let files = [
        (format!("{used}.mp4"), true, true),
        (format!("{used}.wav"), true, true),
        (kept_image.clone(), true, true),
        (format!("{other}.mp4"), false, false),
        (format!("{other}.wav"), false, false),
        (other_image, false, false),
        ("e".repeat(31) + ".mp4", true, false),
        ("z".repeat(32) + ".mp4", true, false),
        (format!("{used}.mkv"), true, false),
        (format!("image-{}.jpg", "c".repeat(32)), true, false),
        ("segment0.txt".to_string(), true, false),
    ];
    for (name, _, _) in &files {
        let path = directory.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let segments: HashSet<&str> = [used.as_str()].into_iter().collect();
    let images: HashSet<&std::ffi::OsStr> =
        [std::ffi::OsStr::new(&kept_image)].into_iter().collect();
    clean_cache(directory.path(), &segments, CacheKeep::AfterRender(&images)).await;
    for (name, stays, marked) in files {
        let path = directory.path().join(&name);
        assert_eq!(path.exists(), stays, "{name}");
        if stays {
            // The filesystem may round the old time, so only a change far
            // larger than that counts as marking the file used.
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(
                modified > old + std::time::Duration::from_secs(60),
                marked,
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn segment_caches_beyond_the_limit_go_least_recently_used_first() {
    let root = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now();
    for (name, age) in [("old", 300), ("newer", 100), ("current", 400)] {
        let directory = root.path().join(name);
        std::fs::create_dir(&directory).unwrap();
        let file = directory.join("segment.mp4");
        std::fs::write(&file, vec![0; 300]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(age))
            .unwrap();
    }
    let current = root.path().join("current");
    let left = || {
        let mut names: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    // Rendered long ago, used now: it is the most recently used.
    let reused = root.path().join("old").join("segment.mp4");
    mark_used(&reused);
    let age = std::fs::metadata(&reused).unwrap().modified().unwrap();
    assert!(now.duration_since(age).unwrap_or_default().as_secs() < 5);
    limit_segment_caches(root.path(), &current, 700).await;
    assert_eq!(left(), ["current", "old"]);
    // The current project's stays, even over the limit.
    limit_segment_caches(root.path(), &current, 100).await;
    assert_eq!(left(), ["current"]);
}

#[test]
fn frame_rate_follows_the_fastest_clip_within_limits() {
    assert_eq!(
        output_fps(&[clip(true, 25.0), clip(true, 29.97)], false),
        29.97
    );
    assert_eq!(output_fps(&[clip(true, 120.0)], false), 60.0);
    assert_eq!(output_fps(&[clip(true, 0.0)], false), DEFAULT_FPS);
    // Danmaku scrolls smoothly only at 60 FPS or more.
    assert_eq!(output_fps(&[clip(true, 30.0)], true), 60.0);
}

#[derive(Clone)]
struct NoopReporter;

#[async_trait::async_trait]
impl ProgressReporterTrait for NoopReporter {
    async fn update(&self, _content: &str) {}
    async fn finish(&self, _success: bool, _message: &str) {}
}

async fn run_ffmpeg(args: &[&str], output: &Path) {
    let result = ffmpeg_command()
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(args)
        .arg("-y")
        .arg(output)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// Average RGB of the frame at `seconds`, scaled down to one pixel.
async fn average_color(file: &Path, seconds: f64) -> [u8; 3] {
    let result = ffmpeg_command()
        .args(["-v", "error", "-ss", &seconds.to_string(), "-i"])
        .arg(file)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "crop=iw/2:ih/2,scale=1:1",
            "-f",
            "rawvideo",
        ])
        .args(["-pix_fmt", "rgb24", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    [result.stdout[0], result.stdout[1], result.stdout[2]]
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn a_clip_longer_than_its_file_keeps_its_timeline_length() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    let clip = |path: &Path, duration: f64, has_audio: bool| RenderClip {
        id: String::new(),
        path: path.to_path_buf(),
        start: 0.0,
        duration,
        has_audio,
        fps: 30.0,
        file_duration: 2.0,
        volume: 1.0,
    };
    // The timeline allows a clip to end a little after its file.
    render_project_with_resources(
        &NoopReporter,
        ProjectRender {
            fps: 30.0,
            clips: vec![clip(&red, 2.4, true), clip(&blue, 2.0, false)],
            overlays: Vec::new(),
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        Vec::new(),
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 4.4).abs() < 0.1,
        "{}",
        metadata.duration
    );
    // The second clip starts where the timeline puts it, not early.
    let padded = average_color(&output, 2.2).await;
    assert!(padded[0] > 150 && padded[2] < 80, "{padded:?}");
    let second = average_color(&output, 2.6).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");

    // Far longer than its file, in segments of 1.5 s: those after the
    // file's end still show its last frame.
    render_in_segments(
        &NoopReporter,
        &ProjectRender {
            fps: 30.0,
            clips: vec![clip(&red, 6.0, true), clip(&blue, 2.0, false)],
            overlays: Vec::new(),
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        SegmentLimits {
            seconds: 1.5,
            parts: 16,
        },
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 8.0).abs() < 0.1,
        "{}",
        metadata.duration
    );
    for seconds in [3.2, 5.5] {
        let held = average_color(&output, seconds).await;
        assert!(held[0] > 150 && held[2] < 80, "{seconds} s: {held:?}");
    }
    let second = average_color(&output, 6.5).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");
}

#[test]
fn black_after_the_clips_lasts_whole_frames() {
    assert_eq!(RenderClip::blank(0.001).planned_duration(30.0), 1.0 / 30.0);
    assert_eq!(RenderClip::blank(1.0).planned_duration(30.0), 1.0);
    assert_eq!(RenderClip::blank(1.01).planned_duration(30.0), 31.0 / 30.0);
    // Other clips last as the timeline has them.
    assert_eq!(clip(true, 30.0).planned_duration(30.0), 2.5);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn overlays_running_past_the_clips_show_over_black() {
    let directory = tempfile::tempdir().unwrap();
    let [red, blue] = ["red", "blue"].map(|color| directory.path().join(format!("{color}.mp4")));
    for (path, color) in [(&red, "red"), (&blue, "blue")] {
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={color}:s=320x180:r=30:d=4"),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ],
            path,
        )
        .await;
    }
    let output = directory.path().join("out.mp4");
    render_project_with_resources(
        &NoopReporter,
        ProjectRender {
            fps: 30.0,
            clips: vec![
                RenderClip {
                    id: String::new(),
                    path: red.clone(),
                    start: 0.0,
                    duration: 2.0,
                    has_audio: false,
                    fps: 30.0,
                    file_duration: 4.0,
                    volume: 1.0,
                },
                RenderClip::blank(2.0),
            ],
            // Over the whole picture, from 1 s until past the clips.
            overlays: vec![RenderOverlay {
                start: 1.0,
                end: 3.5,
                layer: OverlayLayer::Video(VideoLayer {
                    path: blue.clone(),
                    source_start: 0.0,
                    playback_rate: None,
                    crop: None,
                    duration: 4.0,
                    has_audio: false,
                    x: 960.0,
                    y: 540.0,
                    width: 1920.0,
                    rotation: 0.0,
                    motion: None,
                    volume: 1.0,
                    opacity: 1.0,
                }),
            }],
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        Vec::new(),
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 4.0).abs() < 0.1,
        "{}",
        metadata.duration
    );
    // The clip, then the overlay, on past the clip, then black.
    let clip = average_color(&output, 0.5).await;
    assert!(clip[0] > 150 && clip[2] < 80, "{clip:?}");
    for seconds in [1.5, 3.0] {
        let overlay = average_color(&output, seconds).await;
        assert!(
            overlay[2] > 150 && overlay[0] < 80,
            "{seconds} s: {overlay:?}"
        );
    }
    let black = average_color(&output, 3.8).await;
    assert!(black.iter().all(|value| *value < 30), "{black:?}");
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn cuts_between_frames_keep_later_clips_on_the_timeline() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    // Twenty clips of 30.6 frames, red and blue in turn.
    let clips = (0..20)
        .map(|index| RenderClip {
            id: String::new(),
            path: if index % 2 == 0 { &red } else { &blue }.clone(),
            start: 0.0,
            duration: 1.02,
            has_audio: index % 2 == 0,
            fps: 30.0,
            file_duration: 2.0,
            volume: 1.0,
        })
        .collect();
    render_project_with_resources(
        &NoopReporter,
        ProjectRender {
            fps: 30.0,
            clips,
            overlays: Vec::new(),
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        Vec::new(),
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 20.4).abs() < 0.05,
        "{}",
        metadata.duration
    );
    // The last clip, blue, starts at 19.38 s as on the timeline.
    let before = average_color(&output, 19.33).await;
    assert!(before[0] > 150 && before[2] < 80, "{before:?}");
    let after = average_color(&output, 19.43).await;
    assert!(after[2] > 150 && after[0] < 80, "{after:?}");
}

fn text_danmu(ts: i64) -> DanmuEntry {
    DanmuEntry {
        ts,
        event_type: "danmu".into(),
        content: "弹幕".into(),
        emoji_content: None,
        user_name: None,
        price: None,
        sc_duration: None,
    }
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and native system fonts"]
async fn native_generated_subtitles_render_across_segments() {
    // Shrinking YUV directly to one RGB pixel is not an arithmetic mean:
    // on Windows even a pure black frame becomes [2, 0, 2]. Keep this
    // measurement local; other area_color users retain their existing path.
    async fn cropped_rgb(mut command: tokio::process::Command) -> Vec<u8> {
        let result = command
            .args(["-frames:v", "1", "-vf", "crop=1120:280:400:400"])
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout.len(), 1120 * 280 * 3);
        result.stdout
    }

    async fn mean_color(file: &Path, seconds: f64) -> [u8; 3] {
        let mut command = ffmpeg_command();
        command
            .args(["-v", "error", "-nostdin", "-ss", &seconds.to_string(), "-i"])
            .arg(file);
        let bytes = cropped_rgb(command).await;
        let (pixels, _) = bytes.as_chunks::<3>();
        let mut sums = [0u64; 3];
        for pixel in pixels {
            for (sum, value) in sums.iter_mut().zip(pixel) {
                *sum += u64::from(*value);
            }
        }
        let count = pixels.len() as u64;
        sums.map(|sum| (sum / count) as u8)
    }

    // Assert the measurement itself has no black-field colour offset,
    // independently of subtitles, native composition and video encoding.
    let mut black = ffmpeg_command();
    black.args([
        "-v",
        "error",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "color=black:s=1920x1080:r=30:d=1",
    ]);
    assert!(
        cropped_rgb(black).await.iter().all(|value| *value == 0),
        "pure black control must decode to zero in every RGB channel"
    );

    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("native.mp4");
    let cache = directory.path().join("segments");
    let ass = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n\
            [V4+ Styles]\n\
            Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
            Style: Default,Arial,100,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,5,0,0,0,1\n\n\
            [Events]\n\
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:00.20,0:00:00.80,Default,,0,0,0,,Native text 😀\n";
    let project = ProjectRender {
        fps: DEFAULT_FPS,
        clips: vec![RenderClip::blank(1.0)],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: Some(ass.into()),
        fonts_directory: None,
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: crate::project::RenderSettings::default(),
        output: &output,
        segment_cache: Some(&cache),
    };
    let limits = SegmentLimits {
        seconds: 0.5,
        parts: 16,
    };
    let stats = render_with_encoder(&NoopReporter, &project, limits, "libx264")
        .await
        .unwrap();
    assert_eq!(stats.segments, 2);
    assert_eq!(stats.reused, 0);
    // The cue crosses the cut: project timestamps must not restart there.
    for time in [0.3, 0.6] {
        let color = mean_color(&output, time).await;
        assert!(color[0] > 3, "missing native text at {time}: {color:?}");
    }
    for time in [0.0, 0.9] {
        let color = mean_color(&output, time).await;
        assert!(color[0] < 2, "text outside cue at {time}: {color:?}");
    }
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (1920, 1080));
    assert!((metadata.duration - 1.0).abs() < 0.1);
    assert!(!metadata.audio_codec.is_empty());
    let again = render_with_encoder(&NoopReporter, &project, limits, "libx264")
        .await
        .unwrap();
    assert_eq!(again.reused, 2);
}

/// Exports prepare a fonts directory for the subtitles' family, as the app
/// does. The burned text must still be what the preview draws: the same
/// renderer with the system fonts, whatever that directory holds.
#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and native system fonts"]
async fn generated_subtitles_burn_what_the_preview_draws() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("export.mp4");
    let ass = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n\
            [V4+ Styles]\n\
            Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
            Style: Default,Arial,96,&H0000C000,&H00FFFFFF,&H00FFFFFF,&H00000000,-1,0,0,0,100,100,0,0,1,6,0,5,0,0,0,1\n\n\
            [Events]\n\
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,你看你身上没有钱 Hello\n";
    let fonts = crate::handlers::subtitle_fonts::prepare_subtitle_font_directory(
        directory.path().to_path_buf(),
        "Arial".into(),
    )
    .await
    .unwrap();
    let project = ProjectRender {
        fps: DEFAULT_FPS,
        clips: vec![RenderClip::blank(1.0)],
        overlays: Vec::new(),
        sounds: Vec::new(),
        subtitle_ass: Some(ass.into()),
        fonts_directory: Some(fonts.path()),
        danmus: Vec::new(),
        danmu_options: Danmu2AssOptions::default(),
        render_settings: crate::project::RenderSettings::default(),
        output: &output,
        segment_cache: None,
    };
    render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();

    let [x, y, width, height] = [360, 440, 1200, 200];
    let input = ::native_overlay::RenderInput {
        documents: vec![::native_overlay::AssSource {
            text: ass.into(),
            kind: ::native_overlay::SourceKind::Subtitle,
        }],
        ..Default::default()
    };
    let preview = super::super::native_overlay::system_renderer(1920, 1080, input)
        .unwrap()
        .frame(0.5)
        .unwrap();
    let burned = ffmpeg_command()
        .args(["-v", "error", "-ss", "0.5", "-i"])
        .arg(&output)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!("crop={width}:{height}:{x}:{y}"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .await
        .unwrap()
        .stdout;
    assert_eq!(burned.len(), (width * height * 3) as usize);
    // Compare brightness, which the encoder keeps per pixel; colour is
    // shared between pixels and blurs along the edges of the letters.
    let luma = |[r, g, b]: [f64; 3]| 0.299 * r + 0.587 * g + 0.114 * b;
    let (mut ink, mut different) = (0, 0);
    for row in 0..height {
        for column in 0..width {
            let drawn = &preview[(((y + row) * 1920 + x + column) * 4) as usize..][..4];
            // Straight RGBA over the blank clip's black.
            let alpha = f64::from(drawn[3]) / 255.0;
            let expected = luma([0, 1, 2].map(|channel| f64::from(drawn[channel]) * alpha));
            let pixel = &burned[((row * width + column) * 3) as usize..][..3];
            let actual = luma([0, 1, 2].map(|channel| f64::from(pixel[channel])));
            ink += usize::from(expected > 64.0);
            different += usize::from((expected - actual).abs() > 32.0);
        }
    }
    assert!(ink > 20_000, "the preview draws no text: {ink} pixels");
    assert!(
        different * 100 < ink,
        "{different} burned pixels differ from the preview's {ink} text pixels"
    );
}

/// Render 1-3 s of a red 30 FPS clip and 0.5-2.5 s of a larger blue
/// 60 FPS clip without audio, then check the joined result.
async fn render_two_clips(subtitles: bool, danmaku: bool, limits: SegmentLimits) {
    let directory = tempfile::Builder::new()
        .prefix("project [it's]")
        .tempdir()
        .unwrap();
    let red = directory.path().join("red clip.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=640x360:r=60:d=3",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    let ass = super::super::subtitle_native::srt_to_ass(
        "1\n00:00:00,500 --> 00:00:03,500\nhello\n",
        "FontName=Arial,FontSize=24",
    )
    .unwrap();
    render_in_segments(
        &NoopReporter,
        &ProjectRender {
            fps: 60.0,
            clips: vec![
                RenderClip {
                    id: String::new(),
                    path: red.clone(),
                    start: 1.0,
                    duration: 2.0,
                    has_audio: true,
                    fps: 30.0,
                    file_duration: 4.0,
                    volume: 1.0,
                },
                RenderClip {
                    id: String::new(),
                    path: blue.clone(),
                    start: 0.5,
                    duration: 2.0,
                    has_audio: false,
                    fps: 60.0,
                    file_duration: 3.0,
                    volume: 1.0,
                },
            ],
            overlays: Vec::new(),
            subtitle_ass: subtitles.then_some(ass),
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: if danmaku {
                vec![text_danmu(500), text_danmu(2500)]
            } else {
                Vec::new()
            },
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        limits,
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (320, 180));
    assert_eq!(metadata.fps, 60.0);
    assert!(!metadata.audio_codec.is_empty());
    assert!(
        (metadata.duration - 4.0).abs() < 0.1,
        "{}",
        metadata.duration
    );
    let first = average_color(&output, 1.0).await;
    assert!(first[0] > 150 && first[2] < 80, "{first:?}");
    let second = average_color(&output, 3.0).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");
}

/// Average RGB of the `width`×`height` area at `x`, `y` in the frame at `seconds`.
async fn area_color(file: &Path, seconds: f64, [x, y, width, height]: [u32; 4]) -> [u8; 3] {
    let result = ffmpeg_command()
        .args(["-v", "error", "-ss", &seconds.to_string(), "-i"])
        .arg(file)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!("crop={width}:{height}:{x}:{y},scale=1:1"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    [result.stdout[0], result.stdout[1], result.stdout[2]]
}

/// Mean volume in dB of `duration` seconds of sound from `seconds` on.
async fn mean_volume(file: &Path, seconds: f64, duration: f64) -> f64 {
    let result = ffmpeg_command()
        .args([
            "-hide_banner",
            "-nostdin",
            "-ss",
            &seconds.to_string(),
            "-t",
        ])
        .arg(duration.to_string())
        .arg("-i")
        .arg(file)
        .args(["-af", "volumedetect", "-f", "null", "-"])
        .output()
        .await
        .unwrap();
    let log = String::from_utf8_lossy(&result.stderr);
    log.lines()
        .find_map(|line| line.split("mean_volume: ").nth(1))
        .and_then(|value| value.trim_end_matches(" dB").trim().parse().ok())
        .unwrap_or_else(|| panic!("no volume in {log}"))
}

async fn lay_videos_and_pictures(limits: SegmentLimits) {
    let directory = tempfile::tempdir().unwrap();
    // A silent red clip under a blue video with a tone and a green picture.
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &["-f", "lavfi", "-i", "color=c=red:s=320x180:r=30:d=4"]
            .into_iter()
            .chain(["-c:v", "libx264", "-preset", "ultrafast"])
            .collect::<Vec<_>>(),
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &blue,
    )
    .await;
    let green = directory.path().join("green.png");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=lime:s=200x100",
            "-frames:v",
            "1",
        ],
        &green,
    )
    .await;
    let video = |start: f64, end: f64, source_start: f64, [x, y, width, rotation]: [f64; 4]| {
        RenderOverlay {
            start,
            end,
            layer: OverlayLayer::Video(VideoLayer {
                path: blue.clone(),
                source_start,
                playback_rate: None,
                crop: None,
                duration: 6.0,
                has_audio: true,
                x,
                y,
                width,
                rotation,
                motion: None,
                volume: 1.0,
                opacity: 1.0,
            }),
        }
    };
    let output = directory.path().join("out.mp4");
    render_in_segments(
        &NoopReporter,
        &ProjectRender {
            fps: 30.0,
            clips: vec![RenderClip {
                id: String::new(),
                path: red.clone(),
                start: 0.0,
                duration: 4.0,
                has_audio: false,
                fps: 30.0,
                file_duration: 4.0,
                volume: 1.0,
            }],
            overlays: vec![
                // The top left quarter from 1 s to 3 s.
                video(1.0, 3.0, 2.0, [480.0, 270.0, 960.0, 0.0]),
                RenderOverlay {
                    start: 2.0,
                    end: 3.5,
                    layer: OverlayLayer::Image {
                        png: std::fs::read(&green).unwrap(),
                        x: 1600.0,
                        y: 900.0,
                        animation: ArtworkAnimation::None,
                        keyframes: vec![],
                        skip: 0.,
                    },
                },
                // Turned on its side, still centered where it was placed.
                video(0.0, 1.0, 2.0, [1440.0, 540.0, 400.0, 90.0]),
                // The bottom left quarter from 2 s to 3.5 s, though the
                // file has only 1 s left from its in point.
                video(2.0, 3.5, 5.0, [480.0, 810.0, 960.0, 0.0]),
            ],
            subtitle_ass: None,
            sounds: Vec::new(),
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            // This fixture samples a fixed 1920x1080 composition grid while
            // its source clips are 320x180.
            render_settings: crate::project::RenderSettings {
                resolution: crate::project::RenderResolution::FullHd1080p,
                ..Default::default()
            },
            output: &output,
            segment_cache: None,
        },
        limits,
    )
    .await
    .unwrap();

    // Overlays reaching past their span do not make the video longer.
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (1920, 1080));
    assert!(
        (metadata.duration - 4.0).abs() < 0.05,
        "{}",
        metadata.duration
    );
    let quarter = [100, 100, 760, 340];
    let is = |color: [u8; 3], [r, g, b]: [bool; 3]| {
        let high = |value: u8, on: bool| if on { value > 150 } else { value < 80 };
        high(color[0], r) && high(color[1], g) && high(color[2], b)
    };
    let (red, blue, green) = (
        [true, false, false],
        [false, false, true],
        [false, true, false],
    );
    for (seconds, area, expected) in [
        (0.5, quarter, red),
        (1.5, quarter, blue),
        (3.5, quarter, red),
        (1.5, [1620, 910, 160, 80], red),
        (2.5, [1620, 910, 160, 80], green),
        (3.8, [1620, 910, 160, 80], red),
        // 400 wide and 225 high on its side: blue 1440±100 across, red past it.
        (0.5, [1360, 330, 160, 420], blue),
        (0.5, [1560, 330, 60, 420], red),
        (1.5, [1360, 330, 160, 420], red),
        // Its last frame stays until the overlay ends.
        (2.5, [100, 640, 760, 340], blue),
        (3.3, [100, 640, 760, 340], blue),
        (3.8, [100, 640, 760, 340], red),
    ] {
        let color = area_color(&output, seconds, area).await;
        assert!(is(color, expected), "{seconds} s {area:?}: {color:?}");
    }
    // The video's tone plays while it is shown, over the silent clip.
    assert!(mean_volume(&output, 1.2, 0.6).await > -40.0);
    assert!(mean_volume(&output, 3.2, 0.6).await < -60.0);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn ffmpeg_lays_videos_and_pictures_over_the_clips() {
    lay_videos_and_pictures(SEGMENT_LIMITS).await;
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn ffmpeg_lays_overlays_across_segments() {
    // Seams at 4/3 s and 8/3 s, within the overlays: the video from 1 s
    // to 3 s, the picture, and the video whose file ends at 3 s.
    lay_videos_and_pictures(SegmentLimits {
        seconds: 1.5,
        parts: 16,
    })
    .await;
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn ffmpeg_renders_trimmed_clips_on_one_canvas() {
    render_two_clips(false, false, SEGMENT_LIMITS).await;
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and native Skia fonts"]
async fn ffmpeg_renders_subtitles_and_danmaku_on_the_joined_timeline() {
    render_two_clips(true, true, SEGMENT_LIMITS).await;
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and native Skia fonts"]
async fn ffmpeg_renders_subtitles_and_danmaku_across_segments() {
    // Each clip in three segments, under the subtitle and the danmaku.
    render_two_clips(
        true,
        true,
        SegmentLimits {
            seconds: 0.75,
            parts: 16,
        },
    )
    .await;
}

/// The grey of every frame of `file`, its luma averaged.
async fn frame_greys(file: &Path) -> Vec<u8> {
    let result = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-vf", "extractplanes=y,scale=1:1", "-f", "rawvideo", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    result.stdout
}

/// The sound of `file`, mono.
async fn mono_samples(file: &Path) -> Vec<u8> {
    let result = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-map", "0:a", "-ac", "1", "-f", "s16le", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    result.stdout
}

/// The sound of `file`, mono, as samples.
async fn mono(file: &Path) -> Vec<i16> {
    mono_samples(file)
        .await
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn native_dialogue_ducking_survives_segment_cuts_and_fades() {
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("main.mp4");
    let music = directory.path().join("tone.wav");
    // The main track has an audio stream, but there is no waveform to
    // trigger a compressor. Only the timeline cues can lower the tone.
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=s=320x180:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=stereo:d=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &video,
    )
    .await;
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=5",
            "-ac",
            "2",
        ],
        &music,
    )
    .await;
    let mut timeline = crate::project::Timeline::parse(
        r#"{
            "clips":[{"id":"a","material_id":1,"start":0,"end":4}],
            "audio_tracks":[{"id":"track","items":[{
                "id":"m","kind":"file","audio_id":2,"clip_id":"a","start":0.25,
                "duration":3.5,"source_start":0.5,"volume":0.6,"fade_in":1,"fade_out":0.75
            }]}]
        }"#,
    )
    .unwrap();
    timeline.set_clip_subtitles(
        "a",
        vec![
            (1.0, 1.9, "one".into()),
            (1.5, 2.25, "overlap".into()),
            (2.6, 2.75, "close".into()),
            (3.25, 3.75, "  ".into()),
        ],
    );
    let dialogue = timeline.dialogue(|id| id == 1);
    let cache = directory.path().join("segments");
    let mut renders = Vec::new();
    for db in [0.0, 12.0] {
        timeline.audio_tracks[0].items[0].duck_db = db;
        let sound = RenderSound::from_placed(&music, &timeline.placed_audio()[0], &dialogue);
        let output = directory.path().join(format!("out-{db}.mp4"));
        let project = ProjectRender {
            clips: vec![RenderClip {
                path: video.clone(),
                file_duration: 4.0,
                ..timed("a", 4.0)
            }],
            fps: 30.0,
            overlays: Vec::new(),
            sounds: vec![sound],
            subtitle_ass: None,
            fonts_directory: None,
            danmus: Vec::new(),
            danmu_options: Danmu2AssOptions::default(),
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: Some(&cache),
        };
        let stats = render_with_encoder(
            &NoopReporter,
            &project,
            SegmentLimits {
                seconds: 2.0,
                parts: 16,
            },
            "libx264",
        )
        .await
        .unwrap();
        assert_eq!(stats.segments, 2);
        if db > 0.0 {
            assert_eq!(stats.reused, 2);
        }
        renders.push(mono(&output).await);
    }
    let rms = |samples: &[i16], time: f64| {
        let center = (time * SAMPLE_RATE).round() as usize;
        let sum: f64 = samples[center - 960..center + 960]
            .iter()
            .map(|&s| f64::from(s).powi(2))
            .sum();
        (sum / 1920.0).sqrt()
    };
    let low = 10_f64.powf(-12.0 / 20.0);
    for (time, expected) in [
        (0.6, 1.0),
        (0.925, (1.0 + low) / 2.0),
        (1.1, low),
        (1.7, low),
        (2.0, low),
        (2.4, low),
        (2.975, (1.0 + low) / 2.0),
        (3.4, 1.0),
    ] {
        let dry = rms(&renders[0], time);
        assert!(dry > 100.0);
        let actual = rms(&renders[1], time) / dry;
        assert!(
            (actual - expected).abs() < 0.04,
            "{time}: {actual} vs {expected}"
        );
    }
    assert_eq!(renders[0].len(), renders[1].len());
    assert!(rms(&renders[1], 0.1) < 5.0 && rms(&renders[1], 3.9) < 5.0);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn sounds_play_on_across_segments_where_they_are_placed() {
    let directory = tempfile::tempdir().unwrap();
    let silent = directory.path().join("silent.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &silent,
    )
    .await;
    // Music in a file of the library, and a voice in a material. Both in
    // stereo, as the mix is: a mono sound is heard 3 dB lower on each side.
    let music = directory.path().join("music.wav");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=10",
            "-ac",
            "2",
        ],
        &music,
    )
    .await;
    let voice = directory.path().join("voice.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=8",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:sample_rate=48000:duration=8",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-ac",
            "2",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ],
        &voice,
    )
    .await;
    let ids = plain_ids(3);
    let cache = directory.path().join("cache");
    let render = |music_volume: f64, output: PathBuf| {
        let (silent, music, voice, ids, cache) = (&silent, &music, &voice, &ids, &cache);
        async move {
            // Each a different part of the file, so that no two segments are
            // the same.
            let clips = ids
                .iter()
                .enumerate()
                .map(|(index, id)| RenderClip {
                    id: id.clone(),
                    path: silent.clone(),
                    start: index as f64 * 2.0,
                    duration: 2.0,
                    has_audio: false,
                    fps: 30.0,
                    file_duration: 6.0,
                    volume: 1.0,
                })
                .collect();
            let sounds = vec![
                // Heard from 1 s, 0.5 s into the file, fading in over a second.
                RenderSound {
                    path: music.clone(),
                    start: 1.0,
                    end: 5.0,
                    source_start: 0.5,
                    seek: false,
                    volume: music_volume,
                    fade_in: 1.0,
                    fade_out: 0.0,
                    duck: Vec::new(),
                },
                // Over the music from 3 s, 2 s into the material.
                RenderSound {
                    path: voice.clone(),
                    start: 3.0,
                    end: 5.8,
                    source_start: 2.0,
                    seek: true,
                    volume: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.3,
                    duck: Vec::new(),
                },
            ];
            let stats = render_with_encoder(
                &NoopReporter,
                &ProjectRender {
                    fps: 30.0,
                    clips,
                    overlays: Vec::new(),
                    sounds,
                    subtitle_ass: None,
                    fonts_directory: None,
                    danmus: Vec::new(),
                    danmu_options: Danmu2AssOptions::default(),
                    render_settings: crate::project::RenderSettings::default(),
                    output: &output,
                    segment_cache: Some(cache),
                },
                // A segment for each clip, cut at 2 s and 4 s.
                SegmentLimits {
                    seconds: 2.0,
                    parts: 16,
                },
                "libx264",
            )
            .await
            .unwrap();
            (stats, mono(&output).await)
        }
    };
    let (stats, sound) = render(0.5, directory.path().join("out.mp4")).await;
    assert_eq!(stats.reused, 0);
    assert_eq!(sound.len(), 6 * 48_000);
    let (music, voice) = (mono(&music).await, mono(&voice).await);
    // Within what encoding a tone as AAC changes; a sample out of place
    // changes it by more than twice as much.
    let near = |label: &str, range: std::ops::Range<usize>, expected: &dyn Fn(usize) -> f64| {
        for n in range {
            let error = (f64::from(sound[n]) - expected(n)).abs();
            assert!(
                error <= 48.0,
                "{label}: sample {n} is {}, not {:.0}",
                sound[n],
                expected(n)
            );
        }
    };
    let music_at = |n: usize, volume: f64| volume * f64::from(music[n - 24_000]);
    let voice_at = |n: usize| f64::from(voice[n - 48_000]);
    near("before the music", 0..48_000, &|_| 0.0);
    near("fading in", 48_000..96_000, &|n| {
        music_at(n, 0.5) * (n - 48_000) as f64 / 48_000.0
    });
    // On over the cut between the first two segments.
    near("music", 96_000..144_000, &|n| music_at(n, 0.5));
    near("music and voice", 144_000..240_000, &|n| {
        music_at(n, 0.5) + voice_at(n)
    });
    near("voice", 240_000..264_000, &|n| voice_at(n));
    near("after the voice", 278_400..288_000, &|_| 0.0);

    // Turning the music down renders no segment again.
    let (stats, quieter) = render(0.25, directory.path().join("quieter.mp4")).await;
    assert_eq!((stats.segments, stats.reused), (3, 3));
    let level = |sound: &[i16]| {
        sound[96_000..144_000]
            .iter()
            .map(|s| i64::from(s.unsigned_abs()))
            .sum::<i64>()
    };
    let ratio = level(&quieter) as f64 / level(&sound) as f64;
    assert!((ratio - 0.5).abs() < 0.02, "{ratio}");
}

#[tokio::test]
async fn project_segments_keep_danmaku_and_audio_across_input_format_changes() {
    let directory = tempfile::tempdir().unwrap();
    let part = directory.path().join("part.ts");
    let mut recording = Vec::new();
    // One recording switches to portrait and back. The second segment seeks
    // into preroll, so a converter reset must not reset fps/trim or overlays.
    for (start, color, size) in [
        ("30", "red", "320x180"),
        ("31", "blue", "180x320"),
        ("32", "red", "320x180"),
    ] {
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("color={color}:s={size}:r=24:d=1"),
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000:duration=1",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
                "-output_ts_offset",
                start,
            ],
            &part,
        )
        .await;
        recording.extend(std::fs::read(&part).unwrap());
    }
    std::fs::write(&part, recording).unwrap();
    let source = directory.path().join("clip.mp4");
    run_ffmpeg(&["-i", part.to_str().unwrap(), "-c", "copy"], &source).await;
    let output = directory.path().join("out.mp4");
    let main = RenderClip {
        path: source,
        start: 0.25,
        duration: 2.5,
        file_duration: 3.,
        ..clip(true, 24.)
    };
    let project = ProjectRender {
        fps: 24.,
        overlays: vec![],
        danmus: vec![text_danmu(100)],
        output: &output,
        ..job(vec![main], 0., 0.)
    };
    let stats = render_with_encoder(
        &NoopReporter,
        &project,
        SegmentLimits {
            seconds: 1.25,
            parts: 16,
        },
        "libx264",
    )
    .await
    .unwrap();
    assert_eq!(stats.segments, 2);
    assert_eq!(frame_greys(&output).await.len(), 60);
    for (time, channel) in [(0.5, 0), (1., 2), (1.5, 2), (2., 0)] {
        let rgb = area_color(&output, time, [140, 80, 40, 20]).await;
        assert!(rgb[channel] > 180, "{time}: {rgb:?}");
    }
    let border = area_color(&output, 1., [0, 80, 40, 20]).await;
    assert!(border.iter().all(|value| *value < 30), "{border:?}");
    assert!(mean_volume(&output, 2., 0.25).await > -40.);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn segments_cut_within_a_clip_join_without_a_seam() {
    let directory = tempfile::tempdir().unwrap();
    // Every frame a grey of its own, and a steady tone.
    let source = directory.path().join("frames.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=25:d=6,geq=lum='16+mod(N*7,210)':cb=128:cr=128",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-qp",
            "0",
            "-c:a",
            "aac",
        ],
        &source,
    )
    .await;
    // With the encoder exports use here, and with the one they fall back to.
    let selected = hwaccel::get_x264_encoder().await;
    let encoders = std::iter::once(selected).chain((selected != "libx264").then_some("libx264"));
    for encoder in encoders {
        assert_seamless(&directory.path().join(encoder), &source, encoder).await;
    }
}

async fn assert_seamless(directory: &Path, source: &Path, encoder: &'static str) {
    std::fs::create_dir(directory).unwrap();
    let whole = directory.join("whole.mp4");
    let cut = directory.join("cut.mp4");
    // 4 s from 0.51 s, between the file's frames: in one segment, and in
    // four cut at 1, 2 and 3 s.
    for (output, seconds) in [(&whole, 60.0), (&cut, 1.3)] {
        render_with_encoder(
            &NoopReporter,
            &ProjectRender {
                fps: 25.0,
                clips: vec![RenderClip {
                    id: String::new(),
                    path: source.to_path_buf(),
                    start: 0.51,
                    duration: 4.0,
                    has_audio: true,
                    fps: 25.0,
                    file_duration: 6.0,
                    volume: 1.0,
                }],
                overlays: Vec::new(),
                subtitle_ass: None,
                sounds: Vec::new(),
                fonts_directory: None,
                danmus: Vec::new(),
                danmu_options: Danmu2AssOptions::default(),
                render_settings: crate::project::RenderSettings::default(),
                output,
                segment_cache: None,
            },
            SegmentLimits { seconds, parts: 16 },
            encoder,
        )
        .await
        .unwrap();
    }
    // Frame n shows the file's frame nearest 0.51 s + n / 25, its 13 + n,
    // with none repeated or skipped at the seams. Its grey is read in
    // full range.
    let greys = frame_greys(&cut).await;
    assert_eq!(greys.len(), 100);
    for (n, grey) in greys.into_iter().enumerate() {
        let expected = ((13 + n as i64) * 7 % 210) * 255 / 219;
        assert!(
            (i64::from(grey) - expected).abs() <= 3,
            "{encoder} frame {n}: {grey}, not {expected}"
        );
    }
    // The sound is the same as rendered in one piece, sample for sample.
    let sound = mono_samples(&cut).await;
    assert_eq!(sound.len(), 2 * 4 * 48000);
    assert!(sound == mono_samples(&whole).await);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264 and native Skia fonts"]
async fn a_render_uses_the_segments_it_finds_rendered_again() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let cache = directory.path().join("cache");
    let plain = plain_ids(4);
    // Three segments of a red and a blue clip each.
    let ids = [
        anchor_id(0),
        plain[0].clone(),
        anchor_id(100),
        plain[1].clone(),
        anchor_id(200),
        plain[2].clone(),
    ];
    let clips = |before: bool| {
        let mut clips: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| RenderClip {
                id: id.clone(),
                path: if index % 2 == 0 { &red } else { &blue }.clone(),
                start: 0.0,
                duration: 1.5,
                has_audio: index % 2 == 0,
                fps: 30.0,
                file_duration: 2.0,
                volume: 1.0,
            })
            .collect();
        if before {
            // 30 frames of blue before them.
            clips.insert(
                0,
                RenderClip {
                    id: plain[3].clone(),
                    path: blue.clone(),
                    start: 0.0,
                    duration: 1.0,
                    has_audio: false,
                    fps: 30.0,
                    file_duration: 2.0,
                    volume: 1.0,
                },
            );
        }
        clips
    };
    let ass = |shift: f64, text: &str| {
        let time = |seconds: f64| format!("00:00:{seconds:06.3}").replace('.', ",");
        super::super::subtitle_native::srt_to_ass(
            &format!(
                "1\n{} --> {}\nhello\n\n2\n{} --> {}\n{text}\n",
                time(0.5 + shift),
                time(1.0 + shift),
                time(6.5 + shift),
                time(7.0 + shift),
            ),
            "FontName=Arial,FontSize=24",
        )
        .unwrap()
    };
    let render = |clips: Vec<RenderClip>, ass: String, output: PathBuf, cached: bool| {
        let cache = cache.clone();
        async move {
            render_in_segments(
                &NoopReporter,
                &ProjectRender {
                    fps: 30.0,
                    clips,
                    overlays: Vec::new(),
                    subtitle_ass: Some(ass),
                    sounds: Vec::new(),
                    fonts_directory: None,
                    danmus: Vec::new(),
                    danmu_options: Danmu2AssOptions::default(),
                    render_settings: crate::project::RenderSettings::default(),
                    output: &output,
                    segment_cache: cached.then_some(cache.as_path()),
                },
                SEGMENT_LIMITS,
            )
            .await
            .unwrap()
        }
    };
    let output = directory.path().join("out.mp4");
    let stats = |segments, reused| RenderStats { segments, reused };
    assert_eq!(
        render(clips(false), ass(0.0, "bye"), output.clone(), true).await,
        stats(3, 0)
    );
    // Nothing changed: nothing to render.
    assert_eq!(
        render(clips(false), ass(0.0, "bye"), output.clone(), true).await,
        stats(3, 3)
    );
    // A subtitle changed: only its segment.
    assert_eq!(
        render(clips(false), ass(0.0, "again"), output.clone(), true).await,
        stats(3, 2)
    );
    // A segment's sound left without its video, as by a render stopped
    // between renaming them: it is rendered again.
    let videos: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "mp4"))
        .collect();
    std::fs::remove_file(&videos[0]).unwrap();
    assert_eq!(
        render(clips(false), ass(0.0, "again"), output.clone(), true).await,
        stats(3, 2)
    );
    // A second before them all: they are all found again.
    assert_eq!(
        render(clips(true), ass(1.0, "again"), output.clone(), true).await,
        stats(4, 3)
    );
    // The cache keeps the segments of the last render, and nothing else.
    let kept = std::fs::read_dir(&cache).unwrap().count();
    assert_eq!(kept, 8);

    // As rendered without a cache.
    let fresh = directory.path().join("fresh.mp4");
    assert_eq!(
        render(clips(true), ass(1.0, "again"), fresh.clone(), false).await,
        stats(4, 0)
    );
    assert_eq!(mono_samples(&output).await, mono_samples(&fresh).await);
    for seconds in [0.5, 1.75, 3.25, 4.75, 6.25, 7.75, 9.25] {
        let (cached, rendered) = (
            average_color(&output, seconds).await,
            average_color(&fresh, seconds).await,
        );
        let close = cached.iter().zip(rendered).all(|(a, b)| a.abs_diff(b) <= 8);
        assert!(
            close,
            "{seconds} s: {cached:?} cached, {rendered:?} rendered"
        );
    }
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 10.0).abs() < 0.05,
        "{}",
        metadata.duration
    );
}
