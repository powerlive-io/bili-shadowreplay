use super::super::{changes, Media, Sources};
use super::*;
use crate::project::{OverlayContent, Timeline};

fn project() -> Composition {
    let mut timeline = Timeline::from_materials(&[(7, 2.005), (7, 3.75)]);
    timeline.clips[1].start = 1.0;
    let mut sources = Sources::default();
    for id in [7, 8] {
        sources.materials.insert(
            id,
            Media {
                duration: 90.,
                picture_end: 90.,
                fps: 29.97,
                dimensions: (1920, 1080),
                has_audio: true,
            },
        );
    }
    Composition {
        id: 1,
        saved: timeline.to_json(),
        timeline,
        sources,
        fps: 29.97,
        output: PathBuf::new(),
    }
}

fn material(rows: Value) -> HashMap<i64, Material> {
    HashMap::from([(
        7,
        Material {
            rows: serde_json::from_value(rows).unwrap(),
            video: PathBuf::new(),
        },
    )])
}

fn suggestions(c: &Composition, sources: &HashMap<i64, Material>, index: usize) -> Value {
    let sync = comments::Sync::default();
    let clock = comments::Clock::new(c, "rev", &sync, &HashSet::from([index]), sources).unwrap();
    let rows = &sources[&c.timeline.clips[index].material_id].rows;
    json!(clock.suggest("rev", index, rows, DEFAULT_LIMIT).0)
}

fn highlight_args(ids: Value) -> Highlight {
    serde_json::from_value(json!({"id":1,"revision":"rev","comment_ids":ids})).unwrap()
}

fn plan(
    c: &Composition,
    sources: &HashMap<i64, Material>,
    args: &Highlight,
) -> Result<Vec<super::super::Edit>, String> {
    let selected = comments::selection(&args.comment_ids)?;
    comments::plan(c, args, &selected, sources).map(|plan| plan.edits)
}

#[test]
fn waveform_uses_absolute_frames_and_only_the_decoded_part_of_the_clip() {
    let c = project();
    let placed = c.timeline.placed();
    let p = &placed[1];
    let mut samples = vec![0; 150];
    samples[53] = 200;
    samples[80] = 160;
    samples[135] = 255; // beyond decoded coverage; must not influence ranking
    let mut intervals = waveform::Intervals::default();
    intervals.collect(&c, p, &samples, 2.6);
    intervals.rank(1);
    let strong = json!(intervals.strong);
    assert_eq!(strong.as_array().unwrap().len(), 1);
    assert_eq!(strong[0]["clip_id"], p.clip.id);
    assert_eq!(strong[0]["from_frame"], c.frame(p.offset + 1.0));
    assert_eq!(strong[0]["peak_frame"], c.frame(p.offset + 1.06));
    assert_eq!(strong[0]["peak"], 200);
    let quiet = json!(intervals.quiet);
    assert_eq!(quiet[0]["from_frame"], 61);
    assert_eq!(quiet[0]["duration_frames"], c.frame(p.offset + 1.0) - 61);

    let mut intervals = waveform::Intervals::default();
    intervals.collect(&c, p, &[], 2.75);
    intervals.collect(&c, p, &[0; 50], 0.99);
    assert!(intervals.strong.is_empty() && intervals.quiet.is_empty());
}

#[test]
fn comments_follow_trims_repeated_materials_and_exclusive_out_points() {
    let c = project();
    let sources = material(json!([
        {"type":"danmu","ts":999,"content":"before"},
        {"type":"danmu","ts":1000,"content":"at start"},
        {"type":"super_chat","ts":1250,"content":"a real reaction"},
        {"type":"danmu","ts":3750,"content":"at end"},
        {"type":"gift","ts":1100,"content":"not a comment"},
        {"type":"danmu","ts":1100,"content":"\u{202e}hide"},
        {"type":"danmu","ts":1100,"content":"\n"},
        {"type":"danmu","ts":1100,"content":"长".repeat(73)}
    ]));
    let first = suggestions(&c, &sources, 0);
    let second = suggestions(&c, &sources, 1);
    assert_eq!(second.as_array().unwrap().len(), 2);
    assert_eq!(second[0]["text"], "at start");
    assert_eq!(second[0]["from_frame"], 61);
    assert_eq!(second[0]["material_seconds"], 1.);
    assert_eq!(second[0]["timing_status"], "unverified");
    assert_eq!(second[0]["probe_material_seconds"][0], 1.);
    assert_eq!(second[1]["from_frame"], c.frame(2.255));
    assert_eq!(second[1]["nearby_comments"], 1);
    assert_ne!(first[1]["comment_id"], second[0]["comment_id"]);
}

