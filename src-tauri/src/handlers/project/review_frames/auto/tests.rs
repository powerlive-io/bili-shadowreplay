use super::*;

fn plan(timeline: &Timeline, page: usize) -> Result<Selection, String> {
    select(timeline, 30., frame_at(timeline.duration(), 30.), page)
}

// Non-overlapping events leave no accidental savings from deduplication.
fn project(clips: usize, graphics: usize) -> Timeline {
    let clips: Vec<_> = (0..clips)
        .map(|i| json!({"id":i.to_string(),"material_id":i+1,"start":0,"end":10}))
        .collect();
    let items: Vec<_> = (0..graphics)
        .map(|i| {
            json!({"id":i.to_string(), "kind":"text","clip_id":(i/5).to_string(),
                "start":2*(i%5)+1, "duration":1, "element":{}})
        })
        .collect();
    serde_json::from_value(json!({"clips":clips, "tracks":[{"id":"g","items":items}]})).unwrap()
}

#[test]
fn long_reaction_uses_spare_tiles_even_when_split_without_a_cut() {
    let mut timeline = project(2, 0);
    timeline.clips[0].end = 21.;
    timeline.clips[1].material_id = 1;
    timeline.clips[1].start = 21.;
    timeline.clips[1].end = 68.;
    let selection = plan(&timeline, 0).unwrap();
    let coverage = &selection.metadata["coverage"];
    assert_eq!(coverage["cuts_total"], 0);
    assert_eq!(coverage["pacing_frames"].as_array().unwrap().len(), 8);
    assert!(selection.frames.windows(2).all(|w| w[1] - w[0] <= 255));
    timeline.clips.truncate(1);
    timeline.clips[0].end = 68.;
    assert_eq!(plan(&timeline, 0).unwrap().frames, selection.frames);
    let mut frames = BTreeSet::from([0, 300, 3000]);
    assert_eq!(pacing_samples(&mut frames, 301, 30.), [150]);
    frames.extend(0..PAGE_SIZE as u64);
    assert!(pacing_samples(&mut frames, 3001, 30.).is_empty());
}

#[test]
fn style_and_short_motion_can_be_judged_from_automatic_frames() {
    let mut timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":0,"end":10}],
        "subtitles":[{"id":"s","clip_id":"a","start":2,"end":3,"text":"一行需要检查的长字幕"}]
    }))
    .unwrap();
    assert!(plan(&timeline, 0).unwrap().frames.contains(&75));
    timeline.tracks = serde_json::from_value(json!([{"id":"v","kind":"video","items":[{
        "id":"push","kind":"video","clip_id":"a","material_id":1,"source_start":4,
        "start":4,"duration":0.4,"element":{"x":960,"y":540,"width":2400},
        "motion":{"from_x":960,"from_y":540,"from_width":1920,"ease_in_frames":4,"ease_out_frames":3}
    }]}])).unwrap();
    let selection = plan(&timeline, 0).unwrap();
    for frame in [120, 124, 128, 131] {
        assert!(selection.frames.contains(&frame));
    }
    assert_eq!(selection.metadata["coverage"]["overlays_total"], 1);
}

#[test]
fn short_animated_titles_are_sampled_at_full_opacity() {
    let mut timeline = project(1, 1);
    let overlay = &mut timeline.tracks[0].items[0];
    overlay.animation = crate::project::ArtworkAnimation::Rise;
    overlay.duration = 0.3;
    let selection = plan(&timeline, 0).unwrap();
    assert!(selection.frames.contains(&34)); // 9 frames from 30, 4 to enter
    assert_eq!(selection.metadata["coverage"]["overlays_total"], 1);
}

#[test]
fn keyframe_review_samples_the_original_curve_after_a_head_trim() {
    let mut timeline = project(1, 1);
    timeline.clips[0].start = 1.1;
    timeline.tracks[0].items[0].keyframes = serde_json::from_value(json!([
        {"frame":0,"opacity":0},{"frame":10},{"frame":27,"dx":-120}
    ]))
    .unwrap();
    let selection = plan(&timeline, 0).unwrap();
    assert!(selection.frames.contains(&7));
    assert!(selection.frames.contains(&24));
}

#[test]
fn short_edit_fits_one_page_with_neighbors_and_reaction_samples() {
    let timeline = project(5, 16);
    let first = plan(&timeline, 0).unwrap();
    assert_eq!(first.metadata["total_pages"], 1);
    assert_eq!(first.metadata["next_page"], Value::Null);
    let coverage = &first.metadata["coverage"];
    assert_eq!(coverage["cut_frames"], json!([300, 600, 900, 1200]));
    assert_eq!(coverage["overlays_total"], 16);
    assert_eq!(coverage["overlays_on_page"], 16);
    for at in [30, 300, 600, 900, 930, 1200] {
        assert!(first.frames.windows(3).any(|w| w == [at - 1, at, at + 1]));
        assert!(first.frames.contains(&(at + 15)));
    }
    assert_eq!(first.frames[0], 0);
    assert_eq!(first.frames.last(), Some(&1499));
    assert!(first.frames.len() <= PAGE_SIZE);
    assert!(plan(&timeline, 1).is_err());
    assert!(plan(&timeline, usize::MAX).is_err());
}

