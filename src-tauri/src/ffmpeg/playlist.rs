use std::{num::NonZeroU32, path::Path};

use ffmpeg_utils::NegativeTs;
use m3u8_rs::{Map, MediaPlaylist};
use tempfile::{tempdir_in, Builder};
use tokio::io::AsyncWriteExt;

use crate::progress::progress_reporter::ProgressReporterTrait;

use super::{ClipTiming, Range};

pub(crate) mod clock_repair;

/// Cut `ranges` from a playlist and join them into `output_path`, returning the
/// recording ranges the output covers.
///
/// Copy cuts expose retained keyframe preroll before concat, preventing later
/// inputs' negative timestamps from overlapping the previous cut. Coverage is
/// measured from retained input packets and actual container clocks, including
/// audio lead/tail and B-frame reorder delay. Encoding keeps accurate edit lists.
pub async fn clip_multiple_with_settings(
    reporter: Option<&impl ProgressReporterTrait>,
    playlist_path: &Path,
    output_path: &Path,
    ranges: &[Range],
    transition: Option<&str>,
    bitrate: Option<NonZeroU32>,
    settings: Option<&crate::project::RenderSettings>,
) -> Result<Vec<ClipTiming>, String> {
    if let Some(settings) = settings {
        settings.validate()?;
    }
    let output_dir = output_path
        .parent()
        .ok_or_else(|| format!("Output path has no parent: {}", output_path.display()))?;
    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Failed to create output directory: {e}"))?;
    let temp_dir = tempdir_in(output_dir)
        .map_err(|e| format!("Failed to create playlist clip directory: {e}"))?;
    let count = ranges.len();
    // Single-range materials apply explicit settings later (when burning
    // danmaku or finalizing). Measure the remuxed timeline here either way.
    let settings = settings.filter(|_| count > 1);
    let copy = settings.is_none()
        && bitrate.is_none()
        && (transition.is_none() || transition == Some("none"));
    // Normalize while writing each copy cut. Reopening an MP4 with a long
    // negative preroll can hide early AAC packets behind its edit list, even
    // though the video still starts at the preceding keyframe.
    let negative_ts = if copy {
        NegativeTs::MakeZero
    } else {
        NegativeTs::Auto
    };
    let mut clips = Vec::with_capacity(count);
    let mut covered = Vec::with_capacity(count);
    let mut offset = 0.0;

    for (i, range) in ranges.iter().enumerate() {
        let video_path = temp_dir.path().join(format!("clip-{i}.mp4"));
        let stage = if count > 1 {
            format!("提取片段 {}/{count}", i + 1)
        } else {
            "提取片段".to_string()
        };
        let extracting = reporter.map(|reporter| reporter.stage(&stage));
        let clip = materialize_playlist_clip(
            extracting.as_ref(),
            playlist_path,
            &video_path,
            Some((range, negative_ts)),
        )
        .await?;
        let (source, duration, leading) = if copy {
            let probe = ffmpeg_utils::probe_media(&video_path).await?;
            let duration = probe
                .container_duration
                .filter(|duration| duration.is_finite() && *duration > 0.0)
                .ok_or("复制片段缺少有效容器时长")?;
            let video_start = probe.video_start_time.ok_or("复制片段缺少视频起点")?;
            let container_start = probe.container_start_time.ok_or("复制片段缺少容器起点")?;
            let origin = clip.retained_start.ok_or("无法确定复制片段的录播起点")?
                - (video_start - container_start);
            // Audio can precede the first picture. Do not label negative
            // recording time as source content; preserve its output delay.
            (
                Range {
                    start: origin.max(0.0),
                    end: origin + duration,
                },
                duration,
                (-origin).max(0.0),
            )
        } else {
            let duration = ffmpeg_utils::extract_video_metadata(&video_path)
                .await?
                .duration;
            (
                Range {
                    start: range.start,
                    end: range.start + duration,
                },
                duration,
                0.0,
            )
        };
        covered.push(ClipTiming {
            source,
            offset: offset + leading,
        });
        offset += duration;
        if super::applies_clip_transition(transition, count) {
            offset -= super::TRANSITION_DURATION_SECS;
        }
        clips.push(video_path);
    }

    // A single clip is only remuxed here, so it stays part of extraction.
    // Defer its explicit encode to the material's burn/fix/final stage rather
    // than re-encoding before we know whether danmaku needs burning.
    let merging = reporter.map(|reporter| {
        reporter.stage(if count > 1 {
            "合并片段"
        } else {
            "提取片段"
        })
    });
    if copy {
        super::general::concat_copy_videos(merging.as_ref(), &clips, output_path).await?;
        // Concat places each cut using the input container span, but the final
        // mux can discard AAC padding at EOF. Don't map events past playback.
        if let (Some(last), Ok(output)) = (
            covered.last_mut(),
            ffmpeg_utils::probe_media(output_path).await,
        ) {
            if let Some(end) = output.container_duration.filter(|end| *end > last.offset) {
                last.source.end = last.source.end.min(last.source.start + (end - last.offset));
            }
        }
    } else {
        super::general::concat_videos_with_settings(
            merging.as_ref(),
            &clips,
            output_path,
            transition,
            bitrate,
            settings,
        )
        .await?;
    }
    Ok(covered)
}

pub async fn clip_from_playlist(
    reporter: Option<&impl ProgressReporterTrait>,
    playlist_path: &Path,
    output_path: &Path,
    range: Option<Range>,
) -> Result<(), String> {
    let cut = range.as_ref().map(|range| (range, NegativeTs::Auto));
    materialize_playlist_clip(reporter, playlist_path, output_path, cut)
        .await
        .map(|_| ())
}

struct MaterialClip {
    retained_start: Option<f64>,
    generated_picture: bool,
}

async fn materialize_playlist_clip(
    reporter: Option<&impl ProgressReporterTrait>,
    playlist_path: &Path,
    output_path: &Path,
    cut: Option<(&Range, NegativeTs)>,
) -> Result<MaterialClip, String> {
    let range = cut.map(|(range, _)| range);
    let start_offset = assemble_playlist_media(reporter, playlist_path, output_path, range).await?;
    // Trim audio before synthesizing frames: only encode the requested span,
    // without a video keyframe moving the start of an audio selection.
    let start = if let Some((range, negative_ts)) = cut {
        let tmp_output_path = temporary_output_path(output_path)?;
        let result = super::clip::trim_video_with_timing(
            reporter,
            output_path,
            &tmp_output_path,
            start_offset,
            range.duration(),
            negative_ts,
        )
        .await?;
        replace_output(output_path, tmp_output_path)?;
        result
            .copied_video_start
            .map(|start| range.start - start_offset + start)
    } else {
        Some(0.0)
    };
    // A copy cut with a retained video packet already has a picture.
    if range.is_none() || start.is_none() {
        let metadata = ffmpeg_utils::extract_video_metadata(output_path).await?;
        if metadata.is_audio_only() {
            add_black_picture(reporter, output_path, metadata.duration).await?;
            return Ok(MaterialClip {
                retained_start: Some(range.map_or(0.0, |r| r.start)),
                generated_picture: true,
            });
        }
    }
    Ok(MaterialClip {
        retained_start: start,
        generated_picture: false,
    })
}

