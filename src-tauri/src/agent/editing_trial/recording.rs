//! From src-tauri, with an existing local MP4 (>=12s) and matching .srt:
//! BSR_TRIAL_MP4=/path/trial.mp4 BSR_TRIAL_OUT=/path/new-dir \
//! cargo test --no-default-features --features headless recording_director_benchmark -- --ignored --nocapture
//! Set BSR_TRIAL_EXPORT=1 to also export each saved cut. Copy and data are
//! illustrative, not claims about the recording. No model or transcription.
use super::*;
use crate::project::{timeline_frame, OverlayContent, Timeline};
use base64::{engine::general_purpose::STANDARD, Engine};

async fn import_recording(state: &State) -> BenchResult<i64> {
    let input = PathBuf::from(env::var_os("BSR_TRIAL_MP4").ok_or("set BSR_TRIAL_MP4")?);
    let output = PathBuf::from(&state.config.read().await.output);
    fs::create_dir_all(&output)?;
    let video = output.join("trial.mp4");
    fs::copy(&input, &video)?;
    fs::copy(input.with_extension("srt"), video.with_extension("srt"))?;
    let duration = ffmpeg_utils::probe_local_media_details(&video)
        .await?
        .playback_duration();
    if duration < 12. {
        return Err("BSR_TRIAL_MP4 must be at least 12 seconds".into());
    }
    let row = serde_json::from_value(json!({
        "id":0,"file":"trial.mp4","room_id":"1","cover":"","note":"","length":duration as i64,
        "duration":duration,"size":video.metadata()?.len(),"status":1,"bvid":"","title":"",
        "desc":"","tags":"","area":0,"created_at":"","platform":"bilibili"
    }))?;
    Ok(state.db.add_video(&row).await?.id)
}

#[derive(Default)]
struct Stereo(Vec<i16>);

impl ffmpeg_utils::AudioSink for Stereo {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.0.extend_from_slice(samples);
        Ok(())
    }
}

// Compare decoded playback, not container bytes. Only the eleven-second
// test cut is decoded; no raw samples are written to the report.
async fn soundtrack(path: &Path) -> BenchResult<Vec<i16>> {
    let decoded = ffmpeg_utils::decode_local_stereo_timeline(
        path,
        ffmpeg_utils::AudioDecodeOptions { sample_rate: 48000 },
        ffmpeg_utils::AudioRange {
            start: 0.,
            duration: 11.,
        },
        Stereo::default(),
    )
    .await?;
    if !decoded.has_audio || decoded.sink.0.len() < 11 * 48000 * 2 {
        return Err("Incomplete export soundtrack".into());
    }
    Ok(decoded.sink.0)
}

fn plan(case: &str, fps: f64) -> Value {
    let from = timeline_frame(0.5, fps);
    let freeze = timeline_frame(8., fps);
    let duration = timeline_frame(10., fps);
    let add =
        |item: Value| json!({"op":"add","from_frame":from,"duration_frames":duration,"item":item});
    let caption = |text: &str| {
        add(json!({"kind":"text","text":text,"font_size":66,"position":{"x":960,"y":180}}))
    };
    match case {
        "game" => json!({"explain":{"from_frame":from,"theme":"signal","scenes":[
            {"layout":"focus","seconds":5,"label":"路线示意","title":"沿河向北",
             "body":"从营地出发，走到桥头。",
             "group":{"layers":[{"route":{"curve":"straight","marker":"arrow","trail":true,"points":[
                {"x":220,"y":780,"at":0,"label":"营地"},
                {"x":220,"y":260,"at":0.5,"label":"桥头"},
                {"x":790,"y":260,"at":1,"label":"东门"}
             ]}}]}},
            {"layout":"focus","seconds":5,"label":"路线示意","title":"过桥向东",
             "body":"到东门集合。","continue_motion":true}
        ]}}),
        "dialogue" => json!({"edits":[
            caption("对白高光 · 接话倒计时（示意）"),
            add(json!({"kind":"motion","preset":"counter","size":420,"dock":"top-right",
                "motion":{"theme":"orbit","panel":"solid","seconds":10,"from":10,"to":0,"suffix":"秒"}}))
        ]}),
        "teaching" => json!({"edits":[
            add(json!({"kind":"video","frame_ref":freeze})),
            add(json!({"kind":"callout","preset":"corners","position":{"x":960,"y":540},"size":360})),
            caption("构图示意 · 观察画面中心")
        ]}),
        "data" => json!({"explain":{"from_frame":from,"frame_ref":freeze,"theme":"paper","scenes":[
            {"layout":"focus","seconds":10,"label":"数据示意","title":"第二轮得分最高",
             "body":"比第一轮多得 30 分。","motion_seconds":2,
             "group":{"layers":[{"chart":{"style":"bars","unit":"分","max":100,"items":[
                {"label":"第一轮","value":50},{"label":"第二轮","value":80},{"label":"第三轮","value":65}
             ]}}]}}
        ]}}),
        _ => unreachable!(),
    }
}

