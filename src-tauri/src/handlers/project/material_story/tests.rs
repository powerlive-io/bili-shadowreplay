use super::*;
use std::fs;

fn video(output: &Path, duration: f64) -> VideoRow {
    // Deliberately not decodable. Only the stored duration may be used.
    fs::write(output.join("story.01.mp4"), b"not a movie").unwrap();
    serde_json::from_value(json!({
        "id":7, "file":"story.01.mp4", "room_id":"42", "cover":"", "note":"",
        "length":duration as i64, "duration":duration, "size":11, "status":1,
        "bvid":"", "title":"", "desc":"", "tags":"", "area":0,
        "created_at":"", "platform":"bilibili"
    }))
    .unwrap()
}

fn check_sheet(story: &Value) -> Vec<f64> {
    let duration = story["duration_seconds"].as_f64().unwrap();
    let times: Vec<f64> = serde_json::from_value(story["sample_seconds"].clone()).unwrap();
    assert!((1..=12).contains(&times.len()));
    assert!(times.iter().all(|&t| (0.0..duration).contains(&t)));
    assert!(times.windows(2).all(|t| t[0] < t[1]));
    let samples = story["samples"].as_array().unwrap();
    assert_eq!(samples.len(), times.len());
    for (sample, time) in samples.iter().zip(&times) {
        assert_eq!(sample["seconds"].as_f64(), Some(*time));
    }
    let segments = story["segments"].as_array().unwrap();
    assert!((1..=24).contains(&segments.len()));
    let mut start = 0.0;
    for segment in segments {
        assert_eq!(segment["start_seconds"].as_f64(), Some(start));
        let end = segment["end_seconds"].as_f64().unwrap();
        assert!(end > start);
        for line in segment["dialogue"].as_array().unwrap() {
            assert!((start..end).contains(&line["start_seconds"].as_f64().unwrap()));
        }
        start = end;
    }
    assert_eq!(start, duration);
    times
}

#[test]
fn dialogue_windows_flag_both_omitted_cues_and_long_text() {
    let dir = tempfile::tempdir().unwrap();
    let row = video(dir.path(), 120.);
    let srt = (0..25)
        .map(|i| {
            format!(
                "{}\n00:00:{i:02},000 --> 00:00:{i:02},500\n{}\n\n",
                i + 1,
                "字".repeat(129)
            )
        })
        .collect::<String>();
    fs::write(dir.path().join("story.01.srt"), srt).unwrap();
    let data = dialogue_windows(
        dir.path(),
        &row,
        &[
            DialogueRange {
                start: 0.,
                end: 90.,
            },
            DialogueRange {
                start: 24.,
                end: 26.,
            },
        ],
    )
    .unwrap();
    let windows = &data["windows"];
    assert_eq!(windows[0]["more_cues"], true);
    assert_eq!(windows[0]["dialogue"].as_array().unwrap().len(), 24);
    assert_eq!(windows[0]["dialogue"][0]["text"], "字".repeat(128));
    assert_eq!(windows[0]["dialogue"][0]["text_truncated"], true);
    assert_eq!(windows[1]["more_cues"], false);
    assert_eq!(windows[1]["dialogue"][0]["start_seconds"], 24.);
}

#[test]
fn actual_material_times_not_bucket_centers_or_archive_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path();
    let row = video(output, 90.);
    fs::write(
        output.join("story.01.srt"),
        concat!(
            "1\n00:00:04,125 --> 00:00:06,000\n你猜？\n\n",
            "2\n00:00:06,500 --> 00:00:08,000\n答案在这里\n\n",
            "3\n00:00:43,000 --> 00:00:44,000\n下一段\n\n",
            "4\n00:01:30,000 --> 00:01:34,000\noutside\n"
        ),
    )
    .unwrap();
    fs::write(
        output.join("story.01.danmu.json"),
        r#"[
        {"ts":45000,"type":"super_chat","price":30},
        {"ts":43000,"type":"danmu"},
        {"ts":46025,"type":"super_chat","price":60,"user_name":"private"},
        {"ts":7200,"type":"danmu","content":"private"},
        {"ts":-1,"type":"super_chat"},
        {"ts":7300,"type":"gift"},
        {"ts":90000,"type":"danmu"}
    ]"#,
    )
    .unwrap();
    let story = inspect(output, &row).unwrap();
    assert_eq!(story["verified"], false);
    assert_eq!(check_sheet(&story), vec![6.5, 46.025]);
    let first = &story["segments"][0];
    assert_eq!(first["end_seconds"], 43.0);
    assert_eq!(first["cue_count"], 2);
    assert_eq!(first["dialogue"][0]["start_seconds"], 4.125);
    assert_eq!(first["dialogue"][1]["text"], "答案在这里");
    assert_eq!(first["danmu_count"], 1);
    assert_eq!(first["interactions_per_minute"], 1.4);
    let second = &story["segments"][1];
    assert_eq!(second["cue_count"], 1);
    assert_eq!(second["danmu_count"], 1);
    assert_eq!(second["super_chat_count"], 2);
    assert!(!story.to_string().contains("private"));
    assert!(!story.to_string().contains("outside"));
}