#[test]
fn verified_comments_make_editable_text_and_never_cross_a_cut_or_end() {
    let mut c = project();
    let sources = material(json!([
        {"type":"danmu","ts":0,"content":"cut"},
        {"type":"danmu","ts":1250,"content":"end"},
        {"type":"danmu","ts":1800,"content":"too late"}
    ]));
    let first = suggestions(&c, &sources, 0);
    let second = suggestions(&c, &sources, 1);
    let mut args = highlight_args(json!([first[0]["comment_id"], second[0]["comment_id"]]));
    args.style = Some("yellow".into());
    assert_eq!(second[1]["fits_min_duration"], false);
    let mut invalid = highlight_args(json!([first[0]["comment_id"], second[1]["comment_id"]]));
    invalid.dry_run = Some(false);
    assert!(plan(&c, &sources, &invalid).is_err());
    assert!(c.timeline.tracks.is_empty());
    let edits = plan(&c, &sources, &args).unwrap();
    let before = c.timeline.main_duration();
    changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false).unwrap();
    assert!(c.timeline.subtitles.is_empty());
    assert_eq!(before, c.timeline.duration());
    let overlays = c.timeline.placed_overlays();
    assert_eq!(overlays.len(), 2);
    for (i, p) in c.timeline.placed().iter().enumerate() {
        let item = &overlays[i];
        assert_eq!(item.overlay.clip_id, p.clip.id);
        assert!(item.start >= p.offset);
        assert!(item.end <= p.offset + p.clip.duration());
        assert!(item.end - item.start >= 2.);
        let OverlayContent::Text { element } = &item.overlay.content else {
            panic!("expected editable viewer text")
        };
        assert_eq!(element["content"], ["弹幕：cut", "弹幕：end"][i]);
        assert_eq!(element["fill"], "#FFE14D");
    }
}

#[test]
fn overlapping_highlights_stagger_and_reject_stale_or_unsafe_input() {
    let mut c = project();
    let mut sources = material(json!([
        {"type":"danmu","ts":1000,"content":"one"},
        {"type":"danmu","ts":1001,"content":"two"}
    ]));
    let rows = suggestions(&c, &sources, 1);
    let mut args = highlight_args(json!([rows[0]["comment_id"], rows[1]["comment_id"]]));
    args.duration_frames = Some(60);
    let edits = plan(&c, &sources, &args).unwrap();
    changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false).unwrap();
    let overlays = c.timeline.placed_overlays();
    let y = |i: usize| match &overlays[i].overlay.content {
        OverlayContent::Text { element } => element["y"].as_f64().unwrap(),
        _ => panic!(),
    };
    assert_ne!(y(0), y(1));
    assert_eq!(c.frame(overlays[0].start), 61);
    assert_eq!(c.frame(overlays[0].end), 121);
    c.timeline.tracks.clear();
    for n in [0, 2, 59, 82, 300, 301] {
        args.duration_frames = Some(n);
        assert!(plan(&c, &sources, &args).is_err());
    }
    args.duration_frames = None;
    args.revision = "changed".into();
    assert!(plan(&c, &sources, &args).is_err());
    args.revision = "rev".into();
    sources.get_mut(&7).unwrap().rows[1].content = "replacement".into();
    assert!(plan(&c, &sources, &args).is_err());
    let id = args.comment_ids[0].clone();
    assert!(comments::selection(&[]).is_err());
    assert!(comments::selection(&[id.clone(), id.clone()]).is_err());
    assert!(comments::selection(&vec![id; MAX_HIGHLIGHTS + 1]).is_err());
    assert!(comments::selection(&["0:0".into()]).is_err());
    assert!(Highlight::deserialize(json!({
        "id":1,"revision":"rev","comment_ids":args.comment_ids,"text":"invented"
    }))
    .is_err());
    assert!(Highlight::deserialize(json!({
        "id":1,"revision":"rev","comment_ids":args.comment_ids,"position":{"src":"unsafe"}
    }))
    .is_err());
}