/// Remux complete selected segments and return the requested start offset
/// within them (zero for the whole archive). Subtitle recognition needs no
/// trim or synthesized picture.
pub(crate) async fn assemble_playlist_media(
    reporter: Option<&impl ProgressReporterTrait>,
    playlist_path: &Path,
    output_path: &Path,
    range: Option<&Range>,
) -> Result<f64, String> {
    let playlist_bytes = tokio::fs::read(playlist_path)
        .await
        .map_err(|e| format!("Failed to read playlist '{}': {e}", playlist_path.display()))?;
    let playlist = parse_media_playlist(&playlist_bytes, playlist_path)?;
    let mut start_offset = 0.0;
    let mut segments = Vec::new();
    if let Some(range) = range {
        let mut duration = 0.0;
        for s in playlist.segments.clone() {
            if range.intersects_segment(duration, duration + s.duration as f64) {
                if segments.is_empty() {
                    start_offset = range.start - duration;
                }
                segments.push(s.clone());
            }
            duration += s.duration as f64;
        }
    } else {
        segments = playlist.segments.clone();
    }

    if segments.is_empty() {
        return Err("No segments found".to_string());
    }

    // write all segments to clip_file
    {
        let playlist_folder = playlist_path.parent().unwrap_or_else(|| Path::new("."));
        let output_folder = output_path.parent().unwrap_or_else(|| Path::new("."));
        if !output_folder.exists() {
            std::fs::create_dir_all(output_folder).map_err(|e| {
                format!(
                    "Failed to create output folder '{}': {e}",
                    output_folder.display()
                )
            })?;
        }
        let mut file = tokio::fs::File::create(&output_path)
            .await
            .map_err(|e| format!("Failed to create output file: {}", e))?;

        // `#EXT-X-MAP` applies forward until the next map. A range clip may start
        // after the map tag, so discover the init that covers the first selected
        // segment by scanning from the playlist head.
        let mut active_map = map_uri_before_segment(&playlist, &segments[0].uri);
        if let Some(header_url) = active_map.as_ref() {
            write_playlist_file(&mut file, playlist_folder, header_url).await?;
        }

        for s in segments {
            if let Some(Map { uri, .. }) = &s.map {
                if active_map.as_deref() != Some(uri.as_str()) {
                    write_playlist_file(&mut file, playlist_folder, uri).await?;
                    active_map = Some(uri.clone());
                }
            } else if let Some(uri) = s
                .unknown_tags
                .iter()
                .find(|t| t.tag == "X-MAP")
                .and_then(|tag| tag.rest.as_deref())
                .and_then(parse_map_uri)
            {
                if active_map.as_deref() != Some(uri.as_str()) {
                    write_playlist_file(&mut file, playlist_folder, &uri).await?;
                    active_map = Some(uri);
                }
            }

            // read segment
            let uri = s.uri.split('?').next().unwrap_or(&s.uri);
            write_playlist_file(&mut file, playlist_folder, uri).await?;
        }
        file.flush()
            .await
            .map_err(|e| format!("Failed to flush file: {}", e))?;
    }

    // Remux into an RAII-managed sibling before replacing the assembled file.
    // A fixed `.tmp.mp4` could collide with another job and leaked on errors.
    {
        let tmp_output_path = temporary_output_path(output_path)?;
        super::transcode(reporter, output_path, &tmp_output_path, true, None).await?;
        replace_output(output_path, tmp_output_path)?;
    }

    Ok(start_offset)
}

/// Material consumers expect a conventional video. Generate a bounded picture
/// track at this common boundary (selection, merged ranges and whole archive),
/// leaving the archived audio and the recording timeline untouched.
async fn add_black_picture(
    reporter: Option<&impl ProgressReporterTrait>,
    path: &Path,
    duration: f64,
) -> Result<(), String> {
    use ffmpeg_utils::*;
    if !duration.is_finite() || duration <= 0.0 {
        return Err("纯音频素材缺少有效时长".into());
    }
    let tmp = temporary_output_path(path)?;
    let mut picture = MediaInput::generated_video(ColorSource {
        color: "black".into(),
        width: 1280,
        height: 720,
        frame_rate_num: 25,
        frame_rate_den: 1,
    });
    picture.duration = Some(duration);
    let plan = MediaPlan {
        inputs: vec![picture, MediaInput::file(path)],
        outputs: vec![MediaOutput::file(&*tmp)],
        routes: vec![
            StreamRoute {
                source: StreamSource::Filter {
                    label: "picture".into(),
                },
                output: 0,
                required: true,
                mode: StreamMode::Video(VideoEncodeOptions {
                    options: [
                        ("preset".into(), "veryfast".into()),
                        ("bf".into(), "0".into()),
                    ]
                    .into(),
                    gop: Some(50),
                    ..Default::default()
                }),
            },
            StreamRoute {
                source: StreamSource::Input {
                    input: 1,
                    selector: StreamSelector::FirstAudio,
                },
                output: 0,
                required: true,
                mode: StreamMode::Copy,
            },
        ],
        filter_graph: Some(FilterGraphPlan {
            spec: "[0:v]null[picture]".into(),
            inputs: super::runner::first_stream_graph_inputs("[0:v]null[picture]", 1),
            outputs: vec![GraphOutput {
                label: "picture".into(),
                kind: MediaKind::Video,
            }],
        }),
        ..Default::default()
    };
    super::runner::run_native_media(
        plan,
        super::runner::ProgressMode::stage(
            "生成纯音频素材画面",
            super::runner::ProgressTotal::Known(duration),
        ),
        "生成纯音频素材画面",
        reporter,
    )
    .await?;
    replace_output(path, tmp)
}

fn parse_media_playlist(bytes: &[u8], playlist_path: &Path) -> Result<MediaPlaylist, String> {
    m3u8_rs::parse_media_playlist(bytes)
        .map(|(_, playlist)| playlist)
        .map_err(|_| {
            let input_context = if bytes.is_empty() {
                "input is empty"
            } else if bytes.iter().all(|byte| *byte == 0) {
                "input is zero-filled"
            } else {
                "invalid playlist syntax"
            };
            format!(
                "Failed to parse media playlist '{}': {input_context} ({} bytes)",
                playlist_path.display(),
                bytes.len()
            )
        })
}

