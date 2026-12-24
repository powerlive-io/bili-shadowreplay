use super::super::{
    definitions,
    tests::{apply, example},
};
use crate::project::{OverlayContent, Timeline};
use serde_json::{json, Value};

fn protected(bounds: Value) -> Value {
    json!([{"op":"add","from_frame":75,"duration_frames":15,
        "item":{"kind":"zoom","scale":1.5,"focus_x":1.,"focus_y":0.,"keep_visible":bounds}}])
}

#[test]
fn zoom_schema_and_edits_require_a_complete_ordered_source_box() {
    let (_, _, schema) = definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "edit_project_composition")
        .unwrap();
    let zoom = schema["properties"]["edits"]["items"]["properties"]["item"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["kind"]["enum"][0] == "zoom")
        .unwrap();
    let bounds = &zoom["properties"]["keep_visible"];
    assert_eq!(bounds["additionalProperties"], false);
    assert_eq!(
        bounds["required"],
        json!(["left", "top", "right", "bottom"])
    );
    for invalid in [
        Value::Null,
        json!([0, 0, 0.4, 0.3]),
        json!({"left":0,"top":0,"right":0.4}),
        json!({"left":0,"top":0,"right":0.4,"bottom":0.3,"extra":1}),
        json!({"left":-0.1,"top":0,"right":0.4,"bottom":0.3}),
        json!({"left":0,"top":0.5,"right":0.4,"bottom":1.1}),
        json!({"left":0.4,"top":0,"right":0.4,"bottom":0.3}),
        json!({"left":0,"top":0.5,"right":0.4,"bottom":0.3}),
    ] {
        assert!(apply(&mut example(), protected(invalid)).is_err());
    }
}

#[test]
fn static_keeps_requested_scale_and_only_moves_constrained_axes() {
    let mut c = example();
    let edits = protected(json!({"left":0.1,"top":0.2,"right":0.5,"bottom":0.6}));
    let ids = apply(&mut c, edits).unwrap();
    let checks = c.quality_checks();
    assert_eq!(checks["zoom_crop_count"], 1);
    assert_eq!(
        checks["zoom_crops"],
        json!([{
            "id":ids[0], "peak_frame":75, "scale":1.5,
            "left":0.1,"top":0.0,"right":0.233333,"bottom":0.333333
        }])
    );
}

#[test]
fn both_ramps_protect_the_whole_box_even_at_opposite_edges() {
    let mut c = example();
    let mut edits = protected(json!({"left":0,"top":0.2,"right":0.8,"bottom":1}));
    edits[0]["item"]["ease_in_frames"] = json!(8);
    edits[0]["item"]["ease_out_frames"] = json!(4);
    let ids = apply(&mut c, edits).unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let p = &c.timeline.placed_overlays()[0];
    let v = p.overlay.video().unwrap();
    let motion = v.motion.unwrap();
    for frame in 75..90 {
        let e = motion.placement(&v.element, p.start, p.end, frame, c.fps);
        assert!(e.x - 0.5 * e.width >= -1e-6);
        assert!(e.x + 0.3 * e.width <= 1920. + 1e-6);
        assert!(e.y - 0.3 * e.width * 9. / 16. >= -1e-6);
        assert!(e.y + 0.5 * e.width * 9. / 16. <= 1080. + 1e-6);
    }
    assert_eq!(
        c.quality_checks()["zoom_crops"],
        json!([{
            "id":ids[0], "peak_frame":83, "scale":1.25,
            "left":0.0,"top":0.2,"right":0.2,"bottom":0.0
        }])
    );
}

#[test]
fn pillarbox_uses_picture_not_canvas_for_scale_and_crop() {
    let mut c = example();
    c.sources.materials.get_mut(&2).unwrap().dimensions = (1440, 1080);
    let ids = apply(
        &mut c,
        protected(json!({"left":0,"top":0,"right":1,"bottom":0.75})),
    )
    .unwrap();
    assert_eq!(
        c.quality_checks()["zoom_crops"],
        json!([{
            "id":ids[0], "peak_frame":75, "scale":1.333333,
            "left":0.0,"top":0.0,"right":0.0,"bottom":0.25
        }])
    );
}

