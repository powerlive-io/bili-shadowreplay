use super::*;

pub(super) fn example() -> Composition {
    let mut timeline = Timeline::from_materials(&[(1, 4.0), (2, 5.0)]);
    timeline.clips[0].start = 2.0;
    timeline.clips[1].start = 1.0;
    timeline.subtitle_style = Some(json!({"font":"Keep me"}));
    let mut sources = Sources::default();
    for id in 1..=2 {
        sources.materials.insert(
            id,
            Media {
                fps: 30.0,
                duration: 5.0,
                picture_end: 5.0,
                dimensions: (1920, 1080),
                has_audio: id == 2,
            },
        );
    }
    sources.audio.insert(3, 4.0);
    sources
        .stickers
        .insert("1f600".into(), ("builtin:1f600".into(), 1.0));
    Composition {
        id: 1,
        saved: timeline.to_json(),
        timeline,
        sources,
        fps: 30.0,
        output: PathBuf::new(),
    }
}

pub(super) fn apply(c: &mut Composition, edits: Value) -> Result<Vec<String>, String> {
    let edits = serde_json::from_value(edits).map_err(|e| e.to_string())?;
    let ids = changes::apply(&mut c.timeline, c.fps, &c.sources, edits, false)?;
    c.sources.validate(&c.timeline, Some(&ids), c.fps)?;
    Ok(ids)
}

#[test]
fn schema_advertises_the_editor_kinds_but_no_unstructured_input() {
    let (_, _, schema) = definitions()
        .into_iter()
        .find(|(name, _, _)| *name == "edit_project_composition")
        .unwrap();
    assert_eq!(schema["required"], json!(["id", "revision"]));
    let style = &schema["properties"]["subtitle_style"];
    assert_eq!(style["additionalProperties"], false);
    assert_eq!(style["minProperties"], 1);
    assert_eq!(style["properties"]["font_size"]["maximum"], 240.);
    assert!(style["properties"].get("assStyle").is_none());
    assert_eq!(schema["properties"]["dry_run"]["default"], true);
    let edit = &schema["properties"]["edits"]["items"];
    assert_eq!(edit["additionalProperties"], false);
    let variants = edit["properties"]["item"]["oneOf"].as_array().unwrap();
    let item = |kind: &str| {
        variants
            .iter()
            .find(|variant| variant["properties"]["kind"]["enum"] == json!([kind]))
            .unwrap_or_else(|| panic!("missing item kind: {kind}"))
    };
    let kinds = [
        "clip",
        "text",
        "sticker",
        "callout",
        "video",
        "audio",
        "subtitle",
        "zoom",
        "spotlight",
        "transition",
        "shape",
        "motion",
        "backdrop",
    ];
    assert_eq!(variants.len(), kinds.len());
    for kind in kinds {
        assert_eq!(item(kind)["additionalProperties"], false, "{kind}");
    }
    let text = &item("text")["properties"];
    assert_eq!(text["tracking"]["minimum"], 0);
    assert_eq!(text["tracking"]["maximum"], 0.25);
    assert!(BUILTINS.contains("1f600"));
    assert!(!BUILTINS.contains("../1f600"));
    let callout = item("callout");
    assert_eq!(callout["required"], json!(["kind", "preset", "position"]));
    let fields = &callout["properties"];
    assert_eq!(fields["position"]["required"], json!(["x", "y"]));
    assert_eq!(
        fields["preset"]["enum"],
        json!(["corners", "circle", "arrow", "viewfinder", "pointer"])
    );
    assert_eq!(fields["animation"]["default"], "pop");
    assert_eq!(fields["keyframes"]["maxItems"], 8);
    assert_eq!(fields["keyframes"]["items"]["required"], json!(["frame"]));
    assert_eq!(fields["keyframes"]["items"]["additionalProperties"], false);
    assert_eq!(fields["size"]["default"], 280);
    assert!(fields.get("sticker_id").is_none());
    let video = item("video");
    assert_eq!(video["properties"]["frame_ref"]["type"], "integer");
    assert_eq!(video["properties"]["frame_ref"]["minimum"], 0);
    assert_eq!(video["properties"]["frame_ref"]["maximum"], u32::MAX);
    let shape = &item("shape")["properties"];
    assert_eq!(shape["shape"]["enum"], json!(["rect", "ellipse", "line"]));
    assert_eq!(shape["width"]["minimum"], 2);
    assert_eq!(shape["height"]["maximum"], 1600);
    assert_eq!(shape["keyframes"], fields["keyframes"]);
    assert!(shape.get("src").is_none());
    let motion = &item("motion")["properties"];
    assert_eq!(
        motion["dock"]["enum"],
        json!(["top-left", "top-right", "bottom-left", "bottom-right"])
    );
    assert_eq!(
        motion["motion"]["properties"]["panel"]["enum"],
        json!(["soft", "solid"])
    );
}

#[test]
fn mcp_composition_requires_changes_and_keeps_explain_standalone() {
    let tool = crate::mcp::tools::definitions(false)
        .into_iter()
        .find(|tool| tool["name"] == "edit_project_composition")
        .unwrap();
    let validate = |mut changes: Value| {
        changes["id"] = json!(1);
        changes["revision"] = json!("saved");
        crate::mcp::protocol::validate_arguments(&tool["inputSchema"], &changes, "arguments")
    };
    let explain = json!({"from_frame":0,"theme":"orbit","scenes":[
        {"layout":"focus","title":"Replay","seconds":3}
    ]});
    validate(json!({"explain":explain})).unwrap();
    validate(json!({"subtitle_style":{"bold":false}})).unwrap();
    validate(json!({"graphic_template":"live","edits":[]})).unwrap();
    let remove = json!({"op":"remove","id":"layer"});
    validate(json!({"edits":[remove]})).unwrap();
    for invalid in [
        json!({}),
        json!({"edits":[]}),
        json!({"subtitle_style":{}}),
        json!({"explain":explain,"edits":[remove]}),
        json!({"explain":explain,"subtitle_style":{"bold":true}}),
        json!({"preview_id":"trial","edits":[remove]}),
        json!({"replace_indices":[0],"edits":[remove]}),
    ] {
        assert!(validate(invalid.clone()).is_err(), "{invalid}");
    }
}

#[test]
fn assistant_composition_checks_operations_and_item_variants() {
    use crate::mcp::tools::{agent_definitions, validate_agent_args};

    let tool = agent_definitions(false)
        .find(|tool| tool.name == "edit_project_composition")
        .unwrap();
    let validate = |edit: &Value| {
        let args = json!({"id":1,"revision":"saved","edits":[edit]});
        validate_agent_args(&tool, &args)
    };
    let add = |item: Value| json!({"op":"add","from_frame":0,"duration_frames":30,"item":item});
    let update = |item: Value| json!({"op":"update","id":"layer","item":item});
    for valid in [
        add(json!({"kind":"video","frame_ref":0,"volume":0.0})),
        add(json!({"kind":"video","material_id":1,"playback_rate":0.25})),
        update(json!({"kind":"video","opacity":0.5})),
        update(json!({"kind":"audio","duck_db":0.0})),
        update(json!({"kind":"text","emphasis":null,"keyframes":[]})),
        update(json!({"kind":"text","keyframes":[
            {"frame":0,"easing":"ease","ease_range":[0.25,0.8]},{"frame":11}
        ]})),
        update(json!({"kind":"subtitle","emphasis":{"phrase":"Hi","color":"#FFFFFF"}})),
    ] {
        validate(&valid).unwrap_or_else(|error| panic!("{valid}: {error}"));
    }
    for invalid in [
        json!({"op":"add","duration_frames":30,"item":{"kind":"text","text":"Hi"}}),
        json!({"op":"add","from_frame":0,"from_subtitle":{"id":"cue","edge":"end"},
               "duration_frames":30,"item":{"kind":"text","text":"Hi"}}),
        json!({"op":"update","item":{"kind":"video","opacity":0.5}}),
        json!({"op":"remove","id":"layer","duration_frames":30}),
        add(json!({"kind":"video","frame_ref":0,"volume":1})),
        add(json!({"kind":"video","frame_ref":0,"material_id":1})),
        add(json!({"kind":"video","material_id":1,"playback_rate":0.1})),
        update(json!({"kind":"video","frame_ref":0})),
        update(json!({"kind":"motion","dock":"top-left","position":{"x":10}})),
        update(json!({"kind":"text","emphasis":{"phrase":"Hi"}})),
        update(json!({"kind":"subtitle","emphasis":{"phrase":"Hi","color":"#FFFFFF","raw":true}})),
        update(json!({"kind":"text","keyframes":[{"frame":0}]})),
        update(
            json!({"kind":"text","keyframes":[{"frame":0,"easing":"ease","ease_range":[0.5]},{"frame":1}]}),
        ),
        update(json!({"kind":"shape","src":"unstructured"})),
    ] {
        assert!(validate(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn motion_layers_validate_clock_and_preserve_it_across_retiming() {
    let mut c = example();
    let item = json!({"kind":"motion","preset":"counter","position":{"x":5,"y":1079},"motion":{"theme":"orbit","panel":"soft","from":0,"to":1.3,"decimals":1,"suffix":" 秒","seconds":1.3,"delay":0.4}});
    let add = |item: Value| json!([{"op":"add","from_frame":3,"duration_frames":60,"item":item}]);
    for (field, bad) in [
        ("theme", json!("file")),
        ("panel", json!("opaque")),
        ("panel", Value::Null),
        ("decimals", json!(3)),
        ("suffix", json!("bad\n")),
        ("seconds", json!(0)),
        ("to", json!(100000)),
    ] {
        let mut wrong = item.clone();
        wrong["motion"][field] = bad;
        assert!(apply(&mut example(), add(wrong)).is_err());
    }
    let id = apply(&mut c, add(item)).unwrap().remove(0);
    apply(&mut c,json!([{"op":"update","id":id,"from_frame":18,"duration_frames":45,"item":{"kind":"motion","size":720}}])).unwrap();
    let saved = Timeline::parse(&c.timeline.to_json()).unwrap();
    let element = saved.tracks[0].items[0].motion_element().unwrap().unwrap();
    assert!((element.motion.delay + 0.1).abs() < 1e-8);
    assert_eq!(element.motion.to, Some(1.3));
    assert_eq!(element.motion.panel.as_deref(), Some("soft"));
    assert_eq!((element.x, element.y), (5., 1079.));
    assert!(apply(
        &mut c,
        json!([{"op":"update","id":id,"item":{"kind":"sticker","size":300}}])
    )
    .is_err());
}

fn first_motion(c: &Composition) -> native_overlay::cover::MotionElement {
    c.timeline.tracks[0].items[0]
        .motion_element()
        .unwrap()
        .unwrap()
}

#[test]
fn motion_dock_uses_output_aspect_and_rotated_raster_only_when_requested() {
    use crate::project::RenderResolution;
    for resolution in [
        RenderResolution::Original,
        RenderResolution::Portrait,
        RenderResolution::Square,
    ] {
        let mut c = example();
        c.sources.materials.get_mut(&1).unwrap().dimensions = (2560, 1080);
        c.timeline.render_settings.resolution = resolution;
        let (w, h) = resolution.dimensions(2560, 1080);
        let sx = f64::from(w) / 1920.;
        let sy = f64::from(h) / 1080.;
        let unit = sx.min(sy);
        let id = apply(
            &mut c,
            json!([{
                "op":"add","from_frame":0,"duration_frames":60,
                "item":{"kind":"motion","preset":"counter","dock":"top-right",
                    "size":420,"position":{"rotation":-35},
                    "motion":{"theme":"paper","seconds":1,"to":8,"panel":"solid"}}
            }]),
        )
        .unwrap()
        .remove(0);
        let counter = first_motion(&c);
        let (rw, rh) = counter.dimensions();
        let right = counter.x * sx + f64::from(rw) * unit / 2.;
        let top = counter.y * sy - f64::from(rh) * unit / 2.;
        assert!((right / f64::from(w) - 0.96).abs() < EPSILON);
        assert!((top / f64::from(h) - 0.04).abs() < EPSILON);
        apply(
            &mut c,
            json!([{"op":"update","id":id,"item":{
                "kind":"motion","dock":"bottom-left","preset":"prism","size":400,
                "motion":{"theme":"signal","seconds":1.2}
            }}]),
        )
        .unwrap();
        let prism = first_motion(&c);
        let (rw, rh) = prism.dimensions();
        assert!(rw > 500 && rw == rh); // still rotated
        let left = prism.x * sx - f64::from(rw) * unit / 2.;
        let bottom = prism.y * sy + f64::from(rh) * unit / 2.;
        assert!((left / f64::from(w) - 0.04).abs() < EPSILON);
        assert!(bottom <= (1080. - 75.) * sy - 2. * 67.5 * unit);
        apply(
            &mut c,
            json!([{"op":"update","id":id,"item":{"kind":"motion","size":200}}]),
        )
        .unwrap();
        let resized = first_motion(&c);
        assert_eq!((resized.x, resized.y), (prism.x, prism.y));
    }
}

#[test]
fn docked_motion_spans_a_recording_cut_without_changing_media_or_audio() {
    let mut c = example();
    let clips = c.timeline.clips.clone();
    let audio = c.timeline.audio_tracks.clone();
    let subtitles = c.timeline.subtitles.clone();
    let id = apply(
        &mut c,
        json!([{"op":"add","from_frame":30,"duration_frames":90,
            "item":{"kind":"motion","preset":"counter","size":420,"dock":"top-right",
                "motion":{"theme":"signal","panel":"soft","seconds":3,"to":3}}
        }]),
    )
    .unwrap()
    .remove(0);
    let timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    assert_eq!(timeline.clips, clips);
    assert_eq!(timeline.audio_tracks, audio);
    assert_eq!(timeline.subtitles, subtitles);
    let layers = timeline.placed_overlays();
    assert_eq!(layers.len(), 1);
    let layer = &layers[0];
    assert_eq!(layer.overlay.id, id);
    assert_eq!((layer.start, layer.end), (1., 4.));
    assert!(layer.start < clips[0].duration() && layer.end > clips[0].duration());
    let motion = layer.overlay.motion_element().unwrap().unwrap();
    assert_eq!(motion.motion.panel.as_deref(), Some("soft"));
    assert_eq!(motion.motion.delay, 0.);
}

#[test]
fn motion_dock_reserves_the_styled_subtitle_band_and_rejects_conflicts() {
    let add = |options: Value| {
        let mut item = json!({"kind":"motion","preset":"orbit","dock":"top-left","size":400,
            "motion":{"theme":"orbit","seconds":1}});
        item.as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        json!([{"op":"add","from_frame":0,"duration_frames":60,"item":item}])
    };
    for invalid in [
        json!({"dock":"left"}),
        json!({"dock":null}),
        json!({"position":{"x":0}}),
        json!({"position":{"y":10}}),
        json!({"size":1600}),
        json!({"size":800,"position":{"rotation":45}}),
    ] {
        assert!(apply(&mut example(), add(invalid)).is_err());
    }
    let mut c = example();
    let style: subtitle_style::Patch = serde_json::from_value(json!({
        "alignment":8,"margin_v":120,"font_size":80
    }))
    .unwrap();
    c.timeline.subtitle_style = Some(style.apply(None).unwrap());
    let id = apply(&mut c, add(json!({}))).unwrap().remove(0);
    let first = first_motion(&c);
    assert!(first.y - 200. > 120. + 2. * 80.);
    apply(
        &mut c,
        json!([{"op":"update","id":id,"item":{
            "kind":"motion","dock":"bottom-right"
        }}]),
    )
    .unwrap();
    let second = first_motion(&c);
    assert!(second.y + 200. > 1000. && second.x > 1600.);

    // Middle alignment leaves two separate strips, not one tall safe area.
    let mut c = example();
    let style: subtitle_style::Patch = serde_json::from_value(json!({"alignment":5})).unwrap();
    c.timeline.subtitle_style = Some(style.apply(None).unwrap());
    assert!(apply(&mut c, add(json!({"size":500}))).is_err());
}

#[test]
fn grouped_graphics_remain_editable_and_seek_to_the_same_frame_after_trim() {
    let mut c = example();
    let route = json!({"points":[{"x":140,"y":800},{"x":880,"y":120}]});
    let spec = json!({"theme":"orbit","panel":"soft","seconds":2,"delay":0,"group":{"layers":[
        {"group":{"layers":[{"route":route,"start":0.25,"end":0.75}]},"mask":"iris"}
    ]}});
    let id = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":75,
            "item":{"kind":"motion","preset":"group","motion":spec}
        }]),
    )
    .unwrap()
    .remove(0);
    let read = |c: &Composition| {
        Timeline::parse(&c.timeline.to_json()).unwrap().tracks[0].items[0]
            .motion_element()
            .unwrap()
            .unwrap()
    };
    let original = read(&c).bgra(1.).unwrap();
    apply(
        &mut c,
        json!([{"op":"update","id":id,"from_frame":15,"duration_frames":60,
            "item":{"kind":"motion"}
        }]),
    )
    .unwrap();
    assert_eq!(read(&c).bgra(0.5).unwrap(), original);
    let mut revised = spec;
    revised["group"]["layers"][0]["group"]["layers"][0]["route"]["points"][1]["y"] = json!(750);
    apply(
        &mut c,
        json!([{"op":"update","id":id,"item":{"kind":"motion","motion":revised}}]),
    )
    .unwrap();
    assert!(read(&c).bgra(1.).unwrap() != original);
}