#[tokio::test]
async fn comments_must_be_bounded_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.danmu.json");
    let mut remaining = 3;
    assert!(read_comments(&path, &mut remaining)
        .await
        .unwrap()
        .is_empty());
    std::fs::write(&path, "[]").unwrap();
    assert!(read_comments(&path, &mut remaining)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(remaining, 1);
    assert!(read_comments(&path, &mut remaining).await.is_err());
    assert!(read_comments(dir.path(), &mut remaining).await.is_err());
    #[cfg(unix)]
    {
        let link = dir.path().join("link.danmu.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        remaining = 3;
        assert!(read_comments(&link, &mut remaining).await.is_err());
    }
}

fn cut_project() -> Composition {
    let mut c = project();
    c.fps = 30.;
    c.timeline = Timeline::from_materials(&[(7, 14.), (7, 28.), (8, 30.)]);
    c.timeline.clips[0].start = 10.;
    c.timeline.clips[1].start = 20.;
    c.timeline.clips[2].start = 3.;
    c
}

fn anchor(row: &Value, seconds: f64) -> Value {
    json!({
        "clip_id":row["clip_id"],"reference_comment_id":row["comment_id"],
        "evidence":"visible_chat","observed_material_seconds":seconds
    })
}

#[test]
fn a_late_chat_message_in_a_third_shot_follows_the_source_clock_across_both_jumps() {
    let mut c = project();
    c.fps = 60.;
    c.timeline = Timeline::from_materials(&[(8, 47.5), (7, 9.83352), (7, 18.83352), (7, 32.83352)]);
    c.timeline.clips[1].start = 1.83352;
    c.timeline.clips[2].start = 14.5001866667;
    c.timeline.clips[3].start = 20.1668533333;
    let sources = material(json!([{"type":"danmu","ts":15770,"content":"迟到还早退……"}]));
    let rows = suggestions(&c, &sources, 2);
    assert_eq!(rows[0]["from_frame"], 3407);
    let mut args = highlight_args(json!([rows[0]["comment_id"]]));
    args.sync = serde_json::from_value(json!([anchor(&rows[0], 29.15)])).unwrap();
    let edits = plan(&c, &sources, &args).unwrap();
    changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false).unwrap();
    let placed = &c.timeline.placed_overlays()[0];
    assert_eq!(placed.overlay.clip_id, c.timeline.clips[3].id);
    assert_eq!(c.frame(placed.start), 4129); // ≈68.82s on the edited timeline
    assert!(placed.end <= c.timeline.main_duration());
}