#[test]
fn chat_spike_cannot_hide_quiet_dialogue_or_late_sc() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path();
    let row = video(output, 7200.125);
    fs::write(
        output.join("story.01.srt"),
        format!(
            "1\n01:01:23,456 --> 01:01:24,000\n{}\n",
            "安静的转折".repeat(2000)
        ),
    )
    .unwrap();
    let mut rows = Vec::new();
    for i in 0..24 {
        for j in 0..100 {
            rows.push(json!({"type":"danmu","ts":i * 300_000 + 500 + j}));
        }
    }
    rows.push(json!({"type":"super_chat","ts":7_199_999}));
    fs::write(
        output.join("story.01.danmu.json"),
        serde_json::to_vec(&rows).unwrap(),
    )
    .unwrap();
    let story = inspect(output, &row).unwrap();
    let times = check_sheet(&story);
    assert!(times.contains(&3683.456));
    assert!(times.contains(&7199.999));
    assert!(times[0] < 1200.);
    assert!(story.to_string().len() < 12_000);
}

#[test]
fn missing_invalid_and_oversized_sources_degrade_independently() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path();
    let mut row = video(output, 0.1);
    let story = inspect(output, &row).unwrap();
    assert_eq!(story["sources"], json!({"danmu":"missing","srt":"missing"}));
    assert_eq!(check_sheet(&story), vec![0.05]);
    row.duration = 0.;
    assert!(inspect(output, &row).is_err());
    row.length = 2400;
    fs::File::create(output.join("story.01.srt"))
        .unwrap()
        .set_len(MAX_SRT_BYTES + 1)
        .unwrap();
    fs::write(
        output.join("story.01.danmu.json"),
        r#"[{"ts":20125,"type":"danmu"}]"#,
    )
    .unwrap();
    let story = inspect(output, &row).unwrap();
    assert_eq!(story["sources"]["srt"], "too_large");
    assert!(check_sheet(&story).contains(&20.125));
    fs::write(
        output.join("story.01.srt"),
        "1\n00:00:04,125 --> 00:00:06,000\n独白\n",
    )
    .unwrap();
    fs::write(output.join("story.01.danmu.json"), "[").unwrap();
    let story = inspect(output, &row).unwrap();
    assert_eq!(story["sources"]["danmu"], "invalid");
    assert!(check_sheet(&story).contains(&4.125));
}

#[test]
fn refuses_untrusted_paths_and_non_files() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path();
    let mut row = video(output, 10.);
    fs::create_dir(output.join("story.01.danmu.json")).unwrap();
    assert!(inspect(output, &row).is_err());
    for invalid in [
        "../story.mp4",
        "/story.mp4",
        "C:\\story.mp4",
        "a/../story.mp4",
    ] {
        row.file = invalid.into();
        assert!(inspect(output, &row).is_err());
    }
}

#[cfg(unix)]
#[test]
fn refuses_links_below_the_output_root() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path();
    let mut row = video(output, 10.);
    let other = output.join("other");
    fs::write(&other, "[]").unwrap();
    symlink(&other, output.join("story.01.srt")).unwrap();
    assert!(inspect(output, &row).is_err());
    fs::remove_file(output.join("story.01.srt")).unwrap();
    symlink(&other, output.join("story.01.danmu.json")).unwrap();
    assert!(inspect(output, &row).is_err());
    symlink(output, output.join("alias")).unwrap();
    row.file = "alias/other".into();
    assert!(inspect(output, &row).is_err());
}
