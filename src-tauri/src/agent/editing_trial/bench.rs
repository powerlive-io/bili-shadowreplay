//! Offline replay of fixed briefs or blind create_project responses.
use super::{call, export_project, library, session, BenchResult};
use crate::{
    handlers::project::canvas::FPS,
    project::{timeline_frame, OverlayContent, Timeline},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

const CASES: [&str; 5] = ["science", "profile", "game", "data", "product"];
type Counts = BTreeMap<String, usize>;

fn read_args(path: &Path) -> BenchResult<Value> {
    if !path.symlink_metadata()?.is_file() {
        return Err("expected a regular JSON file".into());
    }
    let args: Value = serde_json::from_slice(&fs::read(path)?)?;
    if args["material_ids"] != json!([])
        || args["title"].as_str().is_none_or(|s| s.trim().is_empty())
        || args.as_object().is_none_or(|obj| obj.len() != 3)
    {
        return Err("expected only material_ids: [], title and story".into());
    }
    let story = &args["story"];
    let scenes = story["scenes"]
        .as_array()
        .filter(|scenes| !scenes.is_empty())
        .ok_or("missing story scenes")?;
    if story["brand"].get("font").is_some()
        || story["brand"].get("logo_sticker_id").is_some()
        || scenes.iter().any(|scene| scene.get("audio").is_some())
    {
        return Err("no fonts, logos or audio in this benchmark".into());
    }
    // Leave the story untouched for the actual create_project validator.
    Ok(args)
}

#[derive(Deserialize)]
struct Review {
    fps: f64,
    duration_frames: u64,
    frames: Vec<u64>,
    layout_review: LayoutReview,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
struct LayoutReview {
    dark_center_frames: Vec<u64>,
    artwork_flags: Vec<Flag>,
    story_flags: Vec<Flag>,
}

#[derive(Deserialize)]
struct Flag {
    issue: String,
}

#[derive(Default, Serialize)]
struct Stats {
    seconds: f64,
    scenes: usize,
    render_ms: u128,
    styles: Counts,
    sampled_frames: usize,
    dark_center_frames: usize,
    artwork_flags: Counts,
    story_flags: Counts,
    warnings: Counts,
}

impl Stats {
    fn add(&mut self, case: &Self) {
        self.seconds += case.seconds;
        self.scenes += case.scenes;
        self.render_ms += case.render_ms;
        self.sampled_frames += case.sampled_frames;
        self.dark_center_frames += case.dark_center_frames;
        for (total, counts) in [
            (&mut self.styles, &case.styles),
            (&mut self.artwork_flags, &case.artwork_flags),
            (&mut self.story_flags, &case.story_flags),
            (&mut self.warnings, &case.warnings),
        ] {
            for (key, count) in counts {
                *total.entry(key.clone()).or_default() += count;
            }
        }
    }

    fn style(&mut self, name: impl Into<String>) {
        *self.styles.entry(name.into()).or_default() += 1;
    }

    fn group(&mut self, group: &Value) {
        for layer in group["layers"].as_array().into_iter().flatten() {
            if let Some(nested) = layer.get("group") {
                self.group(nested);
            }
            if layer.get("route").is_some() {
                self.style("route");
            }
            for kind in ["sequence", "chart"] {
                if let Some(style) = layer[kind]["style"].as_str() {
                    self.style(format!("{kind}:{style}"));
                }
            }
        }
    }
}

async fn run_case(
    input: &Path,
    dest: &Path,
    export: bool,
    expected: &Value,
    totals: &mut Stats,
) -> BenchResult<Value> {
    let args = read_args(input)?;
    let started = Instant::now();
    fs::create_dir(dest)?;
    fs::write(dest.join("input.json"), serde_json::to_vec_pretty(&args)?)?;
    let (_dir, state) = library().await?;
    let backend = session(&state);
    let made = call(&backend, "create_project", args.clone()).await?;
    let id = made["project"]["id"].as_i64().ok_or("missing project")?;
    let saved = state.db.get_project(id).await?.timeline;
    fs::write(dest.join("timeline.json"), &saved)?;
    let timeline = Timeline::parse(&saved)?;
    let scenes = args["story"]["scenes"].as_array().unwrap();
    if timeline.clips.len() != scenes.len()
        || !timeline.audio_tracks.is_empty()
        || timeline.clips.iter().any(|clip| clip.volume != 0.)
    {
        return Err("expected one muted canvas clip per scene and no audio tracks".into());
    }
    let fps = f64::from(FPS);
    let midpoints: Vec<_> = timeline
        .placed()
        .iter()
        .map(|p| timeline_frame(p.offset + p.clip.duration() / 2., fps))
        .collect();
    let mut reviews = Vec::new();
    for (batch, frames) in midpoints.chunks(5).enumerate() {
        let pictures = call(
            &backend,
            "preview_project_frames",
            json!({"id":id,"frames":frames}),
        )
        .await?;
        let parts = pictures["parts"]
            .as_array()
            .ok_or("missing preview frames")?;
        if parts.len() != frames.len() || pictures["response"]["frames"] != json!(frames) {
            return Err("preview did not return the requested midpoints".into());
        }
        for (i, part) in parts.iter().enumerate() {
            fs::write(
                dest.join(format!("scene-{}.jpg", batch * 5 + i)),
                STANDARD.decode(part["data"].as_str().ok_or("missing JPEG")?)?,
            )?;
        }
        reviews.push(pictures["response"].clone());
    }
    fs::write(
        dest.join("review.json"),
        serde_json::to_vec_pretty(&reviews)?,
    )?;
    if export {
        export_project(&backend, id, &dest.join("final.mp4")).await?;
    }
    let mut stats = Stats {
        seconds: timeline.duration(),
        scenes: scenes.len(),
        render_ms: started.elapsed().as_millis(),
        ..Stats::default()
    };
    let mut samples = vec![];
    for (page, review) in reviews.into_iter().enumerate() {
        let review: Review = serde_json::from_value(review)?;
        if review.fps != fps || review.duration_frames != timeline_frame(stats.seconds, fps) {
            return Err("preview clock disagrees with saved timeline".into());
        }
        samples.extend(review.frames);
        stats.dark_center_frames += review.layout_review.dark_center_frames.len();
        for flag in review.layout_review.artwork_flags {
            *stats.artwork_flags.entry(flag.issue).or_default() += 1;
        }
        // Timeline-wide hints repeat on each page of the same revision.
        if page == 0 {
            for flag in review.layout_review.story_flags {
                *stats.story_flags.entry(flag.issue).or_default() += 1;
            }
        }
        for warning in review.warnings {
            *stats.warnings.entry(warning).or_default() += 1;
        }
    }
    stats.sampled_frames = samples.len();
    let theme = args["story"]["theme"].as_str().ok_or("missing theme")?;
    stats.style(format!("theme:{theme}"));
    let mut cuts = vec![];
    for (i, placed) in timeline.placed().iter().enumerate() {
        let scene = &scenes[i];
        let start = placed.offset;
        let seconds = placed.clip.duration();
        let midpoint = midpoints[i];
        if scene["seconds"].as_f64() != Some(seconds) {
            return Err(format!("scene {i}: mismatched duration").into());
        }
        let layout = scene["layout"].as_str().ok_or("missing layout")?;
        stats.style(format!("layout:{layout}"));
        for key in ["highlight", "counter"] {
            if !scene[key].is_null() {
                stats.style(key);
            }
        }
        if scene["continue_motion"] == true {
            stats.style("continue_motion");
        }
        stats.group(&scene["group"]);
        cuts.push(json!({
            "start":start, "seconds":seconds, "layout":layout, "midpoint_frame":midpoint
        }));
    }
    // Use the saved motion clocks, not a guessed duration per scene. A
    // continued layer's clock may start before its current clip.
    let mut motion = vec![];
    for placed in timeline.placed_overlays() {
        let OverlayContent::Sticker { element } = &placed.overlay.content else {
            continue;
        };
        if let Some(component) = placed.overlay.motion_element()? {
            let clock = component.motion;
            let start = placed.start - placed.skip + clock.delay;
            motion.push(json!({"src":element["src"], "start":start, "end":start + clock.seconds}));
        } else if let Some(src) = element["src"]
            .as_str()
            .filter(|s| s.starts_with("builtin:"))
        {
            stats.style(src);
        }
    }
    let resolution = json!(timeline.render_settings.resolution);
    let checks = json!({
        "resolution":resolution == expected["resolution"],
        "seconds":expected["seconds"].as_f64() == Some(stats.seconds),
        "scenes":expected["scenes"] == stats.scenes,
    });
    totals.add(&stats);
    Ok(json!({
        "checks":checks, "resolution":resolution, "stats":stats, "cuts":cuts,
        "motion":motion, "fps":FPS, "sample_frames":samples
    }))
}

#[tokio::test]
#[ignore = "Offline graphic director benchmark; see tests/graphic-bench/README.md"]
async fn graphic_director_benchmark() -> BenchResult<()> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/graphic-bench");
    let prompts: Value = serde_json::from_slice(&fs::read(fixtures.join("prompts.json"))?)?;
    let criteria: Value = serde_json::from_slice(&fs::read(fixtures.join("criteria.json"))?)?;
    let (mode, input) = match env::var_os("BSR_BENCH_INPUT") {
        Some(dir) => ("blind", PathBuf::from(dir)),
        None => ("reference", fixtures.join("reference")),
    };
    if !input.is_dir() {
        return Err(format!("not an input directory: {}", input.display()).into());
    }
    let export = env::var("BSR_TRIAL_EXPORT").as_deref() == Ok("1");
    let root = PathBuf::from(env::var_os("BSR_TRIAL_OUT").ok_or("set a fresh BSR_TRIAL_OUT")?);
    fs::create_dir(&root)?;
    let mut cases = json!({});
    let mut totals = Stats::default();
    let mut failed = vec![];
    let mut rendered = 0;
    let mut matches = Counts::new();
    for id in CASES {
        let path = input.join(format!("{id}.json"));
        let expected = &criteria[id];
        let result = run_case(&path, &root.join(id), export, expected, &mut totals).await;
        let mut case = match result {
            Ok(case) => {
                rendered += 1;
                let mut passed = true;
                for (key, value) in case["checks"].as_object().unwrap() {
                    let matched = value.as_bool() == Some(true);
                    *matches.entry(key.clone()).or_default() += usize::from(matched);
                    passed &= matched;
                }
                if !passed {
                    failed.push(id);
                }
                case
            }
            Err(err) => {
                failed.push(id);
                json!({"error":err.to_string()})
            }
        };
        case["prompt"] = prompts[id].clone();
        case["expected"] = expected.clone();
        cases[id] = case;
    }
    let report = json!({
        "mode":mode, "export":export, "instruction":prompts["instruction"], "cases":cases,
        "aggregate":{"requested":CASES.len(), "rendered":rendered, "failed":failed,
                     "matched_constraints":matches, "stats":totals}
    });
    let path = root.join("report.json");
    fs::write(&path, serde_json::to_vec_pretty(&report)?)?;
    eprintln!("Graphic benchmark: {}", path.display());
    if !failed.is_empty() {
        return Err(format!("invalid or out-of-brief cases: {failed:?}").into());
    }
    Ok(())
}