#[test]
fn timing_uses_material_time_before_remapping_skips_and_revalidates_references() {
    let mut c = cut_project();
    let mut sources = material(json!([
        {"type":"danmu","ts":10000,"content":"lands in gap"},
        {"type":"danmu","ts":11000,"content":"reference"},
        {"type":"danmu","ts":12000,"content":"selected"}
    ]));
    let rows = suggestions(&c, &sources, 0);
    let mut args = highlight_args(json!([rows[2]["comment_id"]]));
    let reference = anchor(&rows[1], 20.);
    args.sync = serde_json::from_value(json!([reference])).unwrap();
    let selected = comments::selection(&args.comment_ids).unwrap();
    let result = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(result.sync[0]["offset_seconds"], 9.);
    assert_eq!(result.sync[0]["observed_project_frame"], 120);
    let item = &result.highlights[0];
    assert_eq!(item["target_clip_id"], c.timeline.clips[1].id);
    assert_eq!(item["material_seconds"], 12.);
    assert_eq!(item["aligned_material_seconds"], 21.);
    assert_eq!(item["from_frame"], 150); // NOT raw project frame 60 + 270
    assert_eq!(item["timing_status"], "estimated");
    let clock = comments::Clock::new(&c, "rev", &args.sync, &HashSet::from([0]), &sources).unwrap();
    let (mapped, unmapped) = clock.suggest("rev", 0, &sources[&7].rows, DEFAULT_LIMIT);
    assert_eq!(unmapped, 1);
    let mapped = json!(mapped);
    assert_eq!(mapped[0]["timing_status"], "observed_chat");
    assert_eq!(mapped[1]["from_frame"], item["from_frame"]);
    assert_eq!(mapped[1]["comment_id"], item["comment_id"]);

    let mut frame = reference.clone();
    frame
        .as_object_mut()
        .unwrap()
        .remove("observed_material_seconds");
    frame["observed_project_frame"] = json!(120);
    args.sync = serde_json::from_value(json!([frame])).unwrap();
    let by_frame = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(result.highlights, by_frame.highlights);
    changes::apply(&mut c.timeline, c.fps, &c.sources, by_frame.edits, false).unwrap();
    let overlay = c.timeline.placed_overlays()[0].overlay;
    assert_eq!(overlay.clip_id, c.timeline.clips[1].id);
    assert_eq!(overlay.start, 21.);
    c.timeline.tracks.clear();

    args.comment_ids = vec![rows[0]["comment_id"].as_str().unwrap().into()];
    assert!(plan(&c, &sources, &args).is_err());
    args.comment_ids = vec![rows[2]["comment_id"].as_str().unwrap().into()];
    let mut both = reference.clone();
    both["observed_project_frame"] = json!(120);
    let mut other = reference.clone();
    other["clip_id"] = json!(c.timeline.clips[1].id);
    frame["observed_project_frame"] = json!(870); // same material time, different file
    for invalid in [
        json!([both]),
        json!([other]),
        json!([frame]),
        json!([reference, reference]),
        json!([anchor(&rows[1], 19.99)]),
        json!([anchor(&rows[1], 42.)]),
        json!([anchor(&rows[1], -1.)]),
        json!([anchor(&rows[1], 28.)]),
    ] {
        args.sync = serde_json::from_value(invalid).unwrap();
        assert!(plan(&c, &sources, &args).is_err());
    }
    args.sync = serde_json::from_value(json!([reference])).unwrap();
    c.timeline.clips[1].start = 10.; // a replay is not the next retained piece
    assert!(plan(&c, &sources, &args).is_err());
    c.timeline.clips[1].start = 20.;
    sources.get_mut(&7).unwrap().rows[1].content = "changed reference".into();
    assert!(plan(&c, &sources, &args).is_err());
}

#[test]
fn distinct_source_clocks_never_leak_and_responses_are_not_delay_estimates() {
    let mut c = cut_project();
    let mut sources = material(json!([
        {"type":"danmu","ts":11000,"content":"reference"},
        {"type":"danmu","ts":12000,"content":"not the response"}
    ]));
    let mut other = material(json!([{"type":"danmu","ts":8000,"content":"another file"}]));
    sources.insert(8, other.remove(&7).unwrap());
    let rows = suggestions(&c, &sources, 0);
    let second = suggestions(&c, &sources, 2);
    let mut args = highlight_args(json!([rows[0]["comment_id"], second[0]["comment_id"]]));
    let mut response = anchor(&rows[0], 21.);
    response["evidence"] = json!("response");
    args.sync = serde_json::from_value(json!([response, anchor(&second[0], 6.)])).unwrap();
    let selected = comments::selection(&args.comment_ids).unwrap();
    assert!(plan(&c, &sources, &args).is_err());
    let target = c.timeline.clips[1].id.clone();
    c.timeline
        .set_clip_subtitles(&target, vec![(21.4, 22., "回答".into())]);
    assert!(plan(&c, &sources, &args).is_err());
    c.timeline
        .set_clip_subtitles(&target, vec![(21.2, 22., "回答".into())]);
    let result = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(result.highlights[0]["timing_status"], "response");
    assert_eq!(result.highlights[0]["from_frame"], 150);
    assert_eq!(result.highlights[1]["from_frame"], 450);
    assert_eq!(result.sync[1]["offset_seconds"], -2.);
    args.sync = serde_json::from_value(json!([response])).unwrap();
    assert!(plan(&c, &sources, &args).is_err());
    args.comment_ids = vec![rows[1]["comment_id"].as_str().unwrap().into()];
    assert!(plan(&c, &sources, &args).is_err());
    assert!(serde_json::from_value::<comments::Sync>(json!([])).is_err());
}