#[test]
fn impossible_protection_suggests_skipping_zoom_instead_of_an_ineffective_edit() {
    for (dimensions, bottom) in [((1920, 1080), 0.96), ((1440, 1080), 0.8)] {
        let mut c = example();
        c.sources.materials.get_mut(&2).unwrap().dimensions = dimensions;
        let err = apply(
            &mut c,
            protected(json!({"left":0,"top":0,"right":0.3,"bottom":bottom})),
        )
        .unwrap_err();
        assert!(err.contains("keep_visible") && err.contains("skip zoom"));
        assert!(c.timeline.tracks.is_empty());
    }
}

#[test]
fn review_of_legacy_zoom_trimmed_into_release_uses_the_actual_visible_peak() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":75,"duration_frames":15,
        "item":{"kind":"zoom","scale":1.5,"focus_x":0.75,"focus_y":0.25,
                "ease_in_frames":8,"ease_out_frames":4}}]),
    )
    .unwrap();
    c.timeline.clips[1].start = 1.9;
    assert_eq!(
        c.quality_checks()["zoom_crops"],
        json!([{
            "id":ids[0], "peak_frame":60, "scale":1.25,
            "left":0.15,"top":0.05,"right":0.05,"bottom":0.15
        }])
    );
}

#[test]
fn sustained_zoom_and_crop_review_compare_against_the_fitted_picture() {
    for (canvas, source, fitted) in [
        ((1280, 720), (720, 1280), 607.5),
        ((720, 1280), (720, 1280), 1920.),
        ((2560, 1080), (2560, 1080), 2560.),
    ] {
        let mut c = example();
        c.timeline = Timeline::from_materials(&[(1, 1.), (2, 5.)]);
        c.sources.materials.get_mut(&1).unwrap().dimensions = canvas;
        c.sources.materials.get_mut(&2).unwrap().dimensions = source;
        let ids = apply(
            &mut c,
            json!([{"op":"add","from_frame":30,"duration_frames":150,
                "item":{"kind":"video","material_id":2,"volume":0.,"width":fitted,
                        "position":{"x":960.,"y":540.}}}]),
        )
        .unwrap();
        let checks = c.quality_checks();
        assert_eq!(checks["zoom_crop_count"], 0);
        assert_eq!(checks["editorial"]["long_punch_ins"], json!([]));

        let OverlayContent::Video(v) = &mut c.timeline.tracks[0].items[0].content else {
            panic!()
        };
        v.element.width *= 1.25;
        let checks = c.quality_checks();
        assert_eq!(checks["zoom_crop_count"], 1);
        assert_eq!(checks["zoom_crops"][0]["scale"], 1.25);
        assert_eq!(
            checks["editorial"]["long_punch_ins"],
            json!([{"id":ids[0],"from_frame":30,"duration_frames":150,"animated":false}])
        );
    }
}

#[test]
fn review_counts_all_visible_synced_enlargements_but_bounds_the_examples() {
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(2, 170.)]);
    c.sources.materials.get_mut(&2).unwrap().duration = 170.;
    // Eight exclusions, then a full page of short crops before any long ones.
    let edits = (0..34)
        .map(|i| {
            let duration = if (8..28).contains(&i) { 120 } else { 150 };
            json!({"op":"add","from_frame":i*150,"duration_frames":duration,
                "item":{"kind":"zoom","scale":1.2,"ease_in_frames":5}})
        })
        .collect();
    let ids = apply(&mut c, edits).unwrap();
    let items = &mut c.timeline.tracks[0].items;
    items[0].start = 170.;
    for (index, item) in items[1..8].iter_mut().enumerate() {
        let OverlayContent::Video(v) = &mut item.content else {
            panic!()
        };
        match index {
            0 => v.opacity = 0.,
            1 => v.source_start += 1.,
            2 => v.volume = 1.,
            3 => v.element.rotation = 15.,
            4 => v.playback_rate = Some(0.5),
            5 => v.material_id = 1,
            _ => v.element.width = 640.,
        }
    }
    let checks = &c.view(0, 1, None)["quality_checks"];
    assert_eq!(checks["zoom_crop_count"], 26);
    assert_eq!(checks["zoom_crops"].as_array().unwrap().len(), 20);
    assert_eq!(checks["zoom_crops"][0]["id"], ids[8]);
    let long = &checks["editorial"]["long_punch_ins"];
    assert_eq!(long.as_array().unwrap().len(), 5);
    assert_eq!(long[0]["id"], ids[28]);
    assert_eq!(long[0]["animated"], true);
}