#[test]
fn shapes_keep_editable_geometry_and_motion_on_ordinary_sticker_tracks() {
    let mut c = example();
    c.timeline.graphic_template = Some("story".into());
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,"item":{
            "kind":"shape","shape":"rect","position":{"x":600,"y":300},
            "width":900,"height":2,"fill":"#85E3FF","radius":0,
            "keyframes":[{"frame":0,"opacity":0},{"frame":10,"dx":80}]
        }}]),
    )
    .unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let view = c.view(0, 100, None);
    let item = &view["items"][0];
    assert_eq!(item["kind"], "sticker");
    assert!(item.get("graphic_role").is_none());
    let element = &item["element"];
    assert_eq!(element["src"], "shape:rect");
    assert_eq!(element["shape"], json!({"fill":"#85E3FF","radius":0.0}));
    assert_eq!(element["size"], 900.);
    assert_eq!(element["aspect"], 450.);
    let hash = c.timeline.render_hash("");
    let update = |item: Value| json!([{"op":"update","id":ids[0],"item":item}]);
    apply(
        &mut c,
        update(json!({"kind":"shape","fill":"#abcdef","position":{"rotation":45}})),
    )
    .unwrap();
    let layer = &c.timeline.tracks[0].items[0];
    let edited = json!(layer);
    assert_eq!(edited["element"]["x"], 600.);
    assert_eq!(edited["element"]["rotation"], 45.);
    assert_eq!(edited["element"]["size"], element["size"]);
    assert_eq!(edited["element"]["aspect"], element["aspect"]);
    assert_eq!(edited["element"]["shape"]["fill"], "#abcdef");
    assert_eq!(edited["keyframes"], item["keyframes"]);
    assert_ne!(hash, c.timeline.render_hash(""));
    apply(
        &mut c,
        update(json!({"kind":"shape","shape":"ellipse","height":1600,"animation":"rise"})),
    )
    .unwrap();
    let edited = json!(c.timeline.tracks[0].items[0]);
    assert_eq!(edited["element"]["src"], "shape:ellipse");
    assert_eq!(edited["element"]["size"], 1600.);
    assert_eq!(edited["element"]["aspect"], 900. / 1600.);
    assert_eq!(edited["animation"], "rise");
    assert!(edited.get("keyframes").is_none());
    assert!(apply(&mut c, update(json!({"kind":"sticker","size":80}))).is_err());
}

#[test]
fn shapes_accept_only_local_primitives_and_bounded_dimensions() {
    let add = |item: Value| json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}]);
    for patch in [
        json!({"shape":"path"}),
        json!({"shape":"https://example.org/a.svg"}),
        json!({"src":"builtin:1f600"}),
        json!({"path":"M1 1"}),
        json!({"fill":"url(https://example.org)"}),
        json!({"fill":"#+12345"}),
        json!({"radius":-1}),
        json!({"radius":801}),
        json!({"width":1.99}),
        json!({"height":1601}),
        json!({"position":{"rotation":181}}),
    ] {
        let mut item = json!({"kind":"shape","shape":"rect"});
        item.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(apply(&mut example(), add(item)).is_err(), "{patch}");
    }
    let mut c = example();
    let ids = apply(
        &mut c,
        add(json!({"kind":"shape","shape":"line","width":2,"height":1600})),
    )
    .unwrap();
    let update = |w| json!([{"op":"update","id":ids[0],"item":{"kind":"shape","width":w}}]);
    apply(&mut c, update(1600)).unwrap();
    let element = json!(c.timeline.tracks[0].items[0])["element"].clone();
    assert_eq!(element["aspect"], 1.);
    assert_eq!(element["src"], "shape:line");
    assert!(apply(&mut c, update(1)).is_err());
    let ids = apply(&mut c, add(json!({"kind":"sticker","sticker_id":"1f600"}))).unwrap();
    assert!(apply(
        &mut c,
        json!([{"op":"update","id":ids[0],"item":{"kind":"shape","shape":"line"}}])
    )
    .is_err());
}

#[test]
fn plain_text_typography_is_editable_after_reopen_and_clears_on_reassignment() {
    let mut c = example();
    c.timeline.graphic_template = Some("live".into());
    let accent = json!({"phrase":"Go","color":"#ffaA00"});
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","graphic_role":"free","text":"Go Go","tracking":0.25,"emphasis":accent}
        }]),
    ).unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let current = |c: &Composition| c.view(0, 100, None)["items"][0]["element"].clone();
    let update = |item: Value| json!([{"op":"update","id":ids[0],"item":item}]);
    let saved = current(&c);
    assert_eq!(saved["tracking"], 0.25);
    assert_eq!(saved["emphasis"], accent);
    serde_json::from_value::<native_overlay::cover::Element>(saved).unwrap();
    apply(&mut c, update(json!({"kind":"text","text":"Ready Go"}))).unwrap();
    assert_eq!(current(&c)["emphasis"], accent);
    apply(&mut c, update(json!({"kind":"text","text":"Gone\nGo"}))).unwrap();
    assert!(current(&c).get("emphasis").is_none());
    assert_eq!(current(&c)["tracking"], 0.25);
    let style = json!({"kind":"text","text":"Go","emphasis":accent,"tracking":0.08});
    apply(&mut c, update(style.clone())).unwrap();
    let before = c.timeline.render_hash("");
    apply(
        &mut c,
        update(json!({"kind":"text","tracking":0,"emphasis":null})),
    )
    .unwrap();
    assert_ne!(before, c.timeline.render_hash(""));
    assert!(current(&c).get("emphasis").is_none());
    assert!(current(&c).get("tracking").is_none());
    apply(&mut c, update(style)).unwrap();
    apply(&mut c, update(json!({"kind":"text","graphic_role":"card"}))).unwrap();
    graphics::resolve(&mut c.timeline, &ids, false, c.fps).unwrap();
    let card = current(&c);
    assert!(card["card"].is_object());
    assert!(card.get("tracking").is_none() && card.get("emphasis").is_none());
    assert!(apply(&mut c, update(json!({"kind":"text","tracking":0.1}))).is_err());
    assert!(apply(&mut c, update(json!({"kind":"text","emphasis":accent}))).is_err());
    assert_eq!(
        apply(
            &mut c,
            update(json!({"kind":"text","tracking":0.1,"style":"yellow"}))
        )
        .unwrap_err(),
        "edits[0]: tracking and emphasis are only available on plain text, not cards"
    );
}

#[test]
fn story_emphasis_survives_timing_edits_but_not_a_template_switch() {
    let mut c = example();
    c.timeline.graphic_template = Some("live".into());
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","graphic_role":"title","text":"Zoom"}
        }]),
    )
    .unwrap();
    graphics::resolve(&mut c.timeline, &ids, false, c.fps).unwrap();
    let OverlayContent::Text { element } = &mut c.timeline.tracks[0].items[0].content else {
        panic!("expected title")
    };
    element["tracking"] = json!(0.08);
    element["emphasis"] = json!({"phrase":"Z","color":"#FFB432"});
    apply(
        &mut c,
        json!([{"op":"update","id":ids[0],"from_frame":5,"duration_frames":20,"item":{"kind":"text"}}]),
    )
    .unwrap();
    graphics::resolve(&mut c.timeline, &ids, false, c.fps).unwrap();
    assert_eq!(
        c.view(0, 100, None)["items"][0]["element"]["emphasis"]["phrase"],
        "Z"
    );
    c.timeline.graphic_template = Some("punch".into());
    graphics::resolve(&mut c.timeline, &[], true, c.fps).unwrap();
    let view = c.view(0, 100, None);
    let title = &view["items"][0]["element"];
    assert!(title.get("tracking").is_none() && title.get("emphasis").is_none());
}

#[test]
fn plain_text_typography_rejects_invalid_patches_and_accounts_for_width() {
    for patch in [
        json!({"tracking":-0.001}),
        json!({"tracking":0.251}),
        json!({"tracking":null}),
        json!({"tracking":"0.1"}),
        json!({"tracking":0.25,"text":"X".repeat(30)}),
        json!({"emphasis":{"phrase":"go","color":"#ff1100"}}),
        json!({"emphasis":{"phrase":" ","color":"#ff1100"}}),
        json!({"emphasis":{"phrase":"Go","color":"#fff"}}),
        json!({"emphasis":{"phrase":"Go","color":"#112233ff"}}),
        json!({"emphasis":{"phrase":"Go","color":"#11zz33"}}),
        json!({"emphasis":{"phrase":"Go","color":"#112233","start":0}}),
        json!({"emphasis":["Go","#112233"]}),
        json!({"text":"Go\nGo","emphasis":{"phrase":"Go","color":"#112233"}}),
    ] {
        let mut item = json!({"kind":"text","text":"Go Go"});
        item.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let edits = json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}]);
        assert!(apply(&mut example(), edits).is_err(), "{patch}");
    }
}

#[test]
fn card_design_is_applied_on_assignment_or_switch_not_legacy_copy_edits() {
    let mut c = example();
    c.timeline.graphic_template = Some("live".into());
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","text":"Go","card":{"icon":"signal","detail":"Replay"}}
        }]),
    )
    .unwrap();
    graphics::resolve(&mut c.timeline, &ids, false, c.fps).unwrap();
    let OverlayContent::Text { element } = &mut c.timeline.tracks[0].items[0].content else {
        panic!("expected a text card")
    };
    assert_eq!(element["card"]["design"], "live");
    element["card"].as_object_mut().unwrap().remove("design");
    element["card"]["accent"] = json!("#FF3300");
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    apply(
        &mut c,
        json!([{"op":"update","id":ids[0],"from_frame":5,"duration_frames":20,
            "item":{"kind":"text","text":"Again","card":{"detail":"Ready"}}
        }]),
    )
    .unwrap();
    graphics::resolve(&mut c.timeline, &ids, false, c.fps).unwrap();
    let view = c.view(0, 100, None);
    assert_eq!(
        view["items"][0]["element"]["card"],
        json!({"icon":"signal","detail":"Ready","accent":"#FF3300"})
    );
    c.timeline.graphic_template = Some("story".into());
    graphics::resolve(&mut c.timeline, &[], true, c.fps).unwrap();
    let view = c.view(0, 100, None);
    let element = &view["items"][0]["element"];
    assert_eq!(element["card"]["design"], "story");
    assert_eq!(element["card"]["detail"], "Ready");
    serde_json::from_value::<native_overlay::cover::Element>(element.clone()).unwrap();
}

