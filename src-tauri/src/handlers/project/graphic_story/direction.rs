//! Read-only storyboard rehearsal. Resolve only omitted decisions, then use
//! the same compiler and Skia artwork as the saved project. No backing file.
use super::*;
use crate::project::motion_frame;
use base64::{engine::general_purpose::STANDARD, Engine};

pub(crate) async fn plan(story: Value, target: Option<u32>) -> Result<Value, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS
        .try_acquire()
        .map_err(|_| "正在试排其他分镜，请稍后再试")?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        rehearse(story, target)
    })
    .await
    .map_err(|e| e.to_string())?
}

// Count simultaneous information, not just characters in the headline.
// Nested layers share the same clock: extra detail gets a bounded allowance.
fn cues(group: &Value, depth: usize) -> usize {
    if depth > 3 {
        return 0;
    }
    let Some(layers) = group["layers"].as_array() else {
        return 0;
    };
    layers
        .iter()
        .take(8)
        .map(|layer| {
            [
                ("chart", "items"),
                ("route", "points"),
                ("sequence", "items"),
            ]
            .into_iter()
            .find_map(|(kind, key)| layer[kind][key].as_array().map(Vec::len))
            .unwrap_or_else(|| cues(&layer["group"], depth + 1))
        })
        .sum::<usize>()
        .min(8)
}

struct Beat {
    locked: bool,
    minimum: u32,
    preferred: u32,
    seconds: u32,
}

fn allocate(scenes: &mut [Value], target: Option<u32>) -> Result<Vec<Beat>, String> {
    if !(1..=12).contains(&scenes.len()) || target.is_some_and(|n| !(2..=60).contains(&n)) {
        return Err("试排需要 1–12 幕、总长 2–60 秒".into());
    }
    let count = scenes.len();
    let mut previous = "opening".to_string();
    let mut beats = Vec::new();
    for (i, scene) in scenes.iter_mut().enumerate() {
        if !scene.is_object() || scene.get("audio").is_some() {
            return Err(format!("第 {} 幕：试排仅支持无音频分镜", i + 1));
        }
        let linked = scene["continue_motion"] == true;
        let details = cues(&scene["group"], 1);
        let animated = scene["animate"] == true;
        if !linked && !animated && details == 0 && scene.get("art").is_none() {
            scene["art"] = json!("none");
        }
        if scene.get("layout").is_none() {
            let layout = if linked {
                previous.as_str()
            } else if i == 0 || (animated && scene.get("art").is_none()) {
                "opening"
            } else if i + 1 == count {
                "closing"
            } else if scene["art"] == "none"
                && scene["title"].as_str().is_some_and(|t| t.starts_with('“'))
            {
                "quote"
            } else if details > 0 && previous != "focus" {
                "focus"
            } else {
                "opening"
            };
            scene["layout"] = json!(layout);
        }
        previous = scene["layout"]
            .as_str()
            .ok_or("构图必须为字符串")?
            .to_owned();
        let letters = ["title", "body"]
            .iter()
            .filter_map(|k| scene[*k].as_str())
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .count() as u32;
        let action = (details as u32).div_ceil(2) + u32::from(scene.get("counter").is_some());
        let preferred = (1 + letters.div_ceil(8) + action).clamp(3, 12);
        let minimum = (scene["motion_seconds"].as_f64().unwrap_or(0.) + 0.6)
            .ceil()
            .max(2.);
        if minimum > 12. {
            return Err(format!("第 {} 幕演示过长", i + 1));
        }
        let minimum = minimum as u32;
        let locked = scene.get("seconds").is_some();
        let seconds = if locked {
            scene["seconds"]
                .as_u64()
                .filter(|s| (u64::from(minimum)..=12).contains(s))
                .ok_or_else(|| format!("第 {} 幕时长须为 {minimum}–12 的整数秒", i + 1))?
                as u32
        } else {
            minimum
        };
        beats.push(Beat {
            locked,
            minimum,
            seconds,
            preferred: preferred.max(minimum),
        });
    }
    let min: u32 = beats.iter().map(|b| b.seconds).sum();
    let max = beats
        .iter()
        .map(|b| if b.locked { b.seconds } else { 12 })
        .sum::<u32>()
        .min(60);
    let total = target.unwrap_or_else(|| {
        beats
            .iter()
            .map(|b| if b.locked { b.seconds } else { b.preferred })
            .sum::<u32>()
            .min(60)
    });
    if min > 60 {
        return Err("固定时长与演示时间超过 60 秒，请拆片或缩短分镜".into());
    }
    if !(min..=max).contains(&total) {
        return Err(format!("保留指定时长和演示后总长须在 {min}–{max} 秒之间"));
    }
    // Distribute whole seconds to the least satisfied shot, never changing
    // locked timings. There are at most 60 increments and 12 candidates.
    for _ in min..total {
        let beat = beats
            .iter_mut()
            .filter(|b| !b.locked && b.seconds < 12)
            .min_by_key(|b| b.seconds * 1000 / b.preferred)
            .ok_or("无法分配剩余时长")?;
        beat.seconds += 1;
    }
    for (scene, beat) in scenes.iter_mut().zip(&beats) {
        scene["seconds"] = json!(beat.seconds);
    }
    Ok(beats)
}

