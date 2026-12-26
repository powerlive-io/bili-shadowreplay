use super::{
    file_test_helpers::*,
    opus_tests::{assert_cancelled_media, cli, has_cli, pcm_wav},
    *,
};

use std::{fs, path::Path};

fn info_tag(path: &Path) -> Vec<u8> {
    let data = fs::read(path).unwrap();
    assert_eq!(&data[..3], b"ID3");
    let start = 10
        + data[6..10]
            .iter()
            .fold(0usize, |size, byte| (size << 7) | usize::from(*byte));
    let offset = data[start..]
        .windows(4)
        .position(|bytes| bytes == b"Xing" || bytes == b"Info")
        .unwrap()
        + start;
    let flags = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().unwrap());
    let mut end = offset + 8;
    for (flag, length) in [(1, 4), (2, 4), (4, 100), (8, 4)] {
        if flags & flag != 0 {
            end += length;
        }
    }
    assert!(data[end..end + 9].starts_with(b"Lavc"));
    data[offset..end + 36].to_vec()
}

fn assert_clean(directory: &Path) {
    assert!(fs::read_dir(directory).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with('.')));
}

#[tokio::test]
async fn native_mp3_keeps_stereo_priming_and_short_tail_contract_without_a_cli() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("导出 样本.wav");
    let output = directory.path().join("audio.mp3");
    // Independent CLI baselines include MP3's minimum decoded final span.
    for (frames, decoded_frames) in [
        (1, 47),
        (16, 47),
        (1151, 1151),
        (1152, 1152),
        (1153, 1199),
        (48_017, 48_017),
    ] {
        pcm_wav(&source, 48_000, 2, frames);
        encode_mp3(&source, &output).await.unwrap();
        let encoded = snapshot(&output);
        assert_eq!(
            (encoded.codec, encoded.rate, encoded.channels),
            (codec::Id::MP3, 48_000, 2)
        );
        let first_skip = &encoded.packets[0].skip[0];
        assert_eq!(
            u32::from_le_bytes(first_skip[..4].try_into().unwrap()),
            1105
        );
        assert_eq!(decoded_mono(&output, 48_000).await.len(), decoded_frames);
        assert!(!info_tag(&output).is_empty());
        assert_clean(directory.path());
    }
    pcm_wav(&source, 48_000, 2, 0);
    encode_mp3(&source, &output).await.unwrap();
    assert!(!info_tag(&output).is_empty());
    assert_clean(directory.path());
}

#[tokio::test]
async fn native_mp3_failures_keep_previous_output_without_a_cli() {
    let directory = tempfile::tempdir().unwrap();
    let invalid = directory.path().join("invalid.wav");
    fs::write(&invalid, b"not media").unwrap();
    let output = directory.path().join("kept.mp3");
    fs::write(&output, b"previous export").unwrap();
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/video/test.mp4");
    for source in [
        &invalid,
        &directory.path().join("missing.wav"),
        &video,
        &output,
    ] {
        assert!(encode_mp3(source, &output).await.is_err());
        assert_eq!(fs::read(&output).unwrap(), b"previous export");
        assert_clean(directory.path());
    }
}

#[tokio::test]
async fn cancelled_mp3_export_cleans_the_worker_output_without_a_cli() {
    assert_cancelled_media(
        |input, output| async move { encode_mp3(&input, &output).await },
        "mp3",
        ".audio-encode-",
    )
    .await;
}

async fn assert_cli(input: &Path, directory: &Path, case: &str) {
    let output = directory.join("native.mp3");
    let oracle = directory.join("oracle.mp3");
    encode_mp3(input, &output)
        .await
        .unwrap_or_else(|error| panic!("{case}: {error}"));
    cli(
        &[
            "-i",
            input.to_str().unwrap(),
            "-vn",
            "-acodec",
            "libmp3lame",
            "-q:a",
            "2",
        ],
        &oracle,
    );
    assert_eq!(
        info_tag(&output),
        info_tag(&oracle),
        "{case}: Xing/Info and encoder delay/padding"
    );
    let actual = snapshot(&output);
    let expected = snapshot(&oracle);
    assert_equivalent(&actual, &expected, case);
    assert_samples(
        &decoded_mono(&output, actual.rate).await,
        &decoded_mono(&oracle, expected.rate).await,
        case,
    );
    assert_clean(directory);
}

#[tokio::test]
async fn mp3_matches_cli_rate_channel_negotiation_and_short_tails() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.wav");
    for (rate, channels) in [
        (48_000, 1),
        (48_000, 2),
        (44_100, 2),
        (32_000, 2),
        (20_000, 1),
        (11_025, 1),
        (48_000, 6),
    ] {
        pcm_wav(&input, rate, channels, rate as usize / 3 + 17);
        assert_cli(&input, directory.path(), &format!("PCM {rate}/{channels}")).await;
    }
    for frames in [1, 16, 1151, 1152, 1153] {
        pcm_wav(&input, 48_000, 2, frames);
        assert_cli(&input, directory.path(), &format!("short {frames}")).await;
    }
}

#[tokio::test]
async fn mp3_matches_cli_compressed_sources_and_automatic_default_track() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.wav");
    pcm_wav(&input, 44_100, 2, 44_113);
    for (extension, source) in compressed_sources(&input) {
        assert_cli(&source, directory.path(), extension).await;
    }
    let tracks = default_mono_track(&input, &["title=MP3 export", "artist=Recorder"]);
    assert_cli(&tracks, directory.path(), "default mono track").await;
}

#[tokio::test]
async fn mp3_matches_cli_delayed_audio_timestamp_gaps_and_recorded_fmp4() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.wav");
    pcm_wav(&input, 48_000, 2, 96_017);
    let delayed = delayed_aac(&input);
    assert_cli(&delayed, directory.path(), "delayed AAC").await;
    let gap = aac_with_timestamp_gap(&input);
    assert_cli(&gap, directory.path(), "timestamp gap").await;
    let recorded = recorded_fmp4(directory.path());
    assert_cli(&recorded, directory.path(), "recorded fMP4").await;
}

#[tokio::test]
async fn mp3_matches_cli_planar_reblocking_across_aac_format_changes() {
    if !has_cli() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.wav");
    pcm_wav(&input, 48_000, 2, 48_000);
    for formats in [[(48_000, 1), (44_100, 2)], [(44_100, 2), (48_000, 1)]] {
        let changing = changing_adts(&input, formats);
        assert_cli(
            &changing,
            directory.path(),
            &format!("changing AAC {formats:?}"),
        )
        .await;
    }
}