#[test]
fn frame_effects_round_trip_on_sticker_tracks_without_touching_clips_audio_or_roles() {
    let mut c = example();
    c.timeline.graphic_template = Some("story".into());
    let before = c.timeline.clone();
    let ids = apply(
        &mut c,
        json!([
            {"op":"add","from_frame":30,"duration_frames":60,
             "item":{"kind":"spotlight","position":{"x":780,"y":400}}},
            {"op":"add","from_frame":54,"duration_frames":12,
             "item":{"kind":"transition","preset":"fade-to-black"}}
        ]),
    )
    .unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    assert_eq!(
        graphics::resolve(&mut c.timeline, &ids, true, c.fps).unwrap(),
        0
    );
    assert_eq!(c.timeline.duration(), before.duration());
    assert_eq!(c.timeline.clips, before.clips);
    assert_eq!(c.timeline.audio_tracks, before.audio_tracks);
    let view = c.view(0, 100, None);
    let items = &view["items"];
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(items[i]["id"], *id);
        assert_eq!(items[i]["kind"], "sticker");
        assert!(items[i].get("animation").is_none());
        assert!(items[i].get("graphic_role").is_none());
    }
    assert_eq!(items[0]["element"]["src"], "effect:spotlight");
    assert_eq!(
        items[0]["element"]["effect"],
        json!({"width":480.0,"height":300.0,"opacity":0.6})
    );
    assert_eq!(items[1]["element"]["src"], "effect:fade-to-black");
    assert_eq!(items[1]["from_frame"], 54);
    assert_eq!(items[1]["duration_frames"], 12);
    apply(
        &mut c,
        json!([
            {"op":"update","id":ids[0],"item":{"kind":"spotlight","width":240,"opacity":0.75}},
            {"op":"update","id":ids[1],"item":{"kind":"transition","preset":"flash"}}
        ]),
    )
    .unwrap();
    let view = c.view(0, 100, None);
    assert_eq!(view["items"][0]["element"]["x"], 780.0);
    assert_eq!(
        view["items"][0]["element"]["effect"],
        json!({"width":240.0,"height":300.0,"opacity":0.75})
    );
    assert_eq!(view["items"][1]["element"]["src"], "effect:flash");
    for (item, error) in [
        (
            json!({"kind":"sticker","animation":"rise"}),
            "Update this built-in layer as backdrop, spotlight or transition, not sticker",
        ),
        (
            json!({"kind":"transition","preset":"flash"}),
            "Overlay kind does not match the existing item",
        ),
    ] {
        assert_eq!(
            apply(&mut c, json!([{"op":"update","id":ids[0],"item":item}])).unwrap_err(),
            format!("edits[0]: {error}")
        );
    }
    apply(
        &mut c,
        json!([{"op":"remove","id":ids[0]},{"op":"remove","id":ids[1]}]),
    )
    .unwrap();
    assert_eq!(c.timeline.to_json(), before.to_json());
}

#[test]
fn frame_effects_reject_unknown_sources_invalid_geometry_and_extended_tails() {
    let mask = json!({"kind":"spotlight","position":{"x":0,"y":1080}});
    for (field, value) in [
        ("width", json!(0)),
        ("height", json!(1081)),
        ("opacity", json!(1.1)),
        ("position", json!({"x":1})),
        ("position", json!({"x":1921,"y":0})),
        ("position", json!({"x":60,"y":0,"rotation":20})),
        ("src", json!("path.png")),
        ("svg", json!("<svg/>")),
        ("animation", json!("rise")),
    ] {
        let mut item = mask.clone();
        item[field] = value;
        assert!(apply(
            &mut example(),
            json!([{"op":"add","from_frame":0,"duration_frames":15,"item":item}])
        )
        .is_err());
    }
    for item in [
        json!({"kind":"transition"}),
        json!({"kind":"spotlight"}),
        json!({"kind":"transition","preset":"custom"}),
        json!({"kind":"transition","preset":"flash","audio_id":3}),
    ] {
        assert!(apply(
            &mut example(),
            json!([{"op":"add","from_frame":0,"duration_frames":15,"item":item}])
        )
        .is_err());
    }
    let flash = json!({"kind":"transition","preset":"flash"});
    for item in [mask, flash.clone()] {
        assert!(apply(
            &mut example(),
            json!([{"op":"add","from_frame":170,"duration_frames":11,"item":item}])
        )
        .is_err());
    }
    let mut c = example();
    c.fps = 10.;
    assert!(apply(
        &mut c,
        json!([{"op":"add","from_frame":10,"duration_frames":2,"item":flash}])
    )
    .is_err());
}

#[test]
fn subtitle_emphasis_round_trips_separately_from_text_and_timing() {
    let mut c = example();
    let highlight = json!({"phrase":"逆转","color":"#fAc123"});
    let ids = apply(
        &mut c,
        json!([{
            "op":"add","from_frame":15,"duration_frames":30,
            "item":{"kind":"subtitle","text":"惊天逆转！","emphasis":highlight}
        }]),
    )
    .unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let saved = &c.view(0, 100, None)["items"][0];
    assert_eq!(saved["emphasis"], highlight);
    assert_eq!(saved["text"], "惊天逆转！");
    assert_eq!(saved["from_frame"], 15);
    assert_eq!(saved["duration_frames"], 30);
    let update = |item: Value| json!([{"op":"update","id":ids[0],"item":item}]);
    apply(&mut c, update(json!({"kind":"subtitle","text":"逆转了！"}))).unwrap();
    assert_eq!(c.view(0, 100, None)["items"][0]["emphasis"], highlight);
    apply(&mut c, update(json!({"kind":"subtitle","emphasis":null}))).unwrap();
    assert!(c.view(0, 100, None)["items"][0].get("emphasis").is_none());
    apply(
        &mut c,
        update(json!({"kind":"subtitle","emphasis":highlight})),
    )
    .unwrap();
    assert_eq!(c.view(0, 100, None)["items"][0]["emphasis"], highlight);
    apply(&mut c, update(json!({"kind":"subtitle","text":"胜负已定"}))).unwrap();
    assert!(c.timeline.subtitles[0].emphasis.is_none());
}

#[test]
fn subtitle_emphasis_requires_one_literal_match_and_strict_rgb() {
    for invalid in [
        json!({"phrase":"red","color":"#123456"}), // attribute, not dialogue
        json!({"phrase":"x","color":"#123456"}),
        json!({"phrase":" ","color":"#123456"}),
        json!({"phrase":"X\nY","color":"#123456"}),
        json!({"phrase":"X","color":"#abc"}),
        json!({"phrase":"X","color":"#12zz56"}),
        json!({"phrase":"X","color":"#123456}\nDialogue: 0,"}),
        json!({"phrase":"X","color":"#123456","start":1}),
        json!({"phrase":"X"}),
        json!(["X", "#123456"]),
    ] {
        let mut c = example();
        let edits = json!([{
            "op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"subtitle","text":"<font color=red>X\nY Z</font>","emphasis":invalid}
        }]);
        assert!(apply(&mut c, edits).is_err(), "{invalid}");
    }
}

#[test]
fn callouts_round_trip_as_one_editable_sticker_without_changing_the_picture() {
    for preset in CALLOUTS.iter() {
        let mut c = example();
        let before = c.view(0, 100, None);
        let item = json!({"kind":"callout","preset":preset,"position":{"x":1240,"y":365}});
        let ids = apply(
            &mut c,
            json!([{"op":"add","from_frame":75,"duration_frames":30,"item":item}]),
        )
        .unwrap();
        c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
        let view = c.view(0, 100, None);
        assert_eq!(view["clips"], before["clips"]);
        assert_eq!(view["items"].as_array().unwrap().len(), 1);
        let saved = &view["items"][0];
        assert_eq!(saved["kind"], "sticker");
        assert_eq!(saved["id"], ids[0]);
        assert_eq!(saved["from_frame"], 75);
        assert_eq!(saved["duration_frames"], 30);
        assert_eq!(saved["animation"], "pop");
        assert!(saved.get("preset").is_none());
        assert!(BUILTINS.contains(&format!("callout-{preset}")));
        serde_json::from_value::<native_overlay::cover::Element>(saved["element"].clone()).unwrap();
        assert_eq!(
            saved["element"],
            json!({
                "id":1,"kind":"sticker","src":format!("builtin:callout-{preset}"),
                "x":1240.0,"y":365.0,"rotation":0,"size":280,"flip":false,"aspect":1.0
            })
        );

        assert!(
            apply(&mut c, json!([{"op":"update","id":ids[0],"item":item}]))
                .unwrap_err()
                .contains("add-only")
        );
        apply(
            &mut c,
            json!([{"op":"update","id":ids[0],
                "item":{"kind":"sticker","position":{"rotation":-90},"animation":"none","size":360}
            }]),
        )
        .unwrap();
        let updated = &c.view(0, 100, None)["items"][0];
        assert_eq!(updated["element"]["src"], saved["element"]["src"]);
        assert_eq!(updated["element"]["rotation"], -90.0);
        assert_eq!(updated["element"]["size"], 360);
        assert!(updated.get("animation").is_none());
        apply(&mut c, json!([{"op":"remove","id":ids[0]}])).unwrap();
        assert!(c.timeline.tracks.is_empty());
    }
}

#[test]
fn callout_can_point_from_the_other_side_on_a_dialogue_beat() {
    let mut c = example();
    let clip = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&clip, vec![(2., 3., "A".into())]);
    let cue = c.timeline.subtitles[0].id.clone();
    apply(
        &mut c,
        json!([{
            "op":"add","from_subtitle":{"id":cue,"edge":"end"},"duration_frames":20,
            "item":{"kind":"callout","preset":"arrow","animation":"rise","size":160,
                "flip":true,"position":{"x":1200,"y":480,"rotation":45}}
        }]),
    )
    .unwrap();
    let item = &c.view(0, 100, None)["items"][0];
    assert_eq!(item["from_frame"], 30);
    assert_eq!(item["animation"], "rise");
    assert_eq!(item["element"]["rotation"], 45.0);
    assert_eq!(item["element"]["flip"], true);
    assert_eq!(item["element"]["size"], 160);
}

#[test]
fn callouts_reject_incomplete_targets_unknown_art_and_out_of_bounds_values() {
    let base = json!({"kind":"callout","preset":"circle","position":{"x":960,"y":540}});
    for invalid in [
        json!({"position":{"y":50}}),
        json!({"position":{"x":0,"y":1081}}),
        json!({"position":{"x":-1,"y":0}}),
        json!({"position":{"x":0,"y":1,"rotation":181}}),
        json!({"preset":"../1f600"}),
        json!({"preset":"builtin:1f600"}),
        json!({"sticker_id":"custom:image.png"}),
        json!({"svg":"<svg/>"}),
        json!({"path":"M0 0"}),
        json!({"animation":"flash"}),
        json!({"size":159}),
        json!({"size":1601}),
    ] {
        let mut item = base.clone();
        item.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let edit = json!({"op":"add","from_frame":0,"duration_frames":30,"item":item});
        assert!(apply(&mut example(), json!([edit])).is_err(), "{invalid}");
    }
}

#[test]
fn artwork_animation_round_trips_keeps_and_clears_without_touching_the_png() {
    for item in [
        json!({"kind":"text","text":"Wow","animation":"pop"}),
        json!({"kind":"sticker","sticker_id":"1f600","animation":"rise"}),
    ] {
        let mut c = example();
        let ids = apply(
            &mut c,
            json!([{"op":"add","from_frame":3,"duration_frames":30,"item":item}]),
        )
        .unwrap();
        c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
        let saved = json!(c.timeline.tracks[0].items[0]);
        assert_eq!(saved["animation"], item["animation"]);
        assert!(saved["element"].get("animation").is_none());
        let mut update = json!({"op":"update","id":ids[0],"item":{"kind":item["kind"]}});
        apply(&mut c, json!([update])).unwrap();
        assert_eq!(json!(c.timeline.tracks[0].items[0]), saved);
        update["item"]["animation"] = json!("none");
        apply(&mut c, json!([update])).unwrap();
        let cleared = json!(c.timeline.tracks[0].items[0]);
        assert!(cleared.get("animation").is_none());
        assert_eq!(cleared["element"], saved["element"]);
        update["item"]["animation"] = json!("spin");
        assert!(apply(&mut c, json!([update])).is_err());
    }
}