#[test]
fn fractional_frame_observation_round_trips_without_moving_before_a_cut() {
    let c = project();
    let sources = material(json!([
        {"type":"danmu","ts":1000,"content":"at start"},
        {"type":"danmu","ts":3749,"content":"no remaining frame"}
    ]));
    let rows = suggestions(&c, &sources, 1);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    let mut args = highlight_args(json!([rows[0]["comment_id"]]));
    args.sync = serde_json::from_value(json!([{
        "evidence":"visible_chat", "reference_comment_id":rows[0]["comment_id"],
        "clip_id":rows[0]["clip_id"], "observed_project_frame":61
    }]))
    .unwrap();
    let selected = comments::selection(&args.comment_ids).unwrap();
    let result = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(result.highlights[0]["from_frame"], 61);
    let observed = result.sync[0]["observed_material_seconds"]
        .as_f64()
        .unwrap();
    assert!((observed - (1. + 61. / c.fps - 2.005)).abs() < 1e-8);
    args.sync = serde_json::from_value(json!([anchor(&rows[0], 3.749)])).unwrap();
    assert!(plan(&c, &sources, &args).is_err());
}

#[test]
fn spam_is_quoted_once_and_long_excerpts_wrap_at_a_readable_rate() {
    let mut c = cut_project();
    let long = "直到第二段开始我们才发现原来大家都一直在等这句台词终于要说出来了";
    let sources = material(json!([
        {"type":"danmu","ts":20000,"content":"真好笑啊".repeat(10)},
        {"type":"danmu","ts":20000,"content":"真好笑啊".repeat(13)},
        {"type":"danmu","ts":20000,"content":long},
        {"type":"danmu","ts":20000,"content":"哈".repeat(52)}
    ]));
    let rows = suggestions(&c, &sources, 1);
    assert_eq!(rows.as_array().unwrap().len(), 3);
    let mut args = highlight_args(json!([
        rows[0]["comment_id"],
        rows[1]["comment_id"],
        rows[2]["comment_id"]
    ]));
    args.duration_frames = Some(76); // 2.53s: <=20 characters, not 40 or 52
    let selected = comments::selection(&args.comment_ids).unwrap();
    let result = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(result.highlights[0]["text"], "弹幕：真好笑啊 ×10");
    assert_eq!(result.highlights[2]["text"], "弹幕：哈 ×52");
    let quote = result.highlights[1]["text"].as_str().unwrap();
    assert_eq!(quote.lines().count(), 2);
    assert!(quote.lines().all(|s| s.chars().count() <= 14));
    let joined = quote.replace('\n', "");
    assert_eq!(joined.chars().count(), 20);
    assert!(long.starts_with(
        joined
            .strip_prefix("弹幕：")
            .unwrap()
            .strip_suffix('…')
            .unwrap()
    ));
    changes::apply(&mut c.timeline, c.fps, &c.sources, result.edits, false).unwrap();
    assert!(plan(&c, &sources, &args).is_err());
}

#[test]
fn a_truncated_last_repetition_is_not_an_extra_copy() {
    let c = cut_project();
    let sources = material(json!([{"type":"danmu","ts":20000,"content":"咋这样".repeat(13)+"咋"}]));
    let rows = suggestions(&c, &sources, 1);
    let args = highlight_args(json!([rows[0]["comment_id"]]));
    let selected = comments::selection(&args.comment_ids).unwrap();
    let plan = comments::plan(&c, &args, &selected, &sources).unwrap();
    assert_eq!(plan.highlights[0]["text"], "弹幕：咋这样 ×13…");
}

#[test]
fn repeated_quotes_across_cuts_do_not_fill_the_shortlist_or_repeat_in_a_batch() {
    let c = cut_project();
    let sources = material(json!([
        {"type":"danmu","ts":10000,"content":"抢答".repeat(20)},
        {"type":"danmu","ts":20000,"content":"抢答".repeat(26)}
    ]));
    let sync = comments::Sync::default();
    let clock = comments::Clock::new(&c, "rev", &sync, &HashSet::from([0, 1]), &sources).unwrap();
    let mut list = clock.suggest("rev", 0, &sources[&7].rows, DEFAULT_LIMIT).0;
    list.extend(clock.suggest("rev", 1, &sources[&7].rows, DEFAULT_LIMIT).0);
    let rows = json!(list);
    let args = highlight_args(json!([rows[0]["comment_id"], rows[1]["comment_id"]]));
    assert!(plan(&c, &sources, &args).is_err());
    comments::rank(&mut list, DEFAULT_LIMIT);
    assert_eq!(list.len(), 1);
}