async fn run_case(
    state: &State,
    material: i64,
    case: &str,
    dest: &Path,
    export: bool,
) -> BenchResult<Value> {
    fs::create_dir(dest)?;
    let backend = session(state);
    let call = |name, args| super::call(&backend, name, args);
    let made = call("create_project", json!({"material_ids":[material]})).await?;
    let id = made["project"]["id"].as_i64().ok_or("missing project")?;
    let source = Timeline::parse(&state.db.get_project(id).await?.timeline)?;
    // Keep five seconds, jump forward to include a later cue when possible,
    // then keep six seconds. All four interventions span [0.5, 10.5).
    let second = source
        .visible_subtitles()
        .find(|(start, _, _)| *start >= 5.)
        .map_or(6., |(start, _, _)| (start - 2.).floor())
        .clamp(5.1, source.duration() - 6.);
    tools::call(
        state,
        "set_project_clips",
        json!({"id":id,"clips":[
            {"material_id":material,"start":0,"end":5},
            {"material_id":material,"start":second,"end":second+6.}
        ]}),
    )
    .await?;
    let base = state.db.get_project(id).await?.timeline;
    let before = Timeline::parse(&base)?;
    if before.clips.len() != 2 || !before.has_visible_subtitles() {
        return Err("expected a two-part cut with visible SRT dialogue".into());
    }
    let view = call("get_project_composition", json!({"id":id})).await?;
    let fps = view["fps"].as_f64().ok_or("missing project fps")?;
    // Include the first uncovered frame. The last second of the recording
    // must not freeze, repeat, or vanish after the explainer.
    let frames = [0., 2., 5., 8., 10.5].map(|t| timeline_frame(t, fps));
    let sample = json!({"id":id,"frames":frames});
    let original = call("preview_project_frames", sample.clone()).await?;
    // The four cases use identical cuts. Keep one unmodified export as an
    // audio control, independent of the source codec and discontinuous cuts.
    if export && case == "game" {
        export_project(&backend, id, &dest.join("control.mp4")).await?;
    }
    let mut edit = plan(case, fps);
    edit["id"] = json!(id);
    edit["revision"] = view["revision"].clone();
    edit["dry_run"] = json!(true);
    let draft = call("edit_project_composition", edit.clone()).await?;
    let key = draft["preview_id"].as_str().ok_or("missing preview_id")?;
    let trial = call(
        "preview_project_frames",
        json!({"id":id,"frames":frames,"preview_id":key}),
    )
    .await?;
    if state.db.get_project(id).await?.timeline != base {
        return Err("dry run modified the project".into());
    }
    let saved = call(
        "edit_project_composition",
        json!({"id":id,"revision":view["revision"],"preview_id":key,"dry_run":false}),
    )
    .await?;
    let final_frames = call("preview_project_frames", sample).await?;
    let raw = state.db.get_project(id).await?.timeline;
    fs::write(dest.join("timeline.json"), &raw)?;
    let after = Timeline::parse(&raw)?;
    let mut checks = json!({"edit":edit});
    for (stage, composition, pictures) in [
        ("original", &view, &original),
        ("draft", &draft, &trial),
        ("saved", &saved, &final_frames),
    ] {
        let meta = &pictures["response"];
        checks[stage] = json!({"quality_checks":composition["quality_checks"],"review":meta});
        let parts = pictures["parts"].as_array().ok_or("missing JPEGs")?;
        if meta["frames"] != json!(frames) || parts.len() != frames.len() {
            return Err(format!("{stage}: wrong sample frames").into());
        }
        if stage != "saved" {
            for (frame, part) in frames.iter().zip(parts) {
                fs::write(
                    dest.join(format!("{stage}-{frame}.jpg")),
                    STANDARD.decode(part["data"].as_str().ok_or("missing JPEG")?)?,
                )?;
            }
        }
    }
    let changed: Vec<_> = frames
        .iter()
        .enumerate()
        .filter_map(|(i, frame)| (original["parts"][i] != trial["parts"][i]).then_some(*frame))
        .collect();
    // A title alone also changes every sampled picture. Check the actual
    // component, including the mapping of project second 8 past the cut.
    let layers = after.placed_overlays();
    let component = layers.iter().any(|p| {
        let OverlayContent::Sticker { element } = &p.overlay.content else {
            return false;
        };
        let layer = &element["motion"]["group"]["layers"][0];
        match case {
            "game" => layer["route"].is_object(),
            "dialogue" => element["src"] == "motion:counter",
            "teaching" => element["src"] == "builtin:callout-corners",
            "data" => layer["chart"].is_object(),
            _ => false,
        }
    });
    let freeze = layers
        .iter()
        .filter_map(|p| p.overlay.video())
        .any(|v| v.playback_rate == Some(0.) && (v.source_start - (second + 3.)).abs() <= 1. / fps);
    let preserved = json!({
        "component":component,
        "freeze_ref":!matches!(case, "teaching" | "data") || freeze,
        "main_clips":before.clips == after.clips,
        "audio":before.audio_tracks == after.audio_tracks && after.tracks.iter()
            .flat_map(|t| &t.items).filter_map(|o| o.video()).all(|v| v.volume == 0.),
        "subtitles":before.subtitles == after.subtitles && before.subtitle_style == after.subtitle_style,
        "duration":before.duration() == after.duration() && draft["duration_frames"] == view["duration_frames"],
        "draft_matches_saved":trial["parts"] == final_frames["parts"],
        "only_active_samples_changed":changed == frames[1..4]
    });
    checks["results"] = preserved.clone();
    fs::write(
        dest.join("checks.json"),
        serde_json::to_vec_pretty(&checks)?,
    )?;
    if export {
        export_project(&backend, id, &dest.join("final.mp4")).await?;
    }
    Ok(json!({
        "fps":fps,"seconds":after.duration(),"frames":frames,"changed_frames":changed,"checks":preserved,
        "visible_subtitles":before.visible_subtitles().count(),
        "motion_docks":trial["response"]["layout_review"]["motion_docks"]
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Offline recording benchmark; requires BSR_TRIAL_MP4 and fresh BSR_TRIAL_OUT"]
async fn recording_director_benchmark() -> BenchResult<()> {
    let root = PathBuf::from(env::var_os("BSR_TRIAL_OUT").ok_or("set a fresh BSR_TRIAL_OUT")?);
    let (_dir, state) = library().await?;
    let material = import_recording(&state).await?;
    fs::create_dir(&root)?;
    let export = env::var("BSR_TRIAL_EXPORT").as_deref() == Ok("1");
    let mut report = json!({"illustrative":true,"export":export,"cases":{}});
    let mut failed = vec![];
    let mut control = None;
    for case in ["game", "dialogue", "teaching", "data"] {
        let mut result = run_case(&state, material, case, &root.join(case), export)
            .await
            .unwrap_or_else(|e| json!({"error":e.to_string()}));
        if export && result["checks"].is_object() {
            if case == "game" {
                let pcm = soundtrack(&root.join("game/control.mp4")).await?;
                report["control"] = json!({"stereo_frames":pcm.len()/2,"sample_rate":48000,
                    "non_silent":pcm.iter().any(|v|v.unsigned_abs()>104)});
                control = Some(pcm);
            }
            let actual = soundtrack(&root.join(case).join("final.mp4")).await?;
            result["checks"]["decoded_audio_matches_control"] =
                json!(control.as_ref() == Some(&actual));
        }
        if result["checks"]
            .as_object()
            .is_none_or(|items| items.values().any(|v| v.as_bool() != Some(true)))
        {
            failed.push(case);
        }
        report["cases"][case] = result;
    }
    let path = root.join("report.json");
    fs::write(&path, serde_json::to_vec_pretty(&report)?)?;
    eprintln!("Recording benchmark: {}", path.display());
    if !failed.is_empty() {
        return Err(format!("failed recording cases: {failed:?}").into());
    }
    Ok(())
}