#[test]
fn keyframes_edit_text_stickers_and_callouts_without_changing_the_raster() {
    for mut item in [
        json!({"kind":"text","text":"Wow","animation":"rise"}),
        json!({"kind":"sticker","sticker_id":"1f600"}),
        json!({"kind":"callout","preset":"arrow","position":{"x":800,"y":400}}),
    ] {
        let mut c = example();
        item["keyframes"] = json!([
            {"frame":0,"dx":-180,"opacity":0,"easing":"ease"},
            {"frame":12,"scale":1.5},{"frame":29,"dy":120}
        ]);
        let ids = apply(
            &mut c,
            json!([
                {"op":"add","from_frame":3,"duration_frames":30,"item":item}
            ]),
        )
        .unwrap();
        c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
        let saved = json!(c.timeline.tracks[0].items[0]);
        assert!(saved.get("animation").is_none());
        assert!(saved["element"].get("keyframes").is_none());
        assert_eq!(saved["keyframes"][0]["dx"], -180.);
        assert_eq!(saved["keyframes"][0]["opacity"], 0.);
        assert_eq!(saved["keyframes"][0]["easing"], "ease");
        let mut update = json!({"op":"update","id":ids[0],"item":{"kind":saved["kind"]}});
        apply(&mut c, json!([update])).unwrap();
        assert_eq!(saved, json!(c.timeline.tracks[0].items[0]));
        update["item"]["keyframes"] = json!([{"frame":1},{"frame":2,"dx":12}]);
        apply(&mut c, json!([update])).unwrap();
        assert_eq!(c.timeline.tracks[0].items[0].keyframes[1].dx, 12.);
        update["item"]["keyframes"] = json!([]);
        apply(&mut c, json!([update])).unwrap();
        let cleared = json!(c.timeline.tracks[0].items[0]);
        assert!(cleared.get("keyframes").is_none());
        assert_eq!(cleared["element"], saved["element"]);
        update["item"]["keyframes"] = item["keyframes"].clone();
        apply(&mut c, json!([update])).unwrap();
        update["item"] = json!({"kind":saved["kind"],"animation":"pop"});
        apply(&mut c, json!([update])).unwrap();
        let preset = json!(c.timeline.tracks[0].items[0]);
        assert_eq!(preset["animation"], "pop");
        assert!(preset.get("keyframes").is_none());
    }
}

#[test]
fn retiming_artwork_trims_the_moving_edge_or_moves_the_visible_curve() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","text":"Hi","keyframes":[{"frame":0},{"frame":20,"dx":200}]}
        }]),
    )
    .unwrap();
    for (from, length, first, last, dx) in [
        (6, 24, 60., 14, 200.), // head trimmed, end unchanged
        (6, 10, 60., 9, 150.),  // tail trimmed
        (40, 10, 60., 9, 150.), // move
    ] {
        apply(
            &mut c,
            json!([{"op":"update","id":ids[0],"from_frame":from,
            "duration_frames":length,"item":{"kind":"text"}}]),
        )
        .unwrap();
        let keys = &c.timeline.tracks[0].items[0].keyframes;
        assert_eq!((keys[0].frame, keys[0].dx), (0, first));
        assert_eq!((keys[1].frame, keys[1].dx), (last, dx));
    }
}

#[test]
fn eased_artwork_keeps_every_pose_through_repeated_trims_and_reopen() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","text":"Hi","keyframes":[
                {"frame":0,"easing":"ease","opacity":0,"scale":0.5},
                {"frame":20,"dx":100,"dy":-80,"scale":1.5}
            ]}
        }]),
    )
    .unwrap();
    let original = c.timeline.tracks[0].items[0].clone();
    assert!(json!(original)["keyframes"][0].get("ease_range").is_none());
    for (start, end) in [(5, 30), (5, 17), (8, 17)] {
        apply(
            &mut c,
            json!([{"op":"update","id":ids[0],"from_frame":start,
                "duration_frames":end-start,"item":{"kind":"text"}
            }]),
        )
        .unwrap();
        c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
        let item = &c.timeline.tracks[0].items[0];
        for frame in start..end {
            let pose = item.artwork_pose(start as f64 / c.fps, end as f64 / c.fps, frame, c.fps);
            let expected = original.artwork_pose(0., 1., frame, c.fps);
            for (actual, want) in [
                (pose.dx, expected.dx),
                (pose.dy, expected.dy),
                (pose.scale, expected.scale),
                (pose.opacity, expected.opacity),
            ] {
                assert!(
                    (actual - want).abs() < 1e-9,
                    "frame {frame}: {actual} != {want}"
                );
            }
            if frame == 10 {
                assert!((pose.dx - 50.).abs() < 1e-9);
            }
        }
    }
}

#[test]
fn artwork_trim_exactly_on_keyframes_does_not_duplicate_the_edges() {
    let mut c = example();
    apply(&mut c,json!([{"op":"add","from_frame":0,"duration_frames":30,
        "item":{"kind":"text","text":"Hi","keyframes":[{"frame":0},{"frame":8},{"frame":18},{"frame":26}]}
    }])).unwrap();
    let overlay = &mut c.timeline.tracks[0].items[0];
    overlay.duration = 11. / c.fps;
    overlay.trim_keyframes(8, c.fps).unwrap();
    assert_eq!(
        overlay
            .keyframes
            .iter()
            .map(|k| k.frame)
            .collect::<Vec<_>>(),
        [0, 10]
    );
}

#[test]
fn keyframes_are_strictly_bounded_and_reject_unknown_fields_and_null() {
    for keys in [
        Value::Null,
        json!([{"frame":0}]),
        json!([{"frame":0},{"frame":0}]),
        json!([{"frame":2},{"frame":1}]),
        json!([{"frame":-1},{"frame":1}]),
        json!([{"frame":0.5},{"frame":1}]),
        json!([{"frame":0},{"frame":30}]),
        json!([{"frame":0},{"frame":1,"dx":-1921}]),
        json!([{"frame":0},{"frame":1,"dy":1081}]),
        json!([{"frame":0},{"frame":1,"opacity":-0.1}]),
        json!([{"frame":0},{"frame":1,"scale":2.1}]),
        json!([{"frame":0},{"frame":1,"scale":0}]),
        json!([{"frame":0},{"frame":1,"easing":"bounce"}]),
        json!([{"frame":0,"ease_range":[0.1,0.5]},{"frame":1}]),
        json!([{"frame":0,"easing":"ease","ease_range":[0.5,0.5]},{"frame":1}]),
        json!([{"frame":0,"easing":"ease","ease_range":[0.7,0.5]},{"frame":1}]),
        json!([{"frame":0,"easing":"ease","ease_range":[0.1,1.1]},{"frame":1}]),
        json!([{"frame":0},{"frame":1,"easing":"ease","ease_range":[0.,0.5]}]),
        json!([{"frame":0},{"frame":1,"rotate":10}]),
        Value::Array((0..9).map(|i| json!({"frame":i})).collect()),
    ] {
        let edit = json!({"op":"add","from_frame":0,"duration_frames":30,
            "item":{"kind":"text","text":"Hi","keyframes":keys}});
        assert!(apply(&mut example(), json!([edit])).is_err(), "{keys}");
    }
    let mut c = example();
    let keys: Vec<_> = (0..8).map(|i| json!({"frame":i})).collect();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":8,
        "item":{"kind":"text","text":"Hi","keyframes":keys}}]),
    )
    .unwrap();
    assert!(apply(
        &mut c,
        json!([{"op":"update","id":ids[0],"item":{"kind":"text",
        "keyframes":[{"frame":0},{"frame":8}]}}])
    )
    .is_err());
}

#[test]
fn punch_in_uses_the_playing_source_without_echo_or_crossing_a_cut() {
    let mut c = example();
    let zoom = json!({"op":"add","from_frame":75,"duration_frames":30,
        "item":{"kind":"zoom","scale":1.5,"focus_x":1.0}});
    apply(&mut c, json!([zoom])).unwrap();
    let p = &c.timeline.placed_overlays()[0];
    let v = p.overlay.video().unwrap();
    assert_eq!(p.start, 2.5);
    assert_eq!(v.source_start, 1.5);
    assert_eq!(v.material_id, 2);
    assert_eq!(v.volume, 0.0);
    assert!(v.motion.is_none());
    assert!(json!(v).get("motion").is_none());
    assert_eq!(
        (v.element.width, v.element.x, v.element.y),
        (2880., 480., 540.)
    );
    assert!(apply(&mut c, json!([zoom])).is_err());
    let mut crossing = zoom;
    crossing["from_frame"] = json!(45);
    assert!(apply(&mut example(), json!([crossing])).is_err());
}

#[test]
fn animated_zoom_keeps_one_editable_video_and_a_fixed_off_center_focus() {
    let mut c = example();
    let zoom = json!({"op":"add","from_frame":75,"duration_frames":15,
        "item":{"kind":"zoom","scale":1.5,"focus_x":0.75,"focus_y":0.25,
                "ease_in_frames":8,"ease_out_frames":4}});
    apply(&mut c, json!([zoom])).unwrap();
    let saved = Timeline::parse(&c.timeline.to_json()).unwrap();
    let placed = saved.placed_overlays();
    assert_eq!(placed.len(), 1);
    let p = &placed[0];
    let v = p.overlay.video().unwrap();
    assert_eq!((v.material_id, v.source_start, v.volume), (2, 1.5, 0.));
    let motion = v.motion.unwrap();
    let at = |frame| motion.placement(&v.element, p.start, p.end, frame, c.fps);
    assert_eq!(
        [75, 77, 79, 83, 85, 87, 89].map(|frame| at(frame).width),
        [1920., 2070., 2400., 2880., 2880., 2400., 1920.]
    );
    for frame in 75..90 {
        let e = at(frame);
        assert_eq!(e.x + e.width * 0.25, 1440.);
        assert_eq!(e.y - e.width * 0.25 * 9. / 16., 270.);
    }
}

#[test]
fn zoom_motion_anchors_to_the_fitted_picture_even_with_pillarboxing() {
    let mut c = example();
    c.sources.materials.get_mut(&2).unwrap().dimensions = (1440, 1080);
    let zoom = json!({"op":"add","from_frame":75,"duration_frames":15,
        "item":{"kind":"zoom","scale":1.5,"focus_x":1,"ease_in_frames":8}});
    apply(&mut c, json!([zoom])).unwrap();
    let v = c.timeline.tracks[0].items[0].video().unwrap();
    assert_eq!(v.motion.unwrap().from_width, 1440.);
    assert_eq!(v.element.x + v.element.width / 2., 1680.);
}

#[test]
fn zoom_eases_are_unsigned_and_leave_a_peak_frame() {
    for (in_frames, out_frames, valid) in [
        (0_i64, 0, true),
        (0, 14, true),
        (7, 7, true),
        (8, 7, false),
        (-1, 0, false),
        (i64::from(u32::MAX), 1, false),
    ] {
        let mut c = example();
        let zoom = json!({"op":"add","from_frame":75,"duration_frames":15,
            "item":{"kind":"zoom","scale":1.5,"ease_in_frames":in_frames,"ease_out_frames":out_frames}});
        assert_eq!(apply(&mut c, json!([zoom])).is_ok(), valid);
        if valid {
            let v = c.timeline.tracks[0].items[0].video().unwrap();
            assert_eq!(v.motion.is_some(), in_frames + out_frames > 0);
        }
    }
}

#[test]
fn bookend_titles_do_not_hide_an_unedited_middle_and_plain_splits_are_not_cuts() {
    let mut c = example();
    c.fps = 60.0;
    c.timeline = Timeline::from_materials(&[(1, 73.667)]);
    c.sources.materials.get_mut(&1).unwrap().duration = 74.0;
    apply(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":150,"item":{"kind":"text","text":"开头"}},
        {"op":"add","from_frame":4220,"duration_frames":170,"item":{"kind":"text","text":"收尾"}}
    ])).unwrap();
    let checks = &c.quality_checks()["editorial"];
    assert_eq!(checks["cuts"], 0);
    assert_eq!(checks["interior_graphics"], 0);
    assert_eq!(checks["longest_plain_from_frame"], 150);
    assert_eq!(checks["longest_plain_seconds"], 67.83);
    assert_eq!(checks["review_pacing"], true);

    c.timeline = Timeline::from_materials(&[(1, 10.0), (1, 20.0)]);
    c.timeline.clips[1].start = 10.0;
    assert_eq!(c.quality_checks()["editorial"]["cuts"], 0);
    c.timeline.clips[1].start = 12.0;
    let checks = &c.quality_checks()["editorial"];
    assert_eq!(checks["cuts"], 1);
    assert_eq!(checks["review_pacing"], false);
}

#[test]
fn cut_dialogue_reads_visible_lines_in_edit_order_even_outside_the_page() {
    let mut c = example();
    c.timeline = serde_json::from_value(json!({
        "clips":[
            {"id":"later","material_id":2,"start":3,"end":5},
            {"id":"earlier","material_id":2,"start":0,"end":1},
            {"id":"split","material_id":2,"start":1,"end":2},
            {"id":"silent","material_id":1,"start":0,"end":1},
            {"id":"other","material_id":2,"start":2,"end":3}
        ],
        "subtitles":[
            {"id":"hidden","clip_id":"later","start":5,"end":6,"text":"已裁掉"},
            {"id":"b","clip_id":"earlier","start":0,"end":1,"text":"先试试跳过去"},
            {"id":"c","clip_id":"split","start":1,"end":2,"text":"没跳过去"},
            {"id":"a","clip_id":"later","start":4,"end":5,"text":"怎么过来的？"}
        ]
    }))
    .unwrap();
    let view = c.view(0, 1, None);
    let checks = &view["quality_checks"]["editorial"];
    let joins = checks["cut_dialogue"].as_array().unwrap();
    assert_eq!(joins.len(), 3);
    assert_eq!(joins[0]["frame"], 60);
    assert_eq!(joins[0]["before"]["text"], "怎么过来的？");
    assert_eq!(joins[0]["after"]["text"], "先试试跳过去");
    assert_eq!(joins[1]["before"]["id"], "c");
    assert!(joins[1]["after"].is_null() && joins[2]["before"].is_null());
}

#[test]
fn review_counts_only_visible_caption_time_and_flags_sustained_zoom() {
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(1, 5.)]);
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![
            (3., 6., "end".into()),
            (1., 2., "first".into()),
            (1.5, 2.5, "overlap".into()),
        ],
    );
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":150,
        "item":{"kind":"zoom","scale":1.06}}]),
    )
    .unwrap();
    let checks = c.quality_checks();
    assert_eq!(checks["captioned_seconds"], 3.5);
    assert_eq!(checks["editorial"]["long_punch_ins"][0]["id"], ids[0]);
    c.timeline.tracks[0].items[0].duration = 4.;
    let checks = c.quality_checks();
    assert_eq!(checks["zoom_crop_count"], 1);
    assert_eq!(checks["editorial"]["long_punch_ins"], json!([]));
}