fn parse_map_uri(rest: &str) -> Option<String> {
    rest.split_once('=').and_then(|(_, value)| {
        let unescaped = value.trim().replace("\\\"", "\"");
        let uri = unescaped.trim_matches('"');
        (!uri.is_empty()).then(|| uri.to_string())
    })
}

fn segment_map_uri(segment: &m3u8_rs::MediaSegment) -> Option<String> {
    segment.map.as_ref().map(|map| map.uri.clone()).or_else(|| {
        segment
            .unknown_tags
            .iter()
            .find(|tag| tag.tag == "X-MAP")
            .and_then(|tag| tag.rest.as_deref())
            .and_then(parse_map_uri)
    })
}

/// Find the `#EXT-X-MAP` that applies to `segment_uri` by walking the playlist
/// from the start, the same way HLS players inherit init sections.
fn map_uri_before_segment(playlist: &MediaPlaylist, segment_uri: &str) -> Option<String> {
    let mut active = None;
    for segment in &playlist.segments {
        if let Some(uri) = segment_map_uri(segment) {
            active = Some(uri);
        }
        if segment.uri == segment_uri {
            return active;
        }
    }
    active
}

async fn write_playlist_file(
    file: &mut tokio::fs::File,
    playlist_folder: &Path,
    relative_uri: &str,
) -> Result<(), String> {
    let path = playlist_folder.join(relative_uri);
    let data = tokio::fs::read(&path)
        .await
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    file.write_all(&data)
        .await
        .map_err(|e| format!("Failed to write '{}': {e}", path.display()))
}

fn temporary_output_path(output_path: &Path) -> Result<tempfile::TempPath, String> {
    let output_dir = output_path
        .parent()
        .ok_or_else(|| format!("Output path has no parent: {}", output_path.display()))?;
    Builder::new()
        .prefix(".bili-ffmpeg-")
        .suffix(".mp4")
        .tempfile_in(output_dir)
        .map(|file| file.into_temp_path())
        .map_err(|e| format!("Failed to create temporary output: {e}"))
}

// Publish the sibling in one rename. Never unlink the original first: a
// failed replacement must leave the previous clip available.
fn replace_output(output_path: &Path, temporary_path: tempfile::TempPath) -> Result<(), String> {
    temporary_path.persist(output_path).map_err(|e| {
        format!(
            "Failed to replace '{}' with temporary output: {}",
            output_path.display(),
            e.error
        )
    })
}

/// Re-encode a material without exposing an incomplete output or sharing a
/// predictable temporary filename with another clip.
pub(crate) async fn reencode_material(
    reporter: Option<&impl ProgressReporterTrait>,
    path: &Path,
    bitrate: Option<NonZeroU32>,
    settings: Option<&crate::project::RenderSettings>,
) -> Result<(), String> {
    let temporary = temporary_output_path(path)?;
    super::clip::transcode_with_settings(reporter, path, &temporary, false, bitrate, settings)
        .await?;
    replace_output(path, temporary)
}

#[derive(Debug)]
pub struct ConcatenatedPlaylists {
    pub danmu_embedded: bool,
    /// Successful inputs in playback order, indexed into the original playlist slice.
    /// The timeline is not needed when encoding overlays.
    pub timeline: Vec<(usize, ClipTiming)>,
}