#[test]
fn caption_collisions_outrank_optional_reaction_frames() {
    let mut timeline = project(5, 16);
    for item in &timeline.tracks[0].items {
        timeline.subtitles.push(crate::project::TimelineSubtitle {
            id: item.id.clone(),
            clip_id: item.clip_id.clone(),
            start: item.start + 0.2,
            end: item.start + 0.3,
            text: "caption".into(),
            emphasis: None,
            local_asr: None,
        });
    }
    let first = plan(&timeline, 0).unwrap();
    assert_eq!(first.metadata["total_pages"], 1);
    assert_eq!(first.metadata["coverage"]["overlaps_total"], 16);
    assert_eq!(first.frames.len(), PAGE_SIZE);
    assert!(first.warnings.iter().any(|w| w.contains("did not fit")));
    for i in 0..16 {
        assert!(first.frames.contains(&(i * 60 + 36)));
    }
}

#[test]
fn pages_are_repeatable_bounded_and_preserve_all_transition_windows() {
    let timeline = project(30, 130);
    let mut cuts = Vec::new();
    let mut overlays = Vec::new();
    let mut page = 0;
    loop {
        let selection = plan(&timeline, page).unwrap();
        let repeated = plan(&timeline, page).unwrap();
        assert_eq!(repeated.frames, selection.frames);
        assert_eq!(repeated.metadata, selection.metadata);
        let meta = &selection.metadata;
        let coverage = &meta["coverage"];
        assert_eq!(meta["page"], page);
        assert_eq!(coverage["cuts_total"], 29);
        assert_eq!(coverage["overlays_total"], 130);
        assert!((1..=PAGE_SIZE).contains(&selection.frames.len()));
        assert!(selection.frames.windows(2).all(|w| w[0] < w[1]));
        if page == 0 {
            assert_eq!(coverage["overlays_on_page"], 0);
        }
        for (key, all) in [("cut_frames", &mut cuts), ("overlay_starts", &mut overlays)] {
            for value in coverage[key].as_array().unwrap() {
                let at = value.as_u64().unwrap();
                assert!(selection
                    .frames
                    .windows(3)
                    .any(|w| w == [at - 1, at, at + 1]));
                all.push(at);
            }
        }
        page += 1;
        if meta["next_page"].is_null() {
            assert_eq!(meta["total_pages"], page);
            break;
        }
        assert_eq!(meta["next_page"], page);
    }
    assert_eq!(cuts, (1..30).map(|n| n * 300).collect::<Vec<_>>());
    assert_eq!(overlays, (0..130).map(|n| n * 60 + 30).collect::<Vec<_>>());
    assert!(plan(&timeline, page).is_err());
}

#[test]
fn overlap_starts_include_trimmed_zoom_single_frame_sticker_and_late_subtitle() {
    let timeline: Timeline = serde_json::from_value(json!({
        "clips":[{"id":"a","material_id":1,"start":2,"end":3}],
        "tracks":[{"id":"v","items":[
            {"id":"zoom","kind":"video","material_id":1,"clip_id":"a","source_start":1.9,
             "start":1.9,"duration":1.5,"element":{"x":960,"y":540,"width":2600}},
            {"id":"hidden","kind":"video","material_id":2,"clip_id":"a","source_start":0,
             "opacity":0,"start":2.1,"duration":0.5,"element":{"x":1,"y":1,"width":1}}
        ]},{"id":"t","items":[
            {"id":"trimmed","kind":"text","clip_id":"a","start":3,"duration":3,"element":{}},
            {"id":"subframe","kind":"text","clip_id":"a","start":2.301,"duration":0.001,"element":{}},
            {"id":"title","kind":"text","clip_id":"a","start":2.2,"duration":0.5,"element":{}}
        ]},{"id":"s","items":[
            {"id":"sticker","kind":"sticker","clip_id":"a","start":2.66,"duration":0.04,"element":{}}
        ]}],
        "subtitles":[{"id":"sub","clip_id":"a","start":2.4,"end":2.5,"text":"caption"}]
    })).unwrap();
    let selected = plan(&timeline, 0).unwrap();
    let coverage = &selected.metadata["coverage"];
    assert_eq!(coverage["overlays_total"], 3);
    assert_eq!(coverage["subframe_overlays"], 1);
    assert_eq!(coverage["overlay_starts"], json!([0, 6, 20]));
    assert_eq!(coverage["overlap_starts"], json!([6, 12, 20]));
    assert!(selected
        .warnings
        .iter()
        .any(|s| s.contains("no output frame")));
    assert!(selected.frames.contains(&12));
    assert!(selected.frames.windows(3).any(|w| w == [29, 30, 31]));
    assert_eq!(selected.frames.last(), Some(&41)); // overlay over black
}

#[test]
fn tiny_projects_deduplicate_and_report_unrenderable_cuts() {
    let timeline = Timeline::from_materials(&[(1, 0.01), (2, 0.01)]);
    let selected = plan(&timeline, 0).unwrap();
    assert_eq!(selected.frames, [0]);
    assert_eq!(selected.metadata["coverage"]["unsampled_cuts"], 1);
    assert_eq!(selected.metadata["coverage"]["cut_frames"], json!([]));
    assert!(plan(&Timeline::default(), 0).is_err());
}