#[test]
fn packaging_does_not_improve_dialogue_coverage_or_break_up_a_long_take() {
    let mut c = example();
    c.timeline = Timeline::from_materials(&[(2, 21.5), (1, 26.), (2, 8.)]);
    for media in c.sources.materials.values_mut() {
        media.duration = 30.;
    }
    let id = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&id, vec![(0., 20., "开场".into())]);
    let before = c.quality_checks();
    let edits = (0..11)
        .map(|i| {
            json!({"op":"add","from_frame":i*150,"duration_frames":60,
        "item":{"kind":"text","text":"咋这样".repeat(13),"font_size":32}})
        })
        .collect();
    apply(&mut c, Value::Array(edits)).unwrap();
    let after = c.quality_checks();
    assert_eq!(after["editorial"]["longest_shot_seconds"], 26.);
    assert_eq!(after["editorial"]["longest_shot_from_frame"], 645);
    assert_eq!(after["editorial"]["review_pacing"], true);
    assert_eq!(after["editorial"]["hard_to_read_count"], 11);
    assert!(
        after["editorial"]["longest_plain_seconds"]
            .as_f64()
            .unwrap()
            < 7.
    );
    assert_eq!(after["clips_without_cues"], before["clips_without_cues"]);
    assert_eq!(after["longest_uncaptioned_seconds"], 35.5);
}

#[test]
fn quality_checks_review_all_cues_and_report_only_auditable_facts() {
    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.subtitles = [(0.1, 1.0), (1.5, 2.5), (2.6, 3.0), (3.1, 4.5)]
        .into_iter()
        .enumerate()
        .map(|(i, (start, end))| crate::project::TimelineSubtitle {
            id: format!("s{i}"),
            clip_id: id.clone(),
            start,
            end,
            text: "字幕".into(),
            emphasis: None,
            local_asr: None,
        })
        .collect();
    let view = c.view(0, 1, None);
    let checks = &view["quality_checks"];
    assert_eq!(checks["visible_subtitles"], 3);
    assert_eq!(checks["truncated_subtitles"], 2);
    assert_eq!(checks["truncated_cue_examples"], json!(["s1", "s3"]));
    assert_eq!(checks["clips_without_original_sound"], json!([id]));
    assert_eq!(checks["frames_past_main_video"], 0);
}

#[test]
fn truncation_requires_a_whole_lost_project_frame_on_either_edge() {
    for fps in [24., 30000. / 1001., 60., 120.] {
        let mut c = example();
        c.fps = fps;
        let id = c.timeline.clips[0].id.clone();
        c.timeline.set_clip_subtitles(
            &id,
            vec![
                (2. - 1. / 300., 2.5, "入点差 3.3 ms".into()),
                (2.5, 4. + 1. / 300., "出点差 3.3 ms".into()),
                (2. - 0.95 / fps, 4. + 0.95 / fps, "不足一帧".into()),
                (2. - 1. / fps, 3., "缺首帧".into()),
                (3., 4. + 1.1 / fps, "缺尾帧".into()),
            ],
        );
        let checks = c.quality_checks();
        assert_eq!(checks["visible_subtitles"], 5);
        assert_eq!(checks["truncated_subtitles"], 2, "fps={fps}");
        assert_eq!(
            checks["truncated_cue_examples"],
            json!([c.timeline.subtitles[3].id, c.timeline.subtitles[4].id])
        );
    }
}

#[test]
fn assistant_trims_protect_each_new_edge_not_existing_damage_or_whole_lines() {
    // The first clip currently plays source seconds [2,4) at 30 fps.
    for (from, to, ok) in [
        (60, 120, true),  // reorder and volume only
        (57, 120, true),  // recover more of an already clipped line
        (61, 120, false), // further shorten that line
        (60, 69, false),  // cut its other edge
        (45, 120, false), // partly reveal a hidden line
        (75, 105, true),  // keep exactly one line
        (75, 90, false),  // cut its tail
        (90, 120, false), // cut its head
        (105, 120, true), // drop all dialogue, leaving only blank text
    ] {
        let mut c = example();
        let id = c.timeline.clips[0].id.clone();
        c.timeline.set_clip_subtitles(
            &id,
            vec![
                (1., 1.6, "hidden".into()),
                (1.8, 2.5, "already clipped".into()),
                (2.5, 3.5, "whole".into()),
                (3.4, 4.2, "  ".into()),
            ],
        );
        let edits = serde_json::from_value(json!([{
            "op":"update", "id":id, "duration_frames":to-from,
            "item":{"kind":"clip","index":1,"volume":0.5,"source_start_frame":from}
        }]))
        .unwrap();
        let result = changes::apply(&mut c.timeline, c.fps, &c.sources, edits, true);
        assert_eq!(result.is_ok(), ok, "{from}..{to}: {result:?}");
    }
}

#[test]
fn local_draft_count_covers_all_pages_and_ignores_hidden_cues() {
    use crate::project::LocalAsr;

    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![
            (2., 3., "编辑原文".into()),
            (3., 4., "本地草稿".into()),
            (4., 5., "隐藏".into()),
        ],
    );
    c.timeline.subtitles[2].local_asr = Some(LocalAsr::TokenFiltered);
    assert_eq!(c.quality_checks()["local_asr_cues"], 0);
    c.timeline.subtitles[1].local_asr = Some(LocalAsr::Unscored);
    let view = c.view(0, 1, None);
    assert_eq!(view["quality_checks"]["local_asr_cues"], 1);
}

#[test]
fn editing_draft_words_or_timing_protects_the_line_from_srt_replacement() {
    use crate::project::LocalAsr;

    let mut c = example();
    let clip = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &clip,
        vec![(2., 3., "first".into()), (3., 4., "second".into())],
    );
    for cue in &mut c.timeline.subtitles {
        cue.local_asr = Some(LocalAsr::Unscored);
    }
    let first = c.timeline.subtitles[0].id.clone();
    let second = c.timeline.subtitles[1].id.clone();
    apply(&mut c, json!([
        {"op":"update","id":first,"item":{"kind":"subtitle","text":"first"}},
        {"op":"update","id":second,"from_frame":30,"duration_frames":30,"item":{"kind":"subtitle"}}
    ])).unwrap();
    assert_eq!(c.quality_checks()["local_asr_cues"], 2);
    apply(&mut c, json!([
        {"op":"update","id":first,"item":{"kind":"subtitle","text":"corrected"}},
        {"op":"update","id":second,"from_frame":30,"duration_frames":15,"item":{"kind":"subtitle"}}
    ])).unwrap();
    assert!(c
        .timeline
        .subtitles
        .iter()
        .all(|cue| cue.local_asr.is_none()));
}

#[test]
fn audio_ducking_is_editable_and_omission_preserves_the_saved_value() {
    let mut c = example();
    let ids = apply(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":30,"item":{"kind":"audio","audio_id":3,"duck_db":12.5}},
        {"op":"add","from_frame":30,"duration_frames":30,"item":{"kind":"audio","material_id":2}}
    ])).unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let view = c.view(0, 10, None);
    assert_eq!(view["items"][0]["duck_db"], 12.5);
    assert_eq!(view["items"][1]["duck_db"], 0.0);
    apply(
        &mut c,
        json!([
            {"op":"update","id":ids[0],"item":{"kind":"audio","volume":0.3}},
            {"op":"update","id":ids[1],"item":{"kind":"audio","duck_db":24}}
        ]),
    )
    .unwrap();
    assert_eq!(c.timeline.audio_tracks[0].items[0].duck_db, 12.5);
    assert_eq!(c.timeline.audio_tracks[0].items[1].duck_db, 24.0);
    apply(
        &mut c,
        json!([
            {"op":"update","id":ids[0],"item":{"kind":"audio","duck_db":0}}
        ]),
    )
    .unwrap();
    assert_eq!(c.view(0, 10, None)["items"][0]["duck_db"], 0.0);
    assert!(apply(
        &mut c,
        json!([
            {"op":"update","id":ids[0],"item":{"kind":"audio","duck_db":null}}
        ])
    )
    .is_err());
    for db in [-1.0, 0.5, 24.1] {
        assert!(apply(
            &mut c,
            json!([
                {"op":"update","id":ids[0],"item":{"kind":"audio","duck_db":db}}
            ])
        )
        .unwrap_err()
        .contains("duck_db"));
    }
}

#[test]
fn sequences_use_project_frames_and_persist_editor_elements_and_sources() {
    let mut c = example();
    let ids = apply(&mut c, json!([
        {"op":"add","from_frame":45,"duration_frames":60,"item":{"kind":"text","text":"你好","style":"yellow","position":{"y":100}}},
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"sticker","sticker_id":"1f600"}},
        {"op":"add","from_frame":60,"duration_frames":60,"item":{"kind":"video","material_id":1,"source_start_frame":30,"opacity":0.7,"volume":0}},
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"subtitle","text":"切换"}},
        {"op":"add","from_frame":150,"duration_frames":60,"item":{"kind":"audio","audio_id":3,"volume":0.5,"fade_in_frames":15,"fade_out_frames":30}},
        {"op":"add","from_frame":120,"duration_frames":30,"item":{"kind":"audio","material_id":2}}
    ])).unwrap();
    assert_eq!(Timeline::parse(&c.timeline.to_json()).unwrap(), c.timeline);
    let view = c.view(0, 100, None);
    assert_eq!(view["duration_frames"], 210);
    assert_eq!(view["main_duration_frames"], 180);
    assert_eq!(view["items"][0]["id"], ids[2]); // video below lettering
    assert_eq!(view["items"][0]["source_start_frame"], 30);
    assert_eq!(view["items"][1]["start"], 3.5);
    assert_eq!(view["items"][1]["element"]["fill"], "#FFE14D");
    assert_eq!(view["items"][2]["element"]["src"], "builtin:1f600");
    assert_ne!(
        view["items"][1]["element"]["id"],
        view["items"][2]["element"]["id"]
    );
    for index in [1, 2] {
        let element = &view["items"][index]["element"];
        serde_json::from_value::<native_overlay::cover::Element>(element.clone()).unwrap();
    }
    let cue = &c.timeline.subtitles[0];
    assert_eq!(cue.clip_id, c.timeline.clips[1].id);
    assert_eq!((cue.start, cue.end), (1.0, 2.0));
    let audio = &c.timeline.audio_tracks[0].items[0];
    assert_eq!(
        (audio.fade_in, audio.fade_out, audio.volume),
        (0.5, 1.0, 0.5)
    );
    assert_eq!(c.timeline.audio_tracks.len(), 1);
    assert_eq!(c.view(5, 1, None)["items"][0]["id"], ids[3]);

    let before = c.timeline.clone();
    apply(&mut c, json!([
        {"op":"update","id":ids[0],"item":{"kind":"text","text":"改字"}},
        {"op":"remove","id":ids[1]},
        {"op":"update","id":ids[3],"from_frame":0,"duration_frames":30,"item":{"kind":"subtitle"}},
        {"op":"update","id":ids[4],"item":{"kind":"audio","volume":1.5}}
    ])).unwrap();
    assert_eq!(c.timeline.clips, before.clips);
    assert_eq!(c.timeline.subtitle_style, before.subtitle_style);
    assert_eq!(c.timeline.tracks[0], before.tracks[0]);
    assert_eq!(c.timeline.tracks.len(), 2);
    assert_eq!(c.timeline.subtitles[0].clip_id, c.timeline.clips[0].id);
    let element = &c.view(0, 10, None)["items"][1]["element"];
    assert_eq!(element["content"], "改字");
    assert_eq!(element["y"], 100.0);
    assert_eq!(element["fill"], "#FFE14D");
    assert_eq!(c.timeline.audio_tracks[0].items[0].fade_out, 1.0);
}

#[test]
fn clip_changes_move_anchors_and_retime_without_touching_hidden_cues() {
    let mut c = example();
    let id = c.timeline.clips[0].id.clone();
    c.timeline.set_clip_subtitles(
        &id,
        vec![(2.0, 2.5, "hidden".into()), (3.0, 4.0, "visible".into())],
    );
    let before = c.timeline.subtitles.clone();
    apply(&mut c, json!([
        {"op":"update","id":id,"duration_frames":30,"item":{"kind":"clip","index":1,"source_start_frame":90,"volume":0.25}},
        {"op":"add","from_frame":120,"duration_frames":30,"item":{"kind":"text","text":"final clip"}}
    ])).unwrap();
    let view = c.view(0, 20, None);
    assert_eq!(view["clips"][1]["from_frame"], 120);
    assert_eq!(view["clips"][1]["volume"], 0.25);
    assert_eq!(view["items"][0]["clip_id"], id);
    assert_eq!(view["items"][1]["hidden"], true);
    assert_eq!(view["items"][2]["from_frame"], 120);
    assert_eq!(c.timeline.subtitles, before);
}

#[test]
fn dialogue_beats_follow_the_edited_track_and_use_visible_edges() {
    let mut c = example();
    let clip = c.timeline.clips[1].id.clone();
    c.timeline
        .set_clip_subtitles(&clip, vec![(0.5, 1.51, "反转".into())]);
    let cue = c.timeline.subtitles[0].id.clone();
    let ids = apply(
        &mut c,
        json!([
            {"op":"update","id":clip,"item":{"kind":"clip","index":0}},
            {"op":"add","from_subtitle":{"id":cue,"edge":"end","delay_frames":3},
                "duration_frames":30,"item":{"kind":"text","text":"慢了一步"}},
            {"op":"add","from_subtitle":{"id":cue,"edge":"start"},
                "duration_frames":15,"item":{"kind":"audio","audio_id":3}}
        ]),
    )
    .unwrap();
    let view = c.view(0, 100, None);
    assert_eq!(view["items"][0]["from_frame"], 19); // ceil(0.51 * 30) + 3
    assert_eq!(view["items"][1]["from_frame"], 0); // start clipped by in-point
    assert_eq!(view["items"][2]["duration_frames"], 16);
    assert_eq!(view["items"][0]["clip_id"], clip);
    assert!(!c.timeline.to_json().contains("from_subtitle"));
    apply(
        &mut c,
        json!([{
            "op":"update","id":ids[1],"from_subtitle":{"id":cue,"edge":"end"},
            "duration_frames":30,"item":{"kind":"text"}
        }]),
    )
    .unwrap();
    assert_eq!(c.view(0, 10, None)["items"][0]["from_frame"], 16);
}

