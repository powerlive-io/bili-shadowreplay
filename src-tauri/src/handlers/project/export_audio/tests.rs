use super::*;
use std::fs;

fn export(root: &Path, id: Uuid) -> (TaskRow, PathBuf) {
    let download = format!("exports/7/{id}.mp4");
    let path = root.join(&download);
    let metadata = json!({"project_id": 7, "result": {"path": path, "download": download}});
    let mut task = TaskRow::pending(id.to_string(), "export_project", "", metadata.to_string());
    task.status = "success".into();
    (task, path)
}

#[test]
fn receipt_must_match_both_the_task_and_this_session() {
    let session = tempfile::tempdir().unwrap();
    let root = session.path();
    let id = Uuid::new_v4();
    let (task, path) = export(root, id);
    assert_eq!(export_path(root, &task, id).unwrap(), (7, path.clone()));
    assert!(export_path(root, &task, Uuid::new_v4()).is_err());
    assert!(export_path(&root.join("another-session"), &task, id).is_err());
    for status in ["pending", "processing", "cancelled", "failed"] {
        let mut invalid = task.clone();
        invalid.status = status.into();
        assert!(export_path(root, &invalid, id).is_err());
    }
    let mut invalid = task.clone();
    invalid.task_type = "upload".into();
    assert!(export_path(root, &invalid, id).is_err());

    let metadata: Value = serde_json::from_str(&task.metadata).unwrap();
    for download in [
        "exports/7/export.mp4".into(),
        format!("exports/7/{}.mp4", Uuid::new_v4()),
        format!("exports/8/{id}.mp4"),
        format!("exports/7/../7/{id}.mp4"),
    ] {
        let mut invalid = task.clone();
        invalid.metadata = json!({
            "project_id": 7, "result": {"download": download, "path": root.join(&download)}
        })
        .to_string();
        assert!(export_path(root, &invalid, id).is_err());
    }
    for invalid in [
        json!({}),
        json!({"project_id": 7}),
        json!({"project_id": 8, "result": metadata["result"]}),
        json!({"project_id": 7, "result": {"path": path, "download": "../other.mp4"}}),
        json!({"project_id": 7, "result": {
            "path": root.join("other.mp4"), "download": metadata["result"]["download"]
        }}),
    ] {
        let mut row = task.clone();
        row.metadata = invalid.to_string();
        assert!(export_path(root, &row, id).is_err());
    }
}

#[cfg(unix)]
#[test]
fn linked_directories_and_files_are_not_exports() {
    use std::os::unix::fs::symlink;
    let session = tempfile::tempdir().unwrap();
    let root = session.path();
    let external = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let (_, path) = export(root, id);
    let outside = external.path().join(path.file_name().unwrap());
    fs::write(&outside, b"\0\0\0 ftyp").unwrap();
    fs::create_dir(root.join("exports")).unwrap();
    symlink(external.path(), path.parent().unwrap()).unwrap();
    assert!(open_mp4(root, &path).is_err());
    fs::remove_file(path.parent().unwrap()).unwrap();
    fs::create_dir(path.parent().unwrap()).unwrap();
    symlink(&outside, &path).unwrap();
    assert!(open_mp4(root, &path).is_err());
}

#[test]
fn reject_hard_links_even_when_the_filename_and_mp4_header_match() {
    let session = tempfile::tempdir().unwrap();
    let root = session.path();
    let (_, path) = export(root, Uuid::new_v4());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"\0\0\0 ftyp").unwrap();
    assert!(open_mp4(root, &path).is_ok());
    fs::hard_link(&path, root.join("other.mp4")).unwrap();
    assert!(open_mp4(root, &path).is_err());
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn reviews_only_the_recorded_mp4_without_a_project_or_source_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = crate::state::test_state(dir.path()).await;
    state.readonly = true;
    let root = state.temp_storage.root();
    let (task, path) = export(root, Uuid::new_v4());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        include_bytes!("../../../../tests/video/subtitle-black.mp4"),
    )
    .unwrap();
    assert!(review_export_audio(&state, path.to_str().unwrap())
        .await
        .is_err());
    assert!(review_export_audio(&state, &task.id).await.is_err());
    state.db.add_task(&task).await.unwrap();
    let report = review_export_audio(&state, &task.id).await.unwrap();
    assert_eq!(report["task_id"], task.id);
    assert_eq!(report["project_id"], 7);
    assert!(report["coverage"]["analyzed_seconds"].as_f64().unwrap() > 1.);
    for side in ["left", "right"] {
        let channel = &report["channels"][side];
        assert!(channel["rms_dbfs"].as_f64().unwrap() > -40.);
        assert_eq!(channel["peak_risk"], false);
    }
    assert_eq!(report["silence"]["count"], 0);
    assert_eq!(
        state.db.get_task(&task.id).await.unwrap().metadata,
        task.metadata
    );
    fs::write(&path, b"not an mp4").unwrap();
    assert!(review_export_audio(&state, &task.id).await.is_err());
    fs::remove_file(&path).unwrap();
    assert!(review_export_audio(&state, &task.id).await.is_err());
}