/// Concatenate `playlists` into `output_path`, burning each one's danmaku
/// track when it has one. A playlist that fails to cut is left out of both
/// the output video and its timeline.
pub async fn concat_playlists_to_video(
    reporter: Option<&impl ProgressReporterTrait>,
    playlists: &[&Path],
    danmu_tracks: Vec<Option<Vec<recorder::danmu::DanmuEntry>>>,
    danmu_options: &crate::danmu2ass::Danmu2AssOptions,
    output_path: &Path,
    settings: Option<&crate::project::RenderSettings>,
) -> Result<ConcatenatedPlaylists, String> {
    if let Some(settings) = settings {
        settings.validate()?;
    }
    let output_dir = output_path
        .parent()
        .ok_or_else(|| format!("Output path has no parent: {}", output_path.display()))?;
    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Failed to create output directory: {e}"))?;
    let temp_dir = tempdir_in(output_dir)
        .map_err(|e| format!("Failed to create playlist concat directory: {e}"))?;
    let mut segments = Vec::new();
    let mut sources = Vec::new();
    let mut failures = Vec::new();
    let mut burned = false;
    let mut generated_pictures = 0;
    // If any source needs burning, encode all sources through the same overlay
    // path (including empty tracks) so matching outputs can be joined by copy.
    // Otherwise defer encoding to the final join, including single-input jobs.
    let encode_segments = settings.is_some()
        && danmu_tracks
            .iter()
            .flatten()
            .flatten()
            .any(recorder::danmu::DanmuEntry::is_danmu);

    for (i, playlist) in playlists.iter().enumerate() {
        let mut video_path = temp_dir.path().join(format!("playlist-{i}.mp4"));
        match materialize_playlist_clip(reporter, playlist, &video_path, None).await {
            Ok(clip) => generated_pictures += usize::from(clip.generated_picture),
            Err(e) => {
                let error = format!(
                    "Failed to generate playlist video '{}': {e}",
                    playlist.display()
                );
                log::error!("{error}");
                failures.push(error);
                continue;
            }
        }
        let track = danmu_tracks.get(i).and_then(Option::as_ref);
        if encode_segments || (settings.is_none() && track.is_some()) {
            let danmus = track.map(Vec::as_slice).unwrap_or_default();
            video_path = match settings {
                Some(settings) => {
                    super::encode_video_danmu_with_settings(
                        reporter,
                        &video_path,
                        danmus,
                        danmu_options,
                        None,
                        Some(settings),
                    )
                    .await?
                }
                None => {
                    super::encode_video_danmu(reporter, &video_path, danmus, danmu_options, None)
                        .await?
                }
            };
            burned |= danmus.iter().any(recorder::danmu::DanmuEntry::is_danmu);
        }
        segments.push(video_path);
        sources.push(i);
    }

    if segments.is_empty() && !failures.is_empty() {
        return Err(format!(
            "No videos to concatenate:\n{}",
            failures.join("\n")
        ));
    }

    // A camera track and a generated track may have incompatible codecs or
    // time bases even at the same resolution. Normalize a mixed whole archive.
    let mixed_defaults = (generated_pictures != 0 && generated_pictures != segments.len())
        .then(crate::project::RenderSettings::default);
    let spans = super::general::concat_recordings_with_settings(
        reporter,
        &segments,
        output_path,
        settings.or(mixed_defaults.as_ref()),
        encode_segments || burned,
    )
    .await?;
    let mut offset = 0.0;
    let mut timeline = Vec::new();
    for (source, span) in sources.into_iter().zip(spans) {
        timeline.push((
            source,
            ClipTiming {
                source: Range {
                    start: 0.0,
                    end: span,
                },
                offset,
            },
        ));
        offset += span;
    }
    Ok(ConcatenatedPlaylists {
        danmu_embedded: burned,
        timeline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_clip_replacement_keeps_the_original_file() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("clip.mp4");
        std::fs::write(&output, b"original").unwrap();
        let temporary = temporary_output_path(&output).unwrap();
        std::fs::remove_file(&temporary).unwrap();
        assert!(replace_output(&output, temporary).is_err());
        assert_eq!(std::fs::read(output).unwrap(), b"original");
    }

    #[tokio::test]
    async fn material_reencode_replaces_only_the_clip_and_cleans_up_on_error() {
        use crate::progress::progress_reporter::ProgressReporter;
        use crate::project::{RenderSettings, VideoCodec};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clip.mp4");
        let sibling = path.with_extension("tmp.mp4");
        std::fs::write(&sibling, b"another clip").unwrap();
        std::fs::write(&path, b"invalid input").unwrap();
        let reporter = None::<&ProgressReporter>;
        assert!(reencode_material(reporter, &path, None, None)
            .await
            .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid input");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);

        let source_dir = tempfile::tempdir().unwrap();
        let source =
            crate::ffmpeg::clip::encoding_tests::rotated_landscape_source(source_dir.path()).await;
        std::fs::copy(source, &path).unwrap();
        let settings = RenderSettings {
            codec: VideoCodec::H264,
            ..Default::default()
        };
        reencode_material(reporter, &path, None, Some(&settings))
            .await
            .unwrap();
        let metadata = ffmpeg_utils::extract_video_metadata(&path).await.unwrap();
        assert_eq!((metadata.width, metadata.height), (180, 320));
        assert_eq!(std::fs::read(sibling).unwrap(), b"another clip");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[test]
    fn rejects_zero_filled_playlist_without_panicking() {
        let path = Path::new("recordings/playlist.m3u8");
        let result = parse_media_playlist(&vec![0; 1024], path);

        assert_eq!(
            result.unwrap_err(),
            "Failed to parse media playlist 'recordings/playlist.m3u8': input is zero-filled (1024 bytes)"
        );
    }

    #[test]
    fn reports_empty_playlist_without_exposing_content() {
        let result = parse_media_playlist(&[], Path::new("empty.m3u8"));

        assert_eq!(
            result.unwrap_err(),
            "Failed to parse media playlist 'empty.m3u8': input is empty (0 bytes)"
        );
    }

    #[test]
    fn reports_invalid_playlist_without_exposing_content() {
        let result = parse_media_playlist(
            b"sensitive invalid playlist content",
            Path::new("invalid.m3u8"),
        );

        let error = result.unwrap_err();
        assert_eq!(
            error,
            "Failed to parse media playlist 'invalid.m3u8': invalid playlist syntax (34 bytes)"
        );
        assert!(!error.contains("sensitive"));
    }

    #[test]
    fn parses_map_uri() {
        assert_eq!(
            parse_map_uri(r#"URI=\"header.m4s\""#),
            Some("header.m4s".to_string())
        );
        assert_eq!(parse_map_uri("malformed"), None);
    }

    #[test]
    fn map_uri_before_segment_inherits_the_latest_map() {
        let playlist = r#"#EXTM3U
#EXT-X-TARGETDURATION:2
#EXT-X-MAP:URI="init-a.mp4"
#EXTINF:2.0,
seg-1.mp4
#EXTINF:2.0,
seg-2.mp4
#EXT-X-MAP:URI="init-b.mp4"
#EXTINF:2.0,
seg-3.mp4
"#;
        let (_, parsed) = m3u8_rs::parse_media_playlist(playlist.as_bytes()).unwrap();
        assert_eq!(
            map_uri_before_segment(&parsed, "seg-2.mp4").as_deref(),
            Some("init-a.mp4")
        );
        assert_eq!(
            map_uri_before_segment(&parsed, "seg-3.mp4").as_deref(),
            Some("init-b.mp4")
        );
    }

    /// A recording with a keyframe every 2 s, cut into 2 s HLS segments.
    async fn create_test_playlist(dir: &Path, duration: f64) -> std::path::PathBuf {
        create_test_playlist_with_size(dir, duration, "320x180").await
    }

    async fn create_test_playlist_with_size(
        dir: &Path,
        duration: f64,
        size: &str,
    ) -> std::path::PathBuf {
        create_test_playlist_with_color(dir, duration, size, "blue").await
    }

    async fn create_test_playlist_with_color(
        dir: &Path,
        duration: f64,
        size: &str,
        color: &str,
    ) -> std::path::PathBuf {
        let playlist = dir.join("playlist.m3u8");
        let output = ffmpeg_utils::ffmpeg_command()
            .args([
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={color}:s={size}:r=30:d={duration}"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=d={duration}"),
                "-c:v",
                "libx264",
                // B-frames, as live streams have, make a copied cut run past its end.
                "-bf",
                "3",
                "-g",
                "60",
                "-keyint_min",
                "60",
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-shortest",
                "-f",
                "hls",
                "-hls_time",
                "2",
                "-hls_playlist_type",
                "vod",
                "-y",
            ])
            .arg(&playlist)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        playlist
    }

    async fn packet_hashes(path: &Path) -> Vec<String> {
        let output = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-show_packets",
                "-show_data_hash",
                "sha256",
                "-show_entries",
                "packet=data_hash",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let packets: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        packets["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|packet| packet["data_hash"].as_str().unwrap().to_string())
            .collect()
    }

    async fn video_timeline(path: &Path) -> (serde_json::Value, Vec<serde_json::Value>) {
        let output = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_streams",
                "-show_frames",
                "-show_entries",
                "stream=codec_name,width,height,sample_aspect_ratio,pix_fmt,has_b_frames,time_base,r_frame_rate,avg_frame_rate,start_pts,start_time,duration_ts,duration,nb_frames:frame=pts,best_effort_timestamp,duration,pkt_duration",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let streams = value["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 1);
        let frames = value["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| {
                serde_json::json!({
                    "pts": frame["pts"],
                    "best_effort_timestamp": frame["best_effort_timestamp"],
                    "duration": frame["duration"],
                    "pkt_duration": frame["pkt_duration"],
                })
            })
            .collect();
        (streams[0].clone(), frames)
    }

    async fn join_cli_reference(clips: &[std::path::PathBuf], output: &Path) {
        let list = output.with_extension("txt");
        std::fs::write(
            &list,
            clips
                .iter()
                .map(|clip| format!("file '{}'\n", clip.display()))
                .collect::<String>(),
        )
        .unwrap();
        let result = ffmpeg_utils::ffmpeg_command()
            .args(["-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy", "-y"])
            .arg(output)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "CLI copy reference failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[tokio::test]
    async fn audio_only_recording_exports_selections_and_whole_archive_with_picture() {
        use crate::progress::progress_reporter::ProgressReporter;
        let dir = tempfile::tempdir().unwrap();
        let playlist = dir.path().join("playlist.m3u8");
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/hls/fixtures/live.flv");
        ffmpeg_utils::record_to_hls(
            source.to_str().unwrap(),
            &playlist,
            &dir.path().join("%d.ts"),
            ffmpeg_utils::HlsRecordingOptions {
                audio_only: true,
                ..Default::default()
            },
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
        .unwrap();
        let original = ffmpeg_utils::extract_video_metadata(&dir.path().join("0.ts"))
            .await
            .unwrap();
        assert!(original.is_audio_only());
        let subtitle_input = dir.path().join("subtitle-input.mp4");
        assemble_playlist_media(None::<&ProgressReporter>, &playlist, &subtitle_input, None)
            .await
            .unwrap();
        assert!(ffmpeg_utils::extract_video_metadata(&subtitle_input)
            .await
            .unwrap()
            .is_audio_only());
        let ranges = [
            Range {
                start: 0.65,
                end: 1.65,
            },
            Range {
                start: 4.5,
                end: 5.5,
            },
        ];
        for count in [1, 2] {
            let out = dir.path().join(format!("material-{count}.mp4"));
            let covered = clip_multiple_with_settings(
                None::<&ProgressReporter>,
                &playlist,
                &out,
                &ranges[..count],
                None,
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(covered.len(), count);
            for (timing, range) in covered.iter().zip(&ranges) {
                assert!((timing.source.start - range.start).abs() < 0.05);
            }
            let meta = ffmpeg_utils::extract_video_metadata(&out).await.unwrap();
            assert_eq!((meta.width, meta.height), (1280, 720));
            assert_eq!((&*meta.video_codec, &*meta.audio_codec), ("h264", "aac"));
            assert!(
                (meta.duration - count as f64).abs() < 0.15,
                "{}",
                meta.duration
            );
        }
        let whole = dir.path().join("whole.mp4");
        concat_playlists_to_video(
            None::<&ProgressReporter>,
            &[&playlist],
            vec![None],
            &Default::default(),
            &whole,
            None,
        )
        .await
        .unwrap();
        let meta = ffmpeg_utils::extract_video_metadata(&whole).await.unwrap();
        assert_eq!((&*meta.video_codec, &*meta.audio_codec), ("h264", "aac"));
        assert!((meta.duration - 6.0).abs() < 0.15);
    }

    #[tokio::test]
    async fn copied_ranges_report_the_recording_the_output_covers() {
        let dir = tempfile::tempdir().unwrap();
        let playlist = create_test_playlist(dir.path(), 30.0).await;
        let output = dir.path().join("joined.mp4");
        // Neither range starts on a keyframe. The second is wholly inside one HLS segment.
        let ranges = [
            Range {
                start: 7.3,
                end: 10.3,
            },
            Range {
                start: 21.2,
                end: 21.8,
            },
        ];
        let covered = clip_multiple_with_settings(
            None::<&crate::progress::progress_reporter::ProgressReporter>,
            &playlist,
            &output,
            &ranges,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // Compare against a copy-only CLI reference with the same per-cut
        // normalization. Container spans, not video durations, place the cuts.
        let mut reference_cuts = Vec::new();
        let mut expected_offset = 0.0;
        for (index, (covered, asked)) in covered.iter().zip(&ranges).enumerate() {
            let source = dir.path().join(format!("source-{index}.mp4"));
            let offset = assemble_playlist_media(
                None::<&crate::progress::progress_reporter::ProgressReporter>,
                &playlist,
                &source,
                Some(asked),
            )
            .await
            .unwrap();
            let normalized = dir.path().join(format!("normalized-{index}.mp4"));
            let result = ffmpeg_utils::ffmpeg_command()
                .args(["-ss", &offset.to_string(), "-i"])
                .arg(&source)
                .args(["-t", &asked.duration().to_string()])
                .args(["-c", "copy", "-avoid_negative_ts", "make_zero", "-y"])
                .arg(&normalized)
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let probe = ffmpeg_utils::probe_media(&normalized).await.unwrap();
            let origin = (asked.start / 2.0).floor() * 2.0 - probe.video_start_time.unwrap()
                + probe.container_start_time.unwrap();
            assert!(
                (covered.source.start - origin).abs() < 0.001,
                "{covered:?}, origin={origin}"
            );
            assert!(
                (covered.source.end - origin - probe.container_duration.unwrap()).abs() < 0.001
            );
            assert!((covered.offset - expected_offset).abs() < 0.001);
            expected_offset += probe.container_duration.unwrap();
            reference_cuts.push(normalized);
        }
        let oracle = dir.path().join("cli-joined.mp4");
        join_cli_reference(&reference_cuts, &oracle).await;
        assert_eq!(packet_hashes(&output).await, packet_hashes(&oracle).await);
        let (actual_stream, actual_frames) = video_timeline(&output).await;
        let (expected_stream, expected_frames) = video_timeline(&oracle).await;
        assert_eq!(actual_stream, expected_stream, "joined video stream");
        assert_eq!(actual_frames.len(), expected_frames.len(), "joined frames");
        for (index, (actual, expected)) in actual_frames.iter().zip(&expected_frames).enumerate() {
            assert_eq!(actual, expected, "joined frame {index}");
        }
        let joined = ffmpeg_utils::extract_video_metadata(&output)
            .await
            .unwrap()
            .duration;
        let expected = ffmpeg_utils::extract_video_metadata(&oracle)
            .await
            .unwrap()
            .duration;
        assert_eq!(joined, expected, "joined metadata duration");
        for (covered, asked) in covered.iter().zip(&ranges) {
            assert!(covered.source.start <= asked.start, "{covered:?} {asked:?}");
            assert!(covered.source.end >= asked.end, "{covered:?} {asked:?}");
        }
        let waveform = crate::material::peaks(&output).await.unwrap();
        assert!(!waveform.peaks.is_empty());
    }

    #[tokio::test]
    async fn copy_material_timing_handles_preroll_repeats_and_recording_edges() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let dir = tempfile::tempdir().unwrap();
        let playlist = create_test_playlist(dir.path(), 42.0).await;
        let cases = [
            vec![Range {
                start: 0.0,
                end: 1.2,
            }],
            vec![Range {
                start: 5.22,
                end: 11.67,
            }],
            vec![
                Range {
                    start: 5.22,
                    end: 11.67,
                },
                Range {
                    start: 16.8,
                    end: 31.32,
                },
                Range {
                    start: 32.61,
                    end: 39.2559621565705,
                },
            ],
            vec![
                Range {
                    start: 5.22,
                    end: 11.67
                };
                2
            ],
            vec![Range {
                start: 41.4,
                end: 45.0,
            }],
        ];
        for (index, ranges) in cases.iter().enumerate() {
            let output = dir.path().join(format!("case-{index}.mp4"));
            let timing = clip_multiple_with_settings(
                None::<&Reporter>,
                &playlist,
                &output,
                ranges,
                None,
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(timing.len(), ranges.len());
            if index == 1 {
                // Non-keyframe single highlight: a later explicit encode must
                // map danmaku to the same retained frames as a copy export.
                let explicit = clip_multiple_with_settings(
                    None::<&Reporter>,
                    &playlist,
                    &dir.path().join("deferred-encode.mp4"),
                    ranges,
                    None,
                    None,
                    Some(&crate::project::RenderSettings::default()),
                )
                .await
                .unwrap();
                assert_eq!(explicit[0].source.start, timing[0].source.start);
                assert_eq!(explicit[0].source.end, timing[0].source.end);
                assert_eq!(explicit[0].offset, timing[0].offset);
            }
            for segment in &timing {
                assert!(segment.source.start >= 0.0);
                assert!(segment.source.end > segment.source.start);
                let event = (segment.source.start * 1000.0).round() as i64 + 30;
                assert_eq!(
                    segment.map_millis(event),
                    Some((segment.offset * 1000.0).round() as i64 + 30)
                );
            }
            let probe = ffmpeg_utils::probe_media(&output).await.unwrap();
            // The fixture has continuous audio, including the video keyframe
            // preroll. Allow B-frame reorder delay and one AAC packet, not a
            // missing stretch of audio when a cut starts deep inside a GOP.
            let audio_start = probe.audio.as_ref().unwrap().start_time.unwrap();
            let video_start = probe.video_start_time.unwrap();
            assert!(
                (audio_start - video_start).abs() < 0.1,
                "{index}: audio starts at {audio_start}, video at {video_start}"
            );
            let last = timing.last().unwrap();
            let actual_end = last.offset + last.source.duration();
            assert!(
                (actual_end - probe.container_duration.unwrap()).abs() < 0.002,
                "{index}: {timing:?}, {probe:?}"
            );
            if index == 4 {
                assert!(
                    last.source.end < 42.2,
                    "EOF must not be inferred from requested end"
                );
            }
            // Compare sample counts across codecs without relying on a material sidecar.
            let opus = dir.path().join("clock-reference.opus");
            ffmpeg_utils::encode_opus_sample_timeline(&output, &opus)
                .await
                .unwrap();
            let wav = super::super::audio::extract_full_audio(&output)
                .await
                .unwrap();
            let mut wav = hound::WavReader::open(wav).unwrap();
            let wave_samples = wav.samples::<i16>().count() as u64;
            struct Count;
            impl ffmpeg_utils::AudioSink for Count {
                fn write(&mut self, _: &[i16]) -> Result<(), String> {
                    Ok(())
                }
            }
            let opus = ffmpeg_utils::decode_audio(
                &opus,
                ffmpeg_utils::AudioDecodeOptions {
                    sample_rate: 16_000,
                },
                Count,
            )
            .await
            .unwrap();
            assert_eq!(
                opus.samples, wave_samples,
                "subtitle PCM and Opus reference must use the same clock"
            );
        }
    }

    #[tokio::test]
    async fn whole_clip_preserves_packets_when_later_ts_segments_mislabel_avc_as_hevc() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let directory = tempfile::tempdir().unwrap();
        let playlist = create_test_playlist(directory.path(), 12.0).await;
        let clean = directory.path().join("clean.mp4");
        clip_from_playlist(None::<&Reporter>, &playlist, &clean, None)
            .await
            .unwrap();

        // Change only the program map after the probe window. FFmpeg's default
        // HLS PMT has AVC on PID 0x100 and AAC on 0x101. Advertise HEVC with
        // a new table version and matching CRC, leaving the actual PES intact.
        for index in 4..6 {
            let path = directory.path().join(format!("playlist{index}.ts"));
            let mut bytes = std::fs::read(&path).unwrap();
            let mut changed = false;
            for packet in bytes.as_chunks_mut::<188>().0 {
                if packet[..3] == [0x47, 0x50, 0x00] {
                    assert_eq!(packet[17], 0x1b);
                    assert_eq!(packet[27..31], [0x2f, 0x44, 0xb9, 0x9b], "unexpected PMT");
                    packet[10] = 0xc3;
                    packet[17] = 0x24;
                    packet[27..31].copy_from_slice(&[0xe8, 0xd4, 0xd5, 0x71]);
                    changed = true;
                }
            }
            assert!(changed);
            std::fs::write(path, bytes).unwrap();
        }

        let output = directory.path().join("whole.mp4");
        concat_playlists_to_video(
            None::<&Reporter>,
            &[&playlist],
            vec![None],
            &crate::danmu2ass::Danmu2AssOptions::default(),
            &output,
            None,
        )
        .await
        .unwrap();
        let oracle = directory.path().join("oracle.mp4");
        join_cli_reference(&[clean], &oracle).await;
        let expected = packet_hashes(&oracle).await;
        let actual = packet_hashes(&output).await;
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn whole_clip_without_settings_copies_matching_sources() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let playlists = [
            create_test_playlist(first.path(), 0.5).await,
            create_test_playlist(second.path(), 0.5).await,
        ];
        let mut sources = Vec::new();
        for playlist in &playlists {
            let video = playlist.with_extension("mp4");
            clip_from_playlist(None::<&Reporter>, playlist, &video, None)
                .await
                .unwrap();
            sources.push(video);
        }
        for count in [1, 2] {
            let output = first.path().join(format!("copy-{count}.mp4"));
            let concat = concat_playlists_to_video(
                None::<&Reporter>,
                &playlists[..count]
                    .iter()
                    .map(|p| p.as_path())
                    .collect::<Vec<_>>(),
                vec![None; count],
                &crate::danmu2ass::Danmu2AssOptions::default(),
                &output,
                None,
            )
            .await
            .unwrap();
            assert!(!concat.danmu_embedded);
            let hashes = packet_hashes(&output).await;
            assert!(!hashes.is_empty());
            let oracle = first.path().join(format!("cli-copy-{count}.mp4"));
            join_cli_reference(&sources[..count], &oracle).await;
            assert_eq!(
                hashes,
                packet_hashes(&oracle).await,
                "copy mode must match CLI stream copy for video and audio packets"
            );
        }
    }

    #[tokio::test]
    async fn whole_clip_without_settings_normalizes_to_largest_source_without_reordering() {
        assert_whole_clip_uses_largest_source(None, false).await;
    }

    #[tokio::test]
    async fn whole_clip_original_settings_use_largest_source_with_and_without_danmu() {
        let settings = crate::project::RenderSettings {
            codec: crate::project::VideoCodec::H264,
            priority: crate::project::EncodingPriority::Quality,
            bitrate_kbps: 4000,
            resolution: crate::project::RenderResolution::Original,
        };
        for burn in [false, true] {
            assert_whole_clip_uses_largest_source(Some(&settings), burn).await;
        }
        // Older queued burn jobs may omit output settings entirely.
        assert_whole_clip_uses_largest_source(None, true).await;
    }

    async fn assert_whole_clip_uses_largest_source(
        settings: Option<&crate::project::RenderSettings>,
        burn: bool,
    ) {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let small = tempfile::tempdir().unwrap();
        let large = tempfile::tempdir().unwrap();
        let playlists = [
            create_test_playlist_with_color(small.path(), 0.6, "320x180", "red").await,
            create_test_playlist_with_color(large.path(), 0.6, "360x640", "blue").await,
        ];
        for order in [[0, 1], [1, 0]] {
            let output = small.path().join(format!("normalized-{order:?}.mp4"));
            let mut tracks = vec![None; 2];
            if burn {
                tracks[1] = Some(vec![recorder::danmu::DanmuEntry {
                    ts: 0,
                    event_type: "danmu".into(),
                    content: "mixed recording".into(),
                    emoji_content: None,
                    user_name: None,
                    price: None,
                    sc_duration: None,
                }]);
            }
            let embedded = concat_playlists_to_video(
                None::<&Reporter>,
                &order.map(|index| playlists[index].as_path()),
                tracks,
                &crate::danmu2ass::Danmu2AssOptions::default(),
                &output,
                settings,
            )
            .await
            .unwrap()
            .danmu_embedded;
            assert_eq!(embedded, burn);
            let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
            assert_eq!((metadata.width, metadata.height), (360, 640));
            assert!((1.1..1.5).contains(&metadata.duration), "{metadata:?}");
            assert!(!metadata.audio_codec.is_empty());
            if settings.is_some() {
                assert_eq!(metadata.video_codec, "h264", "preserve the requested codec");
            }

            // Inspect both frames: preserve order and letterbox the landscape
            // source instead of stretching it to the portrait canvas.
            for (index, source) in order.into_iter().enumerate() {
                let decoded = ffmpeg_utils::ffmpeg_command()
                    .args([
                        "-v",
                        "error",
                        "-ss",
                        if index == 0 { "0.2" } else { "0.9" },
                        "-i",
                    ])
                    .arg(&output)
                    .args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
                    .output()
                    .await
                    .unwrap();
                assert!(
                    decoded.status.success(),
                    "{}",
                    String::from_utf8_lossy(&decoded.stderr)
                );
                assert!(
                    decoded.stderr.is_empty(),
                    "{}",
                    String::from_utf8_lossy(&decoded.stderr)
                );
                assert_eq!(decoded.stdout.len(), 360 * 640 * 3);
                let center = &decoded.stdout[(320 * 360 + 180) * 3..][..3];
                let border = &decoded.stdout[(630 * 360 + 180) * 3..][..3];
                if source == 0 {
                    assert!(center[0] > 200 && center[2] < 30, "{center:?}");
                    assert!(border.iter().all(|channel| *channel < 20), "{border:?}");
                } else {
                    for pixel in [center, border] {
                        assert!(pixel[2] > 200 && pixel[0] < 30, "{pixel:?}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn whole_clip_explicit_settings_cover_missing_empty_and_burned_danmu() {
        use crate::project::{EncodingPriority, RenderSettings, VideoCodec};
        use recorder::danmu::DanmuEntry;
        type Reporter = crate::progress::progress_reporter::ProgressReporter;

        let dir = tempfile::tempdir().unwrap();
        let playlist = create_test_playlist(dir.path(), 0.3).await;
        let options = crate::danmu2ass::Danmu2AssOptions::default();
        for (codec, name) in [(VideoCodec::Hevc, "hevc"), (VideoCodec::H264, "h264")] {
            for count in [1, 2] {
                for mode in ["missing", "empty", "burn"] {
                    let burn = mode == "burn";
                    let settings = RenderSettings {
                        codec,
                        priority: if burn {
                            EncodingPriority::Quality
                        } else {
                            EncodingPriority::Speed
                        },
                        bitrate_kbps: 4000,
                        resolution: crate::project::RenderResolution::FullHd1080p,
                    };
                    let mut tracks = vec![None; count];
                    let entries = if burn {
                        vec![DanmuEntry {
                            ts: 0,
                            event_type: "danmu".into(),
                            content: "whole recording".into(),
                            emoji_content: None,
                            user_name: None,
                            price: None,
                            sc_duration: None,
                        }]
                    } else {
                        Vec::new()
                    };
                    if mode != "missing" {
                        tracks[0] = Some(entries);
                    }
                    let output = dir.path().join(format!("{name}-{count}-{mode}.mp4"));
                    let embedded = concat_playlists_to_video(
                        None::<&Reporter>,
                        &vec![playlist.as_path(); count],
                        tracks,
                        &options,
                        &output,
                        Some(&settings),
                    )
                    .await
                    .unwrap()
                    .danmu_embedded;
                    assert_eq!(embedded, burn);
                    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
                    assert_eq!(metadata.video_codec, name);
                    if count == 1 {
                        // Even H.264 -> H.264 must encode rather than copy.
                        assert_eq!((metadata.width, metadata.height), (1920, 1080));
                    }
                    assert!(metadata.duration >= 0.25 * count as f64);
                    let decoded = ffmpeg_utils::ffmpeg_command()
                        .args(["-v", "error", "-i"])
                        .arg(&output)
                        .args(["-f", "null", "-"])
                        .output()
                        .await
                        .unwrap();
                    assert!(
                        decoded.status.success(),
                        "{}",
                        String::from_utf8_lossy(&decoded.stderr)
                    );
                }
            }
        }
        let legacy = dir.path().join("legacy.mp4");
        let concat = concat_playlists_to_video(
            None::<&Reporter>,
            &[playlist.as_path()],
            vec![None],
            &options,
            &legacy,
            None,
        )
        .await
        .unwrap();
        assert!(!concat.danmu_embedded);
        let metadata = ffmpeg_utils::extract_video_metadata(&legacy).await.unwrap();
        assert_eq!(metadata.video_codec, "h264");
        assert_eq!((metadata.width, metadata.height), (320, 180));
    }

    #[tokio::test]
    async fn whole_clip_encodes_portrait_and_landscape_recordings_with_square_pixels() {
        use crate::project::{EncodingPriority, RenderResolution, RenderSettings, VideoCodec};
        type Reporter = crate::progress::progress_reporter::ProgressReporter;

        let portrait = tempfile::tempdir().unwrap();
        let landscape = tempfile::tempdir().unwrap();
        // Both sources have SAR 1:1. Fitting them to the selected canvas
        // can round scaled dimensions; the joined video must keep square pixels.
        let playlists = [
            create_test_playlist_with_size(portrait.path(), 0.4, "1080x1920").await,
            create_test_playlist_with_size(landscape.path(), 0.4, "1280x720").await,
        ];
        let settings = RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 1000,
            ..Default::default()
        };
        let mut remuxed = Vec::new();
        for playlist in &playlists {
            let video = playlist.with_extension("mp4");
            clip_from_playlist(None::<&Reporter>, playlist, &video, None)
                .await
                .unwrap();
            remuxed.push(video);
        }
        for (order, resolution, (width, height)) in [
            (&[0, 1][..], RenderResolution::Original, (1080, 1920)),
            (&[1, 0][..], RenderResolution::Original, (1080, 1920)),
            (&[0, 1, 0][..], RenderResolution::Original, (1080, 1920)),
            (&[1, 0][..], RenderResolution::FullHd1080p, (1920, 1080)),
        ] {
            let settings = RenderSettings {
                resolution,
                ..settings.clone()
            };
            let output = portrait
                .path()
                .join(format!("mixed-{order:?}-{resolution:?}.mp4"));
            let sources = order
                .iter()
                .map(|&i| playlists[i].as_path())
                .collect::<Vec<_>>();
            let concat = concat_playlists_to_video(
                None::<&Reporter>,
                &sources,
                vec![None; sources.len()],
                &crate::danmu2ass::Danmu2AssOptions::default(),
                &output,
                Some(&settings),
            )
            .await
            .unwrap();
            assert!(!concat.danmu_embedded);
            let (stream, frames) = video_timeline(&output).await;
            assert_eq!(stream["width"], width);
            assert_eq!(stream["height"], height);
            assert_eq!(stream["sample_aspect_ratio"], "1:1");
            // AAC extends these HLS clips beyond their 12 video frames. FFmpeg
            // 6 duplicates boundary frames while FFmpeg 9 keeps a VFR timeline,
            // so compare with the installed CLI rather than a fixed frame count.
            let oracle = portrait.path().join(format!("cli-mixed-{order:?}.mp4"));
            let mut command = ffmpeg_utils::ffmpeg_command();
            command.args(["-v", "error"]);
            let mut filters = String::new();
            let mut concat_inputs = String::new();
            for (index, &source) in order.iter().enumerate() {
                command.arg("-i").arg(&remuxed[source]);
                filters.push_str(&format!(
                    "[{index}:v]scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1[v{index}];"
                ));
                concat_inputs.push_str(&format!("[v{index}][{index}:a]"));
            }
            let reference = command
                .arg("-filter_complex")
                .arg(format!(
                    "{filters}{concat_inputs}concat=n={}:v=1:a=1[v][a]",
                    order.len()
                ))
                .args([
                    "-map", "[v]", "-map", "[a]", "-c:v", "libx264", "-b:v", "1000k", "-g", "120",
                    "-c:a", "aac", "-y",
                ])
                .arg(&oracle)
                .output()
                .await
                .unwrap();
            assert!(
                reference.status.success(),
                "{}",
                String::from_utf8_lossy(&reference.stderr)
            );
            let (_, expected_frames) = video_timeline(&oracle).await;
            assert_eq!(frames.len(), expected_frames.len(), "CLI frame count");
            assert!(
                frames.len() >= 12 * sources.len(),
                "every segment must survive"
            );
            let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
            assert_eq!(metadata.audio_codec, "aac");
            let decoded = ffmpeg_utils::ffmpeg_command()
                .args(["-v", "error", "-i"])
                .arg(&output)
                .args(["-f", "null", "-"])
                .output()
                .await
                .unwrap();
            assert!(decoded.status.success());
            assert!(
                decoded.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
        }
    }

    #[tokio::test]
    async fn whole_clip_preserves_errors_for_each_unreadable_playlist() {
        type Reporter = crate::progress::progress_reporter::ProgressReporter;
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.m3u8");
        let invalid = dir.path().join("invalid.m3u8");
        std::fs::write(&invalid, [0; 128]).unwrap();
        let output = dir.path().join("previous.mp4");
        std::fs::write(&output, b"previous recording").unwrap();
        let error = concat_playlists_to_video(
            None::<&Reporter>,
            &[&missing, &invalid],
            vec![None; 2],
            &crate::danmu2ass::Danmu2AssOptions::default(),
            &output,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error.contains("missing.m3u8") && error.contains("Failed to read playlist"),
            "{error}"
        );
        assert!(
            error.contains("invalid.m3u8") && error.contains("zero-filled"),
            "{error}"
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"previous recording");
    }

    #[tokio::test]
    async fn whole_clip_rejects_invalid_settings_before_creating_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("not-created/output.mp4");
        let invalid = crate::project::RenderSettings {
            bitrate_kbps: 0,
            ..crate::project::RenderSettings::default()
        };
        let error = concat_playlists_to_video(
            None::<&crate::progress::progress_reporter::ProgressReporter>,
            &[],
            Vec::new(),
            &crate::danmu2ass::Danmu2AssOptions::default(),
            &output,
            Some(&invalid),
        )
        .await
        .unwrap_err();
        assert_eq!(error, invalid.validate().unwrap_err());
        assert!(!output.parent().unwrap().exists());
    }
}