#[test]
fn staggered_layers_follow_resolved_dialogue_and_previous_exclusive_ends() {
    let mut c = example();
    let clip = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&clip, vec![(2., 3., "站住".into())]);
    let cue = c.timeline.subtitles[0].id.clone();
    let ids=apply(&mut c,json!([
        {"op":"update","id":clip,"item":{"kind":"clip","volume":0.8}},
        {"op":"add","from_subtitle":{"id":cue,"edge":"end","delay_frames":2},"duration_frames":40,"item":{"kind":"text","text":"喂？"}},
        {"op":"add","from_edit":{"index":1,"edge":"start","delay_frames":8},"duration_frames":20,"item":{"kind":"text","text":"还在吗"}},
        {"op":"add","from_edit":{"index":2,"edge":"end"},"duration_frames":10,"item":{"kind":"audio","audio_id":3}}
    ])).unwrap();
    let view = c.view(0, 10, None);
    for (index, expected) in [(1, 32), (2, 40), (3, 60)] {
        let item = view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ids[index])
            .unwrap();
        assert_eq!(item["from_frame"], expected);
    }
    assert!(!c.timeline.to_json().contains("from_edit"));
}

#[test]
fn batch_beats_reject_cycles_ambiguous_times_and_untimed_references() {
    let mut c = example();
    let first = json!({"op":"add","from_frame":5,"duration_frames":20,"item":{"kind":"text","text":"准备"}});
    let relative = json!({"op":"add","from_edit":{"index":0,"edge":"start"},"duration_frames":15,"item":{"kind":"audio","audio_id":3}});
    assert!(apply(&mut c, json!([relative])).is_err());
    let mut both = relative.clone();
    both["from_frame"] = json!(1);
    assert!(apply(&mut c, json!([first, both])).is_err());
    let clip = c.timeline.clips[0].id.clone();
    assert!(apply(
        &mut c,
        json!([{"op":"update","id":clip,"item":{"kind":"clip","volume":1}},relative])
    )
    .is_err());
    let mut late = relative;
    late["from_edit"]["delay_frames"] = json!(u32::MAX);
    assert!(apply(&mut c, json!([first, late])).is_err());
}

#[test]
fn dialogue_beats_reject_ambiguous_hidden_and_out_of_range_inputs() {
    let mut c = example();
    let clip = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&clip, vec![(2., 3., "A".into()), (0., 1., "hidden".into())]);
    let cue = c.timeline.subtitles[0].id.clone();
    let hidden = c.timeline.subtitles[1].id.clone();
    let add = json!({"op":"add","from_subtitle":{"id":cue,"edge":"end"},
        "duration_frames":30,"item":{"kind":"text","text":"reaction"}});
    for patch in [
        json!({"from_subtitle":{"id":hidden,"edge":"end"}}),
        json!({"from_subtitle":{"id":cue,"edge":"end","delay_frames":-1}}),
        json!({"from_subtitle":{"id":cue,"edge":"start","delay_frames":u32::MAX}}),
        json!({"from_subtitle":{"id":clip,"edge":"end"}}),
        json!({"from_frame":1}),
        json!({"duration_frames":151}),
        json!({"item":{"kind":"subtitle","text":"other"}}),
    ] {
        let mut invalid = add.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(apply(&mut c, json!([invalid])).is_err(), "{patch}");
    }
    assert!(apply(&mut c, json!([add, {"op":"remove","id":cue}])).is_err());
    assert!(c.timeline.tracks.is_empty());
}

#[test]
fn frame_ref_freezes_the_edited_main_picture_without_rounding_the_source() {
    let mut c = example();
    c.fps = 29.97;
    c.timeline.clips[0].start = 2.005;
    c.timeline.clips[1].start = 1.013;
    let moved = c.timeline.clips[1].id.clone();
    let crop = json!({"left":0.5,"top":0.,"right":1.,"bottom":1.});
    // After the move, the cut is between frames 119 and 120. The overlay
    // starts on material 2 but holds the first visible picture of material 1.
    let ids = apply(
        &mut c,
        json!([
            {"op":"update","id":moved,"item":{"kind":"clip","index":0}},
            {"op":"add","from_frame":5,"duration_frames":30,
             "item":{"kind":"video","frame_ref":120,"crop":crop,"position":{"x":500,"y":600}}}
        ]),
    )
    .unwrap();
    let expected = 2.005 + (120. / c.fps - (5. - 1.013));
    let saved = c.timeline.to_json();
    assert!(!saved.contains("frame_ref"));
    c.timeline = Timeline::parse(&saved).unwrap();
    let view = c.view(0, 10, None);
    assert_eq!(view["clips"][1]["from_frame"], 120);
    let hold = &view["items"][0];
    assert_eq!(hold["clip_id"], moved);
    assert_eq!(hold["material_id"], 1);
    assert_eq!(hold["playback_rate"], 0.);
    assert_eq!(hold["volume"], 0.);
    assert_eq!(hold["crop"], crop);
    assert_eq!(hold["element"]["width"], 960.);
    assert_eq!(hold["element"]["x"], 500.);
    assert_eq!(hold["element"]["y"], 600.);
    assert!((hold["source_start"].as_f64().unwrap() - expected).abs() < 1e-12);
    // Moving the cut again must not rebind the saved reference.
    apply(
        &mut c,
        json!([
            {"op":"update","id":moved,"item":{"kind":"clip","index":1}},
            {"op":"update","id":ids[1],"from_frame":0,"duration_frames":30,
             "item":{"kind":"video","width":400}}
        ]),
    )
    .unwrap();
    let after = &c.view(0, 10, None)["items"][0];
    assert_eq!(after["element"]["width"], 400.);
    assert_eq!(after["visible_source_start_seconds"], hold["source_start"]);
}

#[test]
fn frame_ref_uses_half_open_cuts_and_requires_real_footage() {
    let mut c = example();
    let resolve =
        |c: &Composition, frame| changes::frame_reference(&c.timeline, c.fps, frame, &c.sources);
    assert_eq!(resolve(&c, 0).unwrap(), (1, 2.));
    assert_eq!(resolve(&c, 59).unwrap().0, 1);
    assert_eq!(resolve(&c, 60).unwrap(), (2, 1.));
    assert_eq!(resolve(&c, 179).unwrap().0, 2);
    assert!(resolve(&c, 180).is_err());
    // A legacy cut may run past EOF, or the container can have audio only
    // after the last video frame. Neither makes another picture available.
    c.timeline.clips[1].end = 5.25;
    assert!(resolve(&c, 180).is_err());
    c.sources.materials.get_mut(&2).unwrap().picture_end = 4.;
    assert!(resolve(&c, 149).is_ok());
    assert!(resolve(&c, 150).is_err());
    c.sources.materials.remove(&2);
    assert!(resolve(&c, 60).is_err());
}

#[test]
fn frame_ref_is_add_only_and_exclusive_with_explicit_replay_sources() {
    for patch in [
        json!({"frame_ref":null,"material_id":1}),
        json!({"frame_ref":-1}),
        json!({"frame_ref":0.5}),
        json!({"frame_ref":180}),
        json!({"material_id":1}),
        json!({"source_start_frame":0}),
        json!({"playback_rate":0}),
        json!({"volume":1}),
        json!({"crop":{"left":0,"top":0,"right":1,"bottom":0.001}}),
    ] {
        let mut item = json!({"kind":"video","frame_ref":0});
        item.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(
            apply(
                &mut example(),
                json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}])
            )
            .is_err(),
            "{item}"
        );
    }
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,
                "item":{"kind":"video","frame_ref":0}}]),
    )
    .unwrap();
    assert!(apply(
        &mut c,
        json!([{"op":"update","id":ids[0],"item":{"kind":"video","frame_ref":60}}])
    )
    .is_err());
}

#[test]
fn video_patch_preserves_omitted_fields_and_checks_crop_before_placement() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([{"op":"add","from_frame":0,"duration_frames":30,"item":{
            "kind":"video","material_id":2,"source_start_frame":15,"volume":0.5,
            "width":320,"position":{"x":700,"y":300,"rotation":15}
        }}]),
    )
    .unwrap();
    let update = |item: Value| json!([{"op":"update","id":ids[0],"item":item}]);
    let mut expected = c.timeline.tracks[0].items[0].video().unwrap().clone();
    expected.element.y = 420.;
    apply(&mut c, update(json!({"kind":"video","position":{"y":420}}))).unwrap();
    assert_eq!(c.timeline.tracks[0].items[0].video(), Some(&expected));

    let invalid = json!({"kind":"video","width":0,
        "crop":{"left":0,"top":0,"right":0.5,"bottom":1}
    });
    assert_eq!(
        apply(&mut c, update(invalid)).unwrap_err(),
        "edits[0]: crop requires playback_rate"
    );
}

#[test]
fn replay_roundtrips_as_a_muted_editable_video_without_changing_main_content() {
    let mut c = example();
    let clip = c.timeline.clips[0].id.clone();
    c.timeline
        .set_clip_subtitles(&clip, vec![(2., 3., "main".into())]);
    let before = c.view(0, 10, None);
    let ids = apply(
        &mut c,
        json!([{
            "op":"add","from_frame":0,"duration_frames":90,
            "item":{"kind":"video","material_id":2,"source_start_frame":149,"playback_rate":0}
        }]),
    )
    .unwrap();
    c.timeline = Timeline::parse(&c.timeline.to_json()).unwrap();
    let view = c.view(0, 10, None);
    for field in [
        "clips",
        "subtitle_style",
        "duration_frames",
        "main_duration_frames",
    ] {
        assert_eq!(view[field], before[field]);
    }
    assert_eq!(view["items"][1], before["items"][0]);
    let hold = &view["items"][0];
    assert_eq!(hold["kind"], "video");
    assert_eq!(hold["playback_rate"], 0.);
    assert_eq!(hold["volume"], 0.);
    assert_eq!(hold["source_start_frame"], 149);
    assert_eq!(hold["element"]["width"], 1920.);
    assert_eq!(hold["element"]["x"], 960.);
    assert_eq!(hold["element"]["y"], 540.);
    let crop = json!({"left":0.5,"top":0.,"right":1.,"bottom":1.});
    apply(
        &mut c,
        json!([{
            "op":"update","id":ids[0],
            "item":{"kind":"video","playback_rate":0.25,"source_start_frame":120,
                    "width":320,"position":{"x":400,"y":500},"crop":crop}
        }]),
    )
    .unwrap();
    c.timeline.clips[0].start += 0.5;
    let visible = c.view(0, 10, None);
    assert_eq!(visible["items"][0]["visible_source_start_seconds"], 4.125);
    apply(
        &mut c,
        json!([{
            "op":"update","id":ids[0],"from_frame":60,"duration_frames":30,
            "item":{"kind":"video","opacity":0.5}
        }]),
    )
    .unwrap();
    let moved = &c.view(0, 10, None)["items"][0];
    assert_eq!(moved["source_start"], 4.125);
    assert_eq!(moved["playback_rate"], 0.25);
    assert_eq!(moved["crop"], crop);
    assert_eq!(moved["element"]["width"], 320.);
    assert_eq!(moved["element"]["x"], 400.);
    assert_eq!(moved["element"]["y"], 500.);
    apply(
        &mut c,
        json!([{
            "op":"update","id":ids[0],
            "item":{"kind":"video","crop":{"left":0,"top":0,"right":1,"bottom":1}}
        }]),
    )
    .unwrap();
    assert!(c.view(0, 10, None)["items"][0].get("crop").is_none());
}

#[test]
fn replay_requires_a_real_source_interval_and_valid_muted_crop() {
    let add = |c: &mut Composition, patch: Value| {
        let mut item = json!({"kind":"video","material_id":2});
        item.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        apply(
            c,
            json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}]),
        )
    };
    let crop = json!({"left":0.5,"top":0.,"right":1.,"bottom":1.});
    for patch in [
        json!({"playback_rate":null}),
        json!({"playback_rate":-1}),
        json!({"playback_rate":0.24}),
        json!({"playback_rate":4.01}),
        json!({"playback_rate":1,"volume":1}),
        json!({"playback_rate":0,"source_start_frame":150}),
        json!({"playback_rate":4,"source_start_frame":31}),
        json!({"crop":crop}),
        json!({"playback_rate":0,"crop":null}),
        json!({"playback_rate":1,"crop":[0,0,1,1]}),
        json!({"playback_rate":0,"crop":{"left":0.5,"top":0,"right":0.5,"bottom":1}}),
        json!({"playback_rate":0,"crop":{"left":0,"top":0,"right":1.01,"bottom":1}}),
        json!({"playback_rate":0,"crop":{"left":0,"top":0,"right":1,"bottom":0.001}}),
    ] {
        assert!(add(&mut example(), patch.clone()).is_err(), "{patch}");
    }
    let mut c = example();
    c.sources.materials.get_mut(&2).unwrap().picture_end = 4.;
    assert!(add(&mut c, json!({"playback_rate":0,"source_start_frame":120})).is_err());
    let mut c = example();
    let ids = add(
        &mut c,
        json!({"playback_rate":4,"source_start_frame":30,"crop":crop}),
    )
    .unwrap();
    assert_eq!(c.view(0, 10, None)["items"][0]["element"]["width"], 960.);
    assert!(apply(
        &mut c,
        json!([{
            "op":"update","id":ids[0],"from_frame":165,"duration_frames":30,"item":{"kind":"video"}
        }])
    )
    .is_err());
}