#[test]
fn separate_sample_peaks_rms_and_both_signed_rails() {
    let mut meter = Meter::new(seconds(4));
    meter.write(&[16384, 0, -16384, i16::MIN]).unwrap();
    meter
        .write(&[16384, i16::MAX, -16384, 0, i16::MAX, 0])
        .unwrap();
    meter.finish().unwrap();
    let report = meter.report(seconds(4));
    let left = &report["channels"]["left"];
    let right = &report["channels"]["right"];
    assert_eq!(left["sample_peak_dbfs"], -6.0);
    assert_eq!(left["rms_dbfs"], -6.0);
    assert_eq!(left["peak_risk"], false);
    assert_eq!(right["sample_peak_dbfs"], 0.0);
    assert_eq!(right["sample_peak_seconds"], seconds(1));
    assert_eq!(right["rms_dbfs"], -3.0);
    assert_eq!(right["peak_risk"], true);
    assert_eq!(right["full_scale_samples"], 2);
    assert_eq!(report["coverage"]["complete"], true);
    assert_eq!(report["coverage"]["analyzed_seconds"], seconds(4));
}

#[test]
fn near_full_scale_is_a_risk_even_without_rail_hits() {
    let mut meter = Meter::new(1.);
    meter.write(&[29205, 29204]).unwrap();
    let report = meter.report(1.);
    let channels = &report["channels"];
    assert_eq!(channels["left"]["peak_risk"], true);
    assert_eq!(channels["left"]["full_scale_samples"], 0);
    assert_eq!(channels["right"]["peak_risk"], false);
}

#[test]
fn silence_survives_chunk_boundaries_but_not_a_transient_in_either_ear() {
    let mut meter = Meter::new(10.);
    let quiet = vec![103; MIN_QUIET_FRAMES * 2];
    meter.write(&quiet[..2]).unwrap();
    meter.write(&quiet[2..]).unwrap();
    meter.write(&[0, -104]).unwrap();
    meter.write(&quiet[2..]).unwrap(); // too short
    meter.write(&[104, 0]).unwrap();
    meter.write(&quiet).unwrap();
    meter.finish().unwrap();
    let report = meter.report(10.);
    let silence = &report["silence"];
    assert_eq!(silence["count"], 2);
    assert_eq!(silence["intervals"][0]["start_seconds"], 0.0);
    assert_eq!(silence["intervals"][0]["end_seconds"], 0.5);
    assert_eq!(silence["intervals"][1]["start_seconds"], seconds(48001));
    assert_eq!(silence["intervals"][1]["end_seconds"], seconds(72001));
    assert_eq!(report["coverage"]["complete"], false);
    assert_eq!(report["coverage"]["stop_reason"], "decode_ended_early");
    assert_eq!(report["coverage"]["analyzed_seconds"], seconds(72001));
}

#[test]
fn interval_list_and_duration_are_bounded_without_losing_the_count() {
    let mut meter = Meter::new(MAX_SECONDS);
    let quiet = vec![0; MIN_QUIET_FRAMES * 2];
    for _ in 0..=MAX_INTERVALS {
        meter.write(&quiet).unwrap();
        meter.write(&[1000, -1000]).unwrap();
    }
    meter.finish().unwrap();
    let report = meter.report(MAX_SECONDS);
    let silence = &report["silence"];
    assert_eq!(silence["count"], MAX_INTERVALS + 1);
    assert_eq!(
        silence["intervals"].as_array().unwrap().len(),
        MAX_INTERVALS
    );
    assert_eq!(silence["truncated"], true);
    // Simulate the last sample without constructing 20 minutes of PCM.
    meter.frames = meter.limit - 1;
    meter.write(&[100, 100, i16::MAX, i16::MIN]).unwrap();
    let capped = meter.report(MAX_SECONDS + 1.);
    assert_eq!(capped["coverage"]["analyzed_seconds"], MAX_SECONDS);
    assert_eq!(capped["coverage"]["complete"], false);
    assert_eq!(capped["coverage"]["stop_reason"], "duration_limit");
    assert_eq!(capped["channels"]["left"]["full_scale_samples"], 0);
}

#[test]
fn silence_imbalance_and_antiphase_are_distinct() {
    for (pair, warning) in [
        ([0, 0], "Both"),
        ([0, 12000], "Left"),
        ([12000, 0], "Right"),
        ([12000, 120], "20 dB"),
        ([12000, -12000], ""),
    ] {
        let mut meter = Meter::new(0.5);
        meter.write(&pair.repeat(MIN_QUIET_FRAMES)).unwrap();
        meter.finish().unwrap();
        let report = meter.report(0.5);
        assert_eq!(report["silence"]["count"], usize::from(pair == [0, 0]));
        let warnings = report["warnings"].as_array().unwrap();
        if warning.is_empty() {
            assert!(warnings.is_empty());
        } else {
            assert!(warnings[0].as_str().unwrap().contains(warning));
        }
        if pair[0] == 0 {
            assert!(report["channels"]["left"]["sample_peak_dbfs"].is_null());
            assert!(report["channels"]["left"]["rms_dbfs"].is_null());
        }
    }
}