fn rehearse(mut input: Value, target: Option<u32>) -> Result<Value, String> {
    let beats = allocate(
        input
            .get_mut("scenes")
            .and_then(Value::as_array_mut)
            .ok_or("需要 scenes 数组")?,
        target,
    )?;
    let mut story: Story = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    let colors = story.validate()?;
    if story.brand.custom_logo().is_some() {
        return Err("试排仅支持内置贴纸，创建时再添加自定义 Logo".into());
    }
    let size = match story.resolution {
        RenderResolution::Portrait => (324, 576),
        RenderResolution::Square => (480, 480),
        _ => (640, 360),
    };
    let timeline = compile_timeline(story, &colors, 1., &BTreeMap::new())?;
    // Temporary layer IDs must never be used to edit a saved project.
    // Reuse the reviewer's timeline checks but attach hints to shot numbers.
    let flags = super::super::review_frames::story::flags(&timeline, f64::from(FPS), |_| true);
    let mut parts = vec![];
    let mut shots = vec![];
    let mut time = 0;
    for chunk in beats.chunks(4) {
        let columns = chunk.len().min(2) as u32;
        let mut sheet = PreviewFrame::solid(
            (
                size.0 * columns,
                size.1 * (chunk.len() as u32).div_ceil(columns),
            ),
            &colors.background,
        )?;
        for (i, beat) in chunk.iter().enumerate() {
            let frame = time + beat.seconds * FPS / 2;
            let tile = picture(&timeline, size, &colors, Some(frame), &mut None)?;
            sheet.tile(
                tile,
                (i as u32 % columns * size.0, i as u32 / columns * size.1),
            );
            let index = shots.len();
            let clip = &timeline.clips[index];
            let hints: Vec<_> = flags
                .iter()
                .filter(|flag| {
                    flag["clip_ids"].as_array().is_some_and(|ids| {
                        ids.iter().any(|id| id.as_str() == Some(clip.id.as_str()))
                    })
                })
                .map(|flag| &flag["issue"])
                .collect();
            shots.push(
                json!({"scene":index+1,"from_frame":time,"sample_frame":frame,"review":hints,
                "locked":beat.locked,"min_seconds":beat.minimum,"suggested_seconds":beat.preferred,
                "check_readability": beat.seconds < beat.preferred}),
            );
            time += beat.seconds * FPS;
        }
        let jpeg = sheet.jpeg()?;
        if jpeg.len() > 1024 * 1024 {
            return Err("试排预览图超过 1 MiB".into());
        }
        parts.push(json!({"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(jpeg)}));
    }
    Ok(
        json!({"response":{"story":input,"shots":shots,"fps":FPS,"duration_frames":time,
        "saved":false,"next":"Each sheet shows up to four midpoints in row order. Check text fit, repeated layouts, labels and reading time. Remove misleading artwork even if no flags. Revise only if needed. To save once, pass the reviewed story to create_project with material_ids:[] and title. Check transitions on the saved timeline."},"parts":parts}),
    )
}

/// None selects a settled cover. A spanning component is sampled during
/// the first shot rather than revealing a later outcome on the cover.
pub(super) fn picture(
    timeline: &Timeline,
    size: (u32, u32),
    colors: &Palette,
    frame: Option<u32>,
    logo: &mut Option<Vec<u8>>,
) -> Result<PreviewFrame, String> {
    let fps = f64::from(FPS);
    let mut picture = PreviewFrame::solid(size, &colors.background)?;
    let first = timeline.clips[0].duration();
    for p in timeline.placed_overlays() {
        let at = frame.map(i64::from);
        if !at.map_or_else(
            || p.overlay.clip_id == timeline.clips[0].id,
            |f| (motion_frame(p.start, fps)..motion_frame(p.end, fps)).contains(&f),
        ) {
            continue;
        }
        let origin = p.start - p.skip;
        if let Some(component) = p.overlay.motion_element()? {
            let elapsed = match at {
                Some(f) => (f - motion_frame(origin, fps)) as f64 / fps,
                None if p.end > first => first * 0.5,
                None => component.motion.delay + component.motion.seconds,
            };
            picture.motion(&component, elapsed)?;
            continue;
        }
        let element = saved_export::artwork(p.overlay)?.ok_or("缺少图文图层")?;
        let pose = at
            .map(|f| p.overlay.artwork_pose(origin, p.end, f, fps))
            .unwrap_or(crate::project::ArtworkPose {
                scale: 1.,
                dx: 0.,
                dy: 0.,
                opacity: 1.,
                reveal: 1.,
            });
        picture.element(
            &element,
            pose.scale as f32,
            (pose.dx as f32, pose.dy as f32),
            pose.opacity as f32,
            pose.reveal as f32,
            |src| {
                if src.starts_with("custom:") {
                    return logo.take().ok_or("缺少角标贴纸".into());
                }
                saved_export::builtin_png(src.strip_prefix("builtin:").ok_or("只能使用内置插画")?)
            },
        )?;
    }
    Ok(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planning_respects_explicit_choices_and_allocates_whole_seconds() {
        let mut scenes = vec![
            json!({"title":"Start","layout":"focus","seconds":3}),
            json!({"title":"Move","group":{"layers":[{"route":{"points":[{"x":80,"y":90},{"x":150,"y":800}]}}]},
                "body":"Watch the marker as it crosses the bridge."}),
            json!({"title":"Arrive","continue_motion":true}),
            json!({"title":"End","motion_seconds":3.5,"counter":{"to":24}}),
        ];
        let beats = allocate(&mut scenes, Some(18)).unwrap();
        assert_eq!(beats.iter().map(|b| b.seconds).sum::<u32>(), 18);
        assert_eq!(beats[0].seconds, 3);
        assert_eq!(scenes[0]["layout"], "focus");
        assert_eq!(scenes[1]["layout"], scenes[2]["layout"]);
        assert!(beats[1].seconds > beats[2].seconds);
        assert!(beats[3].seconds >= 5);
        assert_eq!(scenes[3]["layout"], "closing");
        assert!(allocate(&mut scenes, Some(19)).is_err());
        assert!(allocate(&mut [json!({"title":"x"})], Some(13)).is_err());
    }

    #[test]
    fn rehearsal_reports_repetition_without_publishing_transient_ids() {
        let slide = json!({"title":"Round","art":"none","seconds":3});
        let draft = json!({"theme":"orbit","resolution":"1080p","scenes":[slide,slide,slide]});
        let out = rehearse(draft, None).unwrap();
        let shots = &out["response"]["shots"];
        for shot in shots.as_array().unwrap() {
            assert_eq!(
                shot["review"],
                json!(["repeated_layout", "repeated_pacing"])
            );
            assert!(shot.get("clip_id").is_none());
        }
    }

    #[test]
    fn linked_take_is_one_ordinary_layer_per_component_in_all_aspects() {
        let catalog: Value = serde_json::from_str(CATALOG).unwrap();
        let mut input = catalog["relay"]["story"].clone();
        input["scenes"][1]["title"] = json!("中途\n换站");
        input["scenes"][1]
            .as_object_mut()
            .unwrap()
            .remove("highlight");
        for resolution in ["1080p", "portrait", "square"] {
            input["resolution"] = json!(resolution);
            let mut story: Story = serde_json::from_value(input.clone()).unwrap();
            let colors = story.validate().unwrap();
            let timeline = compile_timeline(story, &colors, 1., &BTreeMap::new()).unwrap();
            let saved = Timeline::parse(&timeline.to_json()).unwrap();
            let motion: Vec<_> = saved
                .placed_overlays()
                .into_iter()
                .filter(|p| p.overlay.is_motion())
                .collect();
            assert_eq!(motion.len(), 2);
            for layer in motion {
                assert_eq!((layer.start, layer.end), (0., 11.));
                assert_eq!(layer.overlay.clip_id, saved.clips[0].id);
                let spec = layer.overlay.motion_element().unwrap().unwrap().motion;
                assert_eq!((spec.delay, spec.seconds), (0.5, 10.));
            }
            let preview = rehearse(input.clone(), Some(11)).unwrap();
            assert_eq!(preview["response"]["duration_frames"], 330);
            assert_eq!(preview["response"]["shots"][1]["sample_frame"], 165);
            assert_eq!(preview["response"]["shots"][1]["review"], json!([]));
            assert_eq!(preview["parts"].as_array().unwrap().len(), 1);
        }
    }

    #[test]
    fn orphaned_or_conflicting_links_are_not_silently_restarted() {
        let catalog: Value = serde_json::from_str(CATALOG).unwrap();
        for (index, key, value) in [
            (0, "continue_motion", json!(true)),
            (0, "motion_seconds", json!(1.)),
            (1, "layout", json!("focus")),
            (1, "counter", json!({"to":5})),
            (2, "animate", json!(true)),
            (2, "art", json!("moon")),
        ] {
            let mut story = catalog["relay"]["story"].clone();
            story["scenes"][index][key] = value;
            assert!(rehearse(story, None).is_err(), "{key}");
        }
        for bad in [json!(42), json!({"scenes":[null]}), json!({"scenes":[]})] {
            assert!(rehearse(bad, None).is_err());
        }
    }
}