#[test]
fn moving_a_trimmed_item_keeps_the_visible_source_and_preserves_other_tracks() {
    let mut c = example();
    let ids = apply(&mut c, json!([
        {"op":"add","from_frame":0,"duration_frames":60,"item":{"kind":"video","material_id":1}},
        {"op":"add","from_frame":0,"duration_frames":60,"item":{"kind":"audio","audio_id":3}}
    ])).unwrap();
    c.timeline.clips[0].start += 1.0;
    let view = c.view(0, 10, None);
    assert_eq!(view["items"][0]["skip_frames"], 30);
    assert_eq!(view["items"][1]["skip_frames"], 30);
    apply(&mut c, json!([
        {"op":"update","id":ids[0],"from_frame":45,"duration_frames":30,"item":{"kind":"video","width":400}},
        {"op":"update","id":ids[1],"from_frame":45,"duration_frames":30,"item":{"kind":"audio","source_start_frame":15}}
    ])).unwrap();
    let moved = c.view(0, 10, None);
    assert_eq!(moved["items"][0]["source_start_frame"], 30);
    assert_eq!(moved["items"][1]["source_start_frame"], 15);
    assert_eq!(moved["items"][1]["skip_frames"], 0);
    assert_eq!(moved["items"][0]["clip_id"], c.timeline.clips[1].id);
}

#[test]
fn fractional_fps_roundtrips_frames_without_quantizing_the_original_cut() {
    let mut c = example();
    c.fps = 29.97;
    c.timeline.clips[0].start = 2.005;
    let clips = c.timeline.clips.clone();
    apply(&mut c, json!([
        {"op":"add","from_frame":60,"duration_frames":30,"item":{"kind":"video","material_id":1}}
    ])).unwrap();
    let view = c.view(0, 10, None);
    assert_eq!(view["items"][0]["from_frame"], 60);
    assert_eq!(view["items"][0]["duration_frames"], 30);
    assert_eq!(view["items"][0]["clip_id"], clips[1].id);
    assert_eq!(c.timeline.clips, clips);
}