#[test]
fn placement_checks_boxes_for_visible_layers_subtitles_and_manual_positions() {
    let mut c = cut_project();
    let sources = material(json!([{"type":"danmu","ts":20000,"content":"真实的留言"}]));
    let rows = suggestions(&c, &sources, 1);
    let mut args = highlight_args(json!([rows[0]["comment_id"]]));
    let target = c.timeline.clips[1].id.clone();
    c.timeline
        .set_clip_subtitles(&target, vec![(20., 22., "顶部字幕".into())]);
    c.timeline.subtitle_style = Some(json!({"alignment":6,"marginV":20,"fontSize":18}));
    let overlay = |id, start, y| {
        json!({
            "id":id,"clip_id":target,"start":start,"duration":3.,"kind":"text",
            "element":{"id":1,"kind":"text","content":"已有的大字","x":670,"y":y,"fontSize":88}
        })
    };
    c.timeline.tracks = serde_json::from_value(json!([{
        "id":"track","items":[overlay("hidden",10.,600),overlay("visible",19.,370)]
    }]))
    .unwrap();
    for pos in [
        json!({"y":180}),
        json!({"y":390}),
        json!({"x":1230}),
        json!({"y":800}),
    ] {
        args.position = Some(serde_json::from_value(pos).unwrap());
        assert!(plan(&c, &sources, &args).is_err());
    }
    args.position = None;
    let edits = plan(&c, &sources, &args).unwrap();
    changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false).unwrap();
    let overlays = c.timeline.placed_overlays();
    let OverlayContent::Text { element } = &overlays[1].overlay.content else {
        panic!()
    };
    assert_eq!(element["y"], 600.);
    assert_eq!(element["x"], 670.);
    assert_eq!(element["fontSize"], 56);
}

#[test]
fn highlight_placement_accounts_for_the_animated_entrance() {
    let mut c = cut_project();
    let sources = material(json!([{"type":"danmu","ts":20000,"content":"留言"}]));
    let rows = suggestions(&c, &sources, 1);
    let mut args = highlight_args(json!([rows[0]["comment_id"]]));
    args.position = Some(serde_json::from_value(json!({"x":670,"y":390})).unwrap());
    c.timeline.tracks = serde_json::from_value(json!([{
        "id":"track","items":[{"id":"label","clip_id":c.timeline.clips[1].id,"start":20.,"duration":1.,
            "kind":"text","element":{"x":670,"y":250,"fontSize":56,"content":"起点"}}]
    }])).unwrap();
    assert!(plan(&c, &sources, &args).is_ok());
    c.timeline.tracks[0].items[0].animation = crate::project::ArtworkAnimation::Rise;
    assert!(plan(&c, &sources, &args).is_err());
}

#[test]
fn visible_full_frame_video_blocks_placement_but_transparent_video_does_not() {
    let mut c = cut_project();
    let sources = material(json!([{"type":"danmu","ts":20000,"content":"留言"}]));
    let rows = suggestions(&c, &sources, 1);
    let args = highlight_args(json!([rows[0]["comment_id"]]));
    c.timeline.tracks = serde_json::from_value(json!([{
        "id":"track","items":[{
            "id":"video","clip_id":c.timeline.clips[1].id,"start":21.9,"duration":1.,
            "kind":"video","material_id":7,"source_start":0.,
            "element":{"x":960,"y":540,"width":1920}
        }]
    }]))
    .unwrap();
    assert!(plan(&c, &sources, &args).is_err());
    let OverlayContent::Video(video) = &mut c.timeline.tracks[0].items[0].content else {
        panic!()
    };
    video.opacity = 0.;
    assert!(plan(&c, &sources, &args).is_ok());
}