#[test]
fn invalid_inputs_cannot_introduce_untrusted_values_or_invalid_ranges() {
    for item in [
        json!({"kind":"text","text":"ok","element":{"content":"other"}}),
        json!({"kind":"text","text":"ok","style":"url(file:///etc/passwd)"}),
        json!({"kind":"text","text":"ok","position":{"x":1921}}),
        json!({"kind":"text","text":"ok","font_size":801}),
        json!({"kind":"sticker","sticker_id":"../file.png"}),
        json!({"kind":"sticker","src":"data:image/svg+xml,anything"}),
        json!({"kind":"subtitle","text":"  "}),
        json!({"kind":"video","material_id":1,"opacity":1.1}),
        json!({"kind":"video","material_id":1,"source_start_frame":121}),
        json!({"kind":"video","material_id":99}),
        json!({"kind":"audio","material_id":1}), // no sound
        json!({"kind":"audio","audio_id":3,"material_id":2}),
        json!({"kind":"audio","audio_id":3,"source_start_frame":91}),
        json!({"kind":"audio","audio_id":3,"fade_in_frames":20,"fade_out_frames":11}),
        json!({"kind":"audio","audio_id":3,"volume":1.51}),
        json!({"kind":"audio","audio_id":3,"file":"/tmp/music.wav"}),
    ] {
        let edits = json!([{"op":"add","from_frame":0,"duration_frames":30,"item":item}]);
        assert!(apply(&mut example(), edits).is_err(), "accepted {item}");
    }
    for edit in [
        json!({"op":"add","from_frame":50,"duration_frames":20,"item":{"kind":"subtitle","text":"crosses cut"}}),
        json!({"op":"add","from_frame":180,"duration_frames":30,"item":{"kind":"text","text":"past end"}}),
        json!({"op":"add","from_frame":0.5,"duration_frames":30,"item":{"kind":"text","text":"fraction"}}),
        json!({"op":"add","id":"chosen","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"x"}}),
        json!({"op":"remove","id":"missing"}),
        json!({"op":"update","id":"missing","item":{"kind":"clip","index":0}}),
    ] {
        assert!(
            apply(&mut example(), json!([edit])).is_err(),
            "accepted {edit}"
        );
    }
    assert!(Request::deserialize(&json!({"id":1,"edits":[]})).is_err());
    assert!(
        Request::deserialize(&json!({"id":1,"revision":"old","edits":[],"timeline":{}})).is_err()
    );
}

#[test]
fn edits_refuse_duplicate_ids_or_track_collisions() {
    let mut c = example();
    let ids = apply(
        &mut c,
        json!([
            {"op":"add","from_frame":0,"duration_frames":30,"item":{"kind":"text","text":"first"}},
            {"op":"add","from_frame":30,"duration_frames":30,"item":{"kind":"text","text":"next"}}
        ]),
    )
    .unwrap();
    assert!(apply(
        &mut c,
        json!([
            {"op":"update","id":ids[1],"from_frame":29,"duration_frames":30,"item":{"kind":"text"}}
        ])
    )
    .unwrap_err()
    .contains("overlap"));
    c.timeline.tracks[0].items[1].id.clone_from(&ids[0]);
    assert!(apply(&mut c, json!([{"op":"remove","id":ids[0]}]))
        .unwrap_err()
        .contains("duplicate"));
}

#[cfg(feature = "headless")]
async fn project_fixture() -> (
    tempfile::TempDir,
    State,
    crate::database::project::ProjectRow,
) {
    let root = tempfile::tempdir().unwrap();
    let state = crate::state::test_state(root.path()).await;
    let output = PathBuf::from(&state.config.read().await.output);
    std::fs::create_dir_all(&output).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
    std::fs::copy(fixture, output.join("clip.mp4")).unwrap();
    let video = serde_json::from_value(json!({
        "id":0, "file":"clip.mp4", "room_id":"42", "cover":"", "note":"",
        "length":5, "duration":5.45, "size":1024, "status":1, "bvid":"", "title":"clip",
        "desc":"", "tags":"", "area":0, "created_at":"2026-12-01", "platform":"bilibili"
    }))
    .unwrap();
    let material = state.db.add_video(&video).await.unwrap();
    let project = crate::handlers::project::create_project(
        state.clone(),
        String::new(),
        String::new(),
        String::new(),
        vec![material.id],
    )
    .await
    .unwrap()
    .project;
    (root, state, project)
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn cutaway_is_revision_guarded_removable_and_never_changes_main_media() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let original = get(&state, &json!({"id":id})).await.unwrap();
    let mut args = json!({"id":id,"revision":original["revision"],"explain":{
    "from_frame":30,"frame_ref":0,"theme":"orbit","scenes":[
        {"layout":"opening","title":"Start","seconds":2,"animate":true,"art":"orbit"},
        {"layout":"opening","title":"End","seconds":2,"continue_motion":true}
    ]}});
    for (key, extra) in [
        ("edits", json!([])),
        ("graphic_template", json!("live")),
        ("subtitle_style", json!({"font_size":64})),
    ] {
        let mut mixed = args.clone();
        mixed[key] = extra;
        assert!(edit(&state, &mixed, true).await.is_err());
    }
    let (trial, draft) = edit(&state, &args, true).await.unwrap();
    assert!(draft.is_some());
    assert_eq!(trial["explain"]["resume_frame"], 270);
    assert_eq!(trial["explain"]["freeze"]["source_seconds"], 0.);
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        project.timeline
    );
    args["dry_run"] = json!(false);
    let (saved, _) = edit(&state, &args, true).await.unwrap();
    assert_eq!(saved["clips"], original["clips"]);
    assert_eq!(saved["duration_frames"], original["duration_frames"]);
    assert_eq!(saved["items"][0]["playback_rate"], 0.);
    assert_eq!(saved["items"][0]["volume"], 0.);
    assert_eq!(saved["items"][1]["element"]["src"], "effect:backdrop");
    assert!(matches!(edit(&state,&args,true).await,Err(e) if e==STALE));
    args["revision"] = saved["revision"].clone();
    assert!(matches!(edit(&state,&args,true).await,Err(e) if e.contains("cover existing")));
    let tint = &saved["explain"]["backdrop_id"];
    let (retouched, _) = edit(
        &state,
        &json!({"id":id,"revision":saved["revision"],"dry_run":false,
        "edits":[{"op":"update","id":tint,"item":{"kind":"backdrop","opacity":0.9}}]}),
        true,
    )
    .await
    .unwrap();
    assert_eq!(retouched["items"][0]["element"]["effect"]["opacity"], 0.9);
    let remove: Vec<_> = saved["edited_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| json!({"op":"remove","id":id}))
        .collect();
    edit(
        &state,
        &json!({"id":id,"revision":retouched["revision"],"dry_run":false,"edits":remove}),
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        Timeline::parse(&state.db.get_project(id).await.unwrap().timeline).unwrap(),
        Timeline::parse(&project.timeline).unwrap()
    );
}

#[tokio::test]
async fn explainer_keeps_dialogue_clear_and_shares_one_clock_at_fractional_rates() {
    for resolution in [
        crate::project::RenderResolution::FullHd1080p,
        crate::project::RenderResolution::Square,
        crate::project::RenderResolution::Portrait,
    ] {
        let mut c = example();
        c.fps = 30000. / 1001.;
        c.timeline.render_settings.resolution = resolution;
        apply(&mut c,json!([{"op":"add","from_frame":37,"duration_frames":15,"item":{"kind":"subtitle","text":"dialogue"}}])).unwrap();
        let original = c.timeline.clone();
        let spec=serde_json::from_value(json!({"theme":"paper","from_frame":10,"frame_ref":66,
            "scenes":[{"layout":"focus","title":"One","body":"Check first","art":"moon","animate":true,"seconds":2,"counter":{"to":3}},
                {"layout":"focus","title":"Two","body":"Second","continue_motion":true,"seconds":2}]})).unwrap();
        let (ids, report) = explain::insert(&mut c.timeline, c.fps, &c.sources, spec)
            .await
            .unwrap();
        c.sources.validate(&c.timeline, Some(&ids), c.fps).unwrap();
        assert_eq!(c.timeline.clips, original.clips);
        assert_eq!(c.timeline.subtitles, original.subtitles);
        assert_eq!(report["freeze"]["material_id"], 2);
        assert_eq!(report["resume_frame"], 130);
        assert!(report["subtitle_space"][1].as_f64().unwrap() < 1080.);
        let visible = c.timeline.placed_overlays();
        assert_eq!(visible.iter().filter(|p| p.overlay.is_motion()).count(), 2);
        for p in &visible {
            assert!(c.frame(p.start) >= 10 && c.frame(p.end) <= 130);
            if p.overlay.is_motion() {
                assert_eq!((c.frame(p.start), c.frame(p.end)), (10, 130));
            }
        }
        assert!(visible
            .iter()
            .any(|p| p.overlay.clip_id == original.clips[1].id));
        if resolution != crate::project::RenderResolution::FullHd1080p {
            assert!(visible[0].overlay.is_effect());
            assert!(visible[1].overlay.video().is_some());
        }
    }
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn graphic_card_is_one_timed_component_and_reserves_the_body_slots() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let base = get(&state, &json!({"id":id})).await.unwrap();
    let add = |item: Value| json!({"op":"add","from_frame":0,"duration_frames":60,"item":item});
    let card = add(
        json!({"kind":"text","text":"导航上线","graphic_role":"card","card":{"icon":"signal","detail":"欢迎收听"}}),
    );
    for other in [
        json!({"kind":"text","graphic_role":"heading","text":"hello"}),
        json!({"kind":"text","graphic_role":"note","text":"hello"}),
        json!({"kind":"sticker","sticker_id":"1f600"}),
    ] {
        let request = json!({"id":id,"revision":base["revision"],"graphic_template":"live","edits":[card,add(other)],"dry_run":false});
        assert!(edit(&state, &request, true).await.is_err());
    }
    for invalid in [
        json!({"detail":"换\n行"}),
        json!({"detail":"字".repeat(15)}),
        json!({"icon":"nope"}),
        json!({"url":"unexpected"}),
    ] {
        let mut bad = card.clone();
        bad["item"]["card"] = invalid;
        assert!(edit(
            &state,
            &json!({"id":id,"revision":base["revision"],"graphic_template":"live","edits":[bad]}),
            true
        )
        .await
        .is_err());
    }
    let (saved, _) = edit(&state,&json!({"id":id,"revision":base["revision"],"graphic_template":"live","edits":[card],"dry_run":false}),true).await.unwrap();
    let read = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(read["items"], saved["items"]);
    let layer = &read["items"][0];
    assert_eq!(layer["element"]["card"]["detail"], "欢迎收听");
    assert_eq!(layer["element"]["card"]["design"], "live");
    assert_eq!(layer["element"]["x"], 1440);
    let (draft,_) = edit(&state,&json!({"id":id,"revision":read["revision"],"graphic_template":"punch","edits":[
        {"op":"update","id":layer["id"],"from_frame":5,"duration_frames":30,"item":{"kind":"text","card":{"detail":""}}}
    ]}),true).await.unwrap();
    let moved = &draft["items"][0];
    assert_eq!(moved["id"], layer["id"]);
    assert_eq!(moved["element"]["card"]["detail"], "");
    assert_eq!(moved["element"]["card"]["icon"], "signal");
    assert_eq!(moved["element"]["card"]["design"], "punch");
    assert_eq!(moved["element"]["x"], 490);
    assert_eq!(moved["element"]["background"], "#FFE14D");
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn graphic_roles_survive_reopen_and_retheme_only_managed_items() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let base = get(&state, &json!({"id":id})).await.unwrap();
    let edits = json!([
        {"op":"add","from_frame":0,"duration_frames":48,"item":{"kind":"text","graphic_role":"kicker","text":"听声辨路"}},
        {"op":"add","from_frame":4,"duration_frames":44,"item":{"kind":"text","graphic_role":"title","text":"雪山迷航"}},
        {"op":"add","from_frame":48,"duration_frames":40,"item":{"kind":"text","graphic_role":"heading","text":"第一次"}},
        {"op":"add","from_frame":88,"duration_frames":40,"item":{"kind":"text","graphic_role":"heading","text":"第二次"}},
        {"op":"add","from_frame":55,"duration_frames":28,"item":{"kind":"text","text":"选择路线"}},
        {"op":"add","from_frame":58,"duration_frames":30,"item":{"kind":"sticker","sticker_id":"builtin:1f600","flip":true}},
        {"op":"add","from_frame":130,"duration_frames":40,"item":{"kind":"text","graphic_role":"free","text":"例外","position":{"x":333},"tracking":0.08,"emphasis":{"phrase":"例","color":"#123456"}}},
        {"op":"add","from_frame":135,"duration_frames":30,"item":{"kind":"callout","preset":"circle","position":{"x":830,"y":600}}}
    ]);
    let args = json!({"id":id,"revision":base["revision"],"graphic_template":"live","edits":edits,"dry_run":false});
    let (saved, _) = edit(&state, &args, true).await.unwrap();
    let read = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(read["graphic_template"], "live");
    assert_eq!(read["items"], saved["items"]);
    assert_eq!(saved["restyled_count"], 6);
    let ids = saved["edited_ids"].as_array().unwrap();
    let find = |view: &Value, n: usize| {
        view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == ids[n])
            .unwrap()
            .clone()
    };
    assert_eq!(find(&read, 4)["graphic_role"], "note");
    assert_eq!(find(&read, 5)["graphic_role"], "sticker");
    assert_eq!(
        find(&read, 2)["element"]["x"],
        find(&read, 3)["element"]["x"]
    );
    assert_eq!(find(&read, 2)["element"]["background"], "#98F5D6");
    assert_eq!(find(&read, 6)["element"]["tracking"], 0.08);
    assert_eq!(find(&read, 6)["element"]["emphasis"]["phrase"], "例");
    let swap = json!({"id":id,"revision":read["revision"],"graphic_template":"punch"});
    let (preview, draft) = edit(&state, &swap, false).await.unwrap();
    assert_eq!(preview["restyled_count"], 6);
    assert_eq!(preview["edited_ids"], json!([]));
    let staged = Timeline::parse(&draft.unwrap().timeline).unwrap();
    assert_eq!(staged.graphic_template.as_deref(), Some("punch"));
    assert_eq!(staged.subtitle_style, None);
    assert_eq!(get(&state, &json!({"id":id})).await.unwrap(), read);
    let (changed, _) = edit(
        &state,
        &json!({"id":id,"revision":read["revision"],"edits":[
        {"op":"update","id":ids[2],"item":{"kind":"text","text":"手动位置","position":{"y":345}}},
        {"op":"update","id":ids[3],"item":{"kind":"text","text":"改文案"}}
    ],"dry_run":false}),
        false,
    )
    .await
    .unwrap();
    let (applied, _) = edit(
        &state,
        &json!({"id":id,"revision":changed["revision"],"graphic_template":"punch","dry_run":false}),
        true,
    )
    .await
    .unwrap();
    assert_eq!(applied["restyled_count"], 5);
    let current = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(find(&current, 2)["element"]["y"], 345.);
    assert!(find(&current, 2).get("graphic_role").is_none());
    assert_eq!(find(&current, 3)["element"]["content"], "改文案");
    assert_eq!(find(&current, 3)["element"]["background"], "#FFE14D");
    assert_eq!(find(&current, 3)["animation"], "pop");
    assert_eq!(find(&current, 5)["element"]["flip"], true);
    assert_ne!(
        find(&current, 5)["element"]["x"],
        find(&read, 5)["element"]["x"]
    );
    for n in [6, 7] {
        assert_eq!(find(&current, n), find(&read, n));
    }
    assert_eq!(current["subtitle_style"], base["subtitle_style"]);
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn invalid_roles_or_conflicting_slots_never_change_the_project() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let base = get(&state, &json!({"id":id})).await.unwrap();
    let op = |item: Value| json!({"op":"add","from_frame":12,"duration_frames":60,"item":item});
    let title = op(json!({"kind":"text","graphic_role":"title","text":"短标题"}));
    for patch in [
        json!({"graphic_template":"unknown"}),
        json!({"edits":[title]}),
        json!({"graphic_template":"live","edits":[title,title]}),
        json!({"graphic_template":"story","edits":[op(json!({"kind":"text","graphic_role":"sticker","text":"错位"}))]}),
        json!({"graphic_template":"story","edits":[op(json!({"kind":"text","graphic_role":"other","text":"未知"}))]}),
        json!({"graphic_template":"live","edits":[op(json!({"kind":"text","text":"换\n行"}))]}),
        json!({"graphic_template":"live","edits":[op(json!({"kind":"text","text":"太长".repeat(30)}))]}),
        json!({"graphic_template":"live","edits":[op(json!({"kind":"text","graphic_role":"heading","text":"矛盾","style":"white"}))]}),
        json!({"graphic_template":"live","edits":[op(json!({"kind":"sticker","sticker_id":"builtin:callout-circle"}))]}),
    ] {
        let mut args = json!({"id":id,"revision":base["revision"],"dry_run":false});
        args.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(edit(&state, &args, true).await.is_err(), "{patch}");
        assert_eq!(
            state.db.get_project(id).await.unwrap().timeline,
            project.timeline
        );
    }
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn copy_cut_with_audio_lead_can_keep_the_original_out_point() {
    let (_root, state, project) = project_fixture().await;
    let path = PathBuf::from(&state.config.read().await.output).join("clip.mp4");
    let mut source = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .unwrap();
    // A stream copy can start with 47ms of audio before the first picture.
    source.container_duration = Some(19.247);
    source.metadata.duration = 19.2;
    let mut c = Composition::load(&state, project.id).await.unwrap();
    let clip = &mut c.timeline.clips[0];
    clip.end = 19.225;
    c.sources
        .materials
        .insert(clip.material_id, inspected_media(source, 19.247).unwrap());
    c.sources.validate(&c.timeline, None, c.fps).unwrap();
    c.timeline.clips[0].end = 19.25;
    assert!(c.sources.validate(&c.timeline, None, c.fps).is_err());
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn only_assistant_main_track_writes_guard_saved_and_imported_dialogue() {
    use crate::mcp::tools::{call, call_with_preview, Caller};

    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let mut timeline = Timeline::parse(&project.timeline).unwrap();
    let clip = timeline.clips[0].id.clone();
    let material = timeline.clips[0].material_id;
    timeline.set_clip_subtitles(&clip, vec![(1., 2., "saved".into())]);
    let saved = timeline.to_json();
    assert!(state
        .db
        .replace_project_timeline(id, &project.timeline, &saved, "before")
        .await
        .unwrap());
    let cache = crate::agent::DanmuCache::default();
    let previews = crate::mcp::tools::PreviewSlot::default();
    let assistant = |name: &'static str, args| {
        call_with_preview(&state, name, args, Caller::Assistant(&cache, &previews))
    };
    let edit = "edit_project_composition";
    let set = "set_project_clips";
    let mut trim = json!({"id":id, "revision":revision(id, &saved, 60.), "edits":[
        {"op":"update","id":clip,"item":{"kind":"clip","source_start_frame":90}},
        {"op":"remove","id":timeline.subtitles[0].id}
    ]});
    // Removing the subtitle in the same batch cannot mask the cut.
    for dry_run in [true, false] {
        trim["dry_run"] = json!(dry_run);
        let err = assistant(edit, trim.clone()).await.unwrap_err();
        assert!(err.contains(&timeline.subtitles[0].id), "{err}");
    }
    let replace = json!({"id":id,"clips":[{"material_id":material,"end":1.5}]});
    let mut retain = replace.clone();
    retain["clips"][0]["clip_id"] = json!(clip);
    for args in [retain.clone(), replace] {
        let err = assistant(set, args).await.unwrap_err();
        assert!(err.contains(&timeline.subtitles[0].id), "{err}");
    }
    let output = PathBuf::from(&state.config.read().await.output);
    std::fs::write(
        output.join("clip.srt"),
        "1\n00:00:03,000 --> 00:00:04,000\nimported\n\n",
    )
    .unwrap();
    let imported = json!({"id":id,"clips":[{"material_id":material,"start":3.5}]});
    let err = assistant(set, imported).await.unwrap_err();
    assert!(err.contains("cuts through cue"), "{err}");
    assert_eq!(state.db.get_project(id).await.unwrap().timeline, saved);

    trim["dry_run"] = json!(true);
    call(&state, edit, trim).await.unwrap();
    call(&state, set, retain).await.unwrap();
    // The external edit left a partial tail. Do not veto a gain change
    // or removing the line in full, but reject shortening it further.
    for (end, ok) in [(1.5, true), (1.25, false), (1., true)] {
        let args = json!({"id":id,"clips":[
            {"clip_id":clip,"material_id":material,"end":end,"volume":0.5}
        ]});
        let result = assistant(set, args).await;
        assert_eq!(result.is_ok(), ok, "{end}: {result:?}");
    }
}

#[cfg(feature = "headless")]
#[tokio::test]
async fn dry_run_and_failed_or_stale_plans_never_change_the_saved_timeline() {
    let (_root, state, project) = project_fixture().await;
    let id = project.id;
    let view = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(view["fps"], 60.0);
    assert_eq!(view["main_duration_frames"], 327);
    assert_eq!(view["subtitle_style"]["source"], "default");
    assert_eq!(view["subtitle_style"]["font_size"], 67.5);
    let mut args = json!({"id":id, "revision":view["revision"], "subtitle_style":{"font_color":"#ffe600"}, "edits":[
        {"op":"add","from_frame":10,"duration_frames":90,"item":{"kind":"sticker","sticker_id":"builtin:1f600"}},
        {"op":"add","from_frame":100,"duration_frames":60,
         "item":{"kind":"callout","preset":"circle","position":{"x":870,"y":435}}}
    ]});
    let (preview, draft) = edit(&state, &args, false).await.unwrap();
    let draft = draft.unwrap();
    assert_eq!(preview["edited_ids"], json!(draft.edited_ids));
    assert_eq!(
        Timeline::parse(&draft.timeline).unwrap().tracks[0].items[0].id,
        draft.edited_ids[0]
    );
    assert!(preview.get("timeline").is_none());
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["revision"], view["revision"]);
    assert_eq!(preview["subtitle_style"]["font_color"], "#FFE600");
    assert_eq!(preview["items"][0]["element"]["src"], "builtin:1f600");
    assert_eq!(preview["items"][1]["kind"], "sticker");
    assert_eq!(
        preview["items"][1]["element"]["src"],
        "builtin:callout-circle"
    );
    args["dry_run"] = json!(false);
    let mut bad = args.clone();
    bad["edits"]
        .as_array_mut()
        .unwrap()
        .push(json!({"op":"remove","id":"missing"}));
    assert!(edit(&state, &bad, false).await.is_err());
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        project.timeline
    );
    // Concurrent approvals of the same plan must not duplicate the stickers.
    let (saved, draft) = match tokio::join!(edit(&state, &args, false), edit(&state, &args, false))
    {
        (Ok(saved), Err(stale)) | (Err(stale), Ok(saved)) => {
            assert_eq!(stale, STALE);
            saved
        }
        other => panic!("Expected exactly one successful commit: {other:?}"),
    };
    assert!(draft.is_none());
    assert_ne!(saved["revision"], view["revision"]);
    assert_eq!(edit(&state, &args, false).await.unwrap_err(), STALE);
    let current = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(current["revision"], saved["revision"]);
    assert_eq!(current["items"], saved["items"]);
    assert_eq!(
        current["items"][1]["element"],
        preview["items"][1]["element"]
    );
    assert_eq!(current["items"][1]["animation"], "pop");
    assert_eq!(current["subtitle_style"], preview["subtitle_style"]);
    assert_eq!(current["subtitle_style"], saved["subtitle_style"]);

    // A style-only change is not a timed item and needs no pseudo-id.
    let mut style = json!({"id":id, "revision":saved["revision"],
        "subtitle_style":{"alignment":8, "margin_v":50}});
    let (proposed, draft) = edit(&state, &style, true).await.unwrap();
    let draft = draft.unwrap();
    let timeline = Timeline::parse(&draft.timeline).unwrap();
    assert_eq!(proposed["edited_ids"], json!([]));
    assert_eq!(proposed["items"], json!([]));
    assert_eq!(proposed["subtitle_style"]["alignment"], 8);
    assert_eq!(proposed["subtitle_style"]["font_color"], "#FFE600");
    assert_eq!(timeline.subtitle_style.as_ref().unwrap()["alignment"], 6);
    assert_eq!(get(&state, &json!({"id":id})).await.unwrap(), current);
    style["dry_run"] = json!(false);
    let (updated, _) = edit(&state, &style, true).await.unwrap();
    assert_ne!(updated["revision"], saved["revision"]);
    assert_eq!(edit(&state, &style, true).await.unwrap_err(), STALE);
    let reread = get(&state, &json!({"id":id})).await.unwrap();
    assert_eq!(reread["subtitle_style"], proposed["subtitle_style"]);
    assert_eq!(reread["items"], current["items"]);
    assert_eq!(
        state.db.get_project(id).await.unwrap().timeline,
        draft.timeline
    );
}
