use super::super::{schema, text};
use super::{CALLOUTS, MAX_EDITS, MAX_PAGE, STYLES};
use crate::project::{MAX_DUCK_DB, MAX_VOLUME};
use serde_json::{json, Value};

pub(super) fn style_schema() -> Value {
    let mut styles: Vec<_> = STYLES.keys().collect();
    styles.sort();
    json!({"type":"string","enum":styles})
}

pub(super) fn position_schema() -> Value {
    schema(
        json!({
            "x":{"type":"number","minimum":0,"maximum":1920,"description":"Center X in editor pixels."},
            "y":{"type":"number","minimum":0,"maximum":1080,"description":"Center Y in editor pixels."},
            "rotation":{"type":"number","minimum":-180,"maximum":180,"description":"Clockwise degrees."}
        }),
        &[],
    )
}

fn item_schema() -> Value {
    let position = position_schema();
    let animation = json!({"type":"string","enum":["none","pop","rise","reveal"],"description":"Short automatic entrance and exit: pop scales about the center, rise floats up, reveal wipes left to right. Omit to keep (default none on add); setting a preset or none clears previous keyframes."});
    let keyframes = json!({
        "type":"array","maxItems":8,"oneOf":[{"maxItems":0},{"minItems":2}],
        "description":"Override animation with 2–8 strictly increasing keyframes, or [] to clear. Omit to keep. Each frame is relative to the original untrimmed start, before duration_frames, not an absolute project frame. Hold first and last poses outside the curve. Offsets are uniform artwork units. Use graphic_role=free for manual motion in a templated project.",
        "items":schema(json!({
            "frame":{"type":"integer","minimum":0,"maximum":u32::MAX},
            "dx":{"type":"number","minimum":-1920,"maximum":1920,"default":0},
            "dy":{"type":"number","minimum":-1080,"maximum":1080,"default":0},
            "scale":{"type":"number","minimum":0.25,"maximum":2,"default":1},
            "opacity":{"type":"number","minimum":0,"maximum":1,"default":1},
            "easing":{"type":"string","enum":["linear","ease"],"default":"linear","description":"Interpolation to the next keyframe. ease = smoothstep."},
            "ease_range":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0,"maximum":1},
                "description":"Retained smoothstep phase [start,end] after trimming. Preserve on round-trip. Omit for a new curve. Only for ease before another key; start < end."}
        }), &["frame"])
    });
    let volume = json!({"type":"number","minimum":0,"maximum":MAX_VOLUME,"description":"Gain, 1 = original, 0 = muted."});
    let content = json!({"type":"string","minLength":1,"maxLength":1000,"description":"Plain text, required on add. Use newline to wrap."});
    let source = json!({"type":"integer","minimum":0,"description":"In point in the source, in project-fps frames (default 0)."});
    let material =
        json!({"type":"integer","minimum":1,"description":"Existing video material id."});
    let variant = |kind: &str, mut fields: Value, description: &str| {
        fields["kind"] = json!({"type":"string","enum":[kind]});
        let mut variant = schema(fields, &["kind"]);
        variant["description"] = json!(description);
        variant
    };
    let mut target = position_schema();
    target["required"] = json!(["x", "y"]);
    let mut callout = variant("callout", json!({
        "preset":{"type":"string","enum":CALLOUTS.as_slice()},
        "position":target,
        "size":{"type":"integer","minimum":160,"maximum":1600,"default":280,"description":"Square side in editor pixels. Leave space around the action."},
        "flip":{"type":"boolean","description":"Mirror horizontally before rotation."},
        "animation":{"type":"string","enum":["none","pop","rise","reveal"],"default":"pop"},
        "keyframes":keyframes
    }), "Add only. Highlight without cropping. Set position.x/y to the target center on the 1920×1080 editor canvas. corners, circle and the fine-line viewfinder surround it; arrow and the precision pointer point inward from upper right. Flip or rotate to avoid HUD and edges. Returns a sticker; update it as kind=sticker.");
    callout["required"] = json!(["kind", "preset", "position"]);
    let mut motion = variant("motion",json!({
        "preset":{"type":"string","enum":["flight","orbit","prism","counter","group"]},
        "position":position,"size":{"type":"integer","minimum":64,"maximum":1600,"default":680},
        "dock":{"type":"string","enum":["top-left","top-right","bottom-left","bottom-right"],
            "description":"Place once on add or update. Uses the rotated bounds, 4% margins and a two-line estimate for the project subtitle band. Rejects oversized components. May include position.rotation but not x or y. Inspect sample frames for HUD, faces and actual subtitles first. Omit to keep the center (default canvas center on add)."},
        "motion":schema(json!({
            "theme":{"type":"string","enum":["orbit","paper","signal"]},
            "panel":{"type":"string","enum":["soft","solid"],
                "description":"Rounded theme backing for footage: soft is translucent, solid opaque. Omit for transparent artwork."},
            "seconds":{"type":"number","minimum":0.1,"maximum":60},
            "delay":{"type":"number","minimum":-86400,"maximum":60,"default":0},
            "group":super::super::motion_group::definition(),
            "from":{"type":"number","minimum":-99999,"maximum":99999},
            "to":{"type":"number","minimum":-99999,"maximum":99999},
            "decimals":{"type":"integer","minimum":0,"maximum":2},
            "suffix":{"type":"string","maxLength":4}
        }),&["theme","seconds"])
    }),"Add with preset and motion. Square: flight (Moon to Earth), orbit, prism, group (requires motion.group). Counter is 4:1 and requires motion.to; only counters accept from, to, decimals and suffix. delay and seconds use the original layer clock, hold endpoints. Read as motion: sticker; update as motion. Omit motion to retain it, or replace it in full.");
    motion["if"] = json!({"required":["dock"]});
    motion["then"] = json!({"properties":{"position":{"not":{"anyOf":[{"required":["x"]},{"required":["y"]}]}}}});
    let mut video = variant("video", json!({
        "frame_ref":{"type":"integer","minimum":0,"maximum":u32::MAX,
            "description":"Add only. Freeze the original main-track picture at this zero-based project frame after clip edits, without overlays or subtitles. Implies playback_rate=0 and mute. Omit material_id, source_start_frame and playback_rate. Crop and placement are optional. Resolved once, not a live link."},
        "material_id":material,"source_start_frame":source,"volume":volume,
        "playback_rate":{"type":"number","oneOf":[{"const":0},{"minimum":0.25,"maximum":4}],
            "description":"Muted replay overlay only. 0 holds the source frame, 0.25–4 plays at that speed. On add defaults to centered aspect fit; specify position and width for PiP. Must fit the source and main track. No zoom motion or nonzero volume. Omit on update to keep."},
        "crop": {
            "type":"object","additionalProperties":false,"required":["left","top","right","bottom"],
            "description":"Replay only. Normalized source edges before scaling, left < right and top < bottom. Minimum 2×2 source pixels. Omit to keep; [0,0,1,1] edges restore the full picture.",
            "properties":{
                "left":{"type":"number","minimum":0,"maximum":1},
                "top":{"type":"number","minimum":0,"maximum":1},
                "right":{"type":"number","minimum":0,"maximum":1},
                "bottom":{"type":"number","minimum":0,"maximum":1}
            }
        },
        "position":position,"width":{"type":"number","minimum":16,"maximum":7680},
        "opacity":{"type":"number","minimum":0,"maximum":1}
    }), "Video overlay. Add with either frame_ref or material_id. A material without playback_rate adds a 640px bottom-right PiP with original sound. A replay leaves main clips, audio and subtitles unchanged.");
    video["if"] = json!({"required":["frame_ref"]});
    video["then"] = json!({
        "not":{"anyOf":[{"required":["material_id"]},{"required":["source_start_frame"]},{"required":["playback_rate"]}]},
        "properties":{"volume":{"const":0}}
    });
    json!({"oneOf":[
        variant("clip", json!({
            "index":{"type":"integer","minimum":0,"description":"Move to this zero-based index."},
            "source_start_frame":source,"volume":volume
        }), "Update only. Set duration_frames to trim length; otherwise keep the out point. Anchored items follow the clip; trims can hide them."),
        variant("text", json!({
            "graphic_role":{"type":"string","enum":["title","kicker","heading","note","card","free"],
                "description":"With graphic_template: opening title, series line above title, recurring heading, or explanatory note. Omit manual styling and position. New text defaults to note in a templated project. free detaches."},
            "card":{"type":"object","additionalProperties":false,
                "description":"Use graphic_role=card with a template: one auto-sized group instead of separate heading, note and sticker. text is the single-line title (1–9 characters). Omit fields to retain; detail empty or icon none clears. Change to a plain text role to remove both.",
                "properties":{"detail":{"type":"string","maxLength":14},"icon":{"type":"string","enum":["none","signal","replay","person","spark"]}}},
            "text":content,"position":position,"animation":animation,"keyframes":keyframes,
            "font_size":{"type":"integer","minimum":12,"maximum":800},
            "tracking":{"type":"number","minimum":0,"maximum":0.25,
                "description":"Extra letter spacing in em. Omit to keep; 0 resets. Plain text only; add with graphic_role=free in a templated project."},
            "emphasis":{
                "description":"Single-line plain text only, never a card. Color the first exact, case-sensitive occurrence. Omit to keep if still matched; null clears. Like tracking, this is manual styling.",
                "oneOf":[{"type":"null"}, {
                    "type":"object","additionalProperties":false,"required":["phrase","color"],
                    "properties":{
                        "phrase":{"type":"string","minLength":1,"maxLength":1000,"description":"Non-blank literal substring without control characters."},
                        "color":{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$","minLength":7,"maxLength":7}
                    }
                }]
            },
            "bold":{"type":"boolean"},"style":style_schema()
        }), "Timed lettering. Defaults to centered, 120px, bold, white with a dark outline."),
        variant("sticker", json!({
            "graphic_role":{"type":"string","enum":["sticker","free"],
                "description":"Decorative sticker slot (default when graphic_template is set). Omit position, animation and size. For target pointers use callout. free detaches."},
            "sticker_id":text("Required on add. Built-in sticker (e.g. builtin:1f600) or imported sticker id, optionally prefixed custom:. Never a URL or path."),
            "animation":animation,"keyframes":keyframes,
            "position":position,"size":{"type":"integer","minimum":24,"maximum":1600},
            "flip":{"type":"boolean","description":"Mirror horizontally."}
        }), "Timed sticker, centered by default; size is the longer side, default 280px."),
        callout,
        video,
        variant("audio", json!({
            "audio_id":{"type":"integer","minimum":1,"description":"Audio library file id."},
            "material_id":material,"source_start_frame":source,"volume":volume,
            "duck_db":{"type":"number","oneOf":[{"const":0},{"minimum":1,"maximum":MAX_DUCK_DB}],
                "description":"Lower this item by 1–24 dB during visible subtitles on audible main clips. 0 disables. Omit to keep (default off on add)."},
            "fade_in_frames":{"type":"integer","minimum":0},"fade_out_frames":{"type":"integer","minimum":0}
        }), "Add with exactly one of audio_id or material_id. Combined fades must fit the duration."),
        variant("subtitle", json!({
            "text":content,
            "emphasis":{
                "description":"Static color on the first exact, case-sensitive occurrence within one line of plain subtitle text. Never add markup or word timings. Omit to keep if still matched; null clears.",
                "oneOf":[{"type":"null"}, {
                    "type":"object","additionalProperties":false,"required":["phrase","color"],
                    "properties":{
                        "phrase":{"type":"string","minLength":1,"maxLength":1000,"description":"Non-blank substring, without control characters or intervening SRT tags."},
                        "color":{"type":"string","pattern":"^#[0-9A-Fa-f]{6}$","minLength":7,"maxLength":7}
                    }
                }]
            }
        }), "One subtitle cue within one clip. Split at cuts."),
        variant("zoom", json!({
            "scale":{"type":"number","minimum":1.05,"maximum":2},
            "focus_x":{"type":"number","minimum":0,"maximum":1},
            "focus_y":{"type":"number","minimum":0,"maximum":1},
            "keep_visible":{
                "type":"object","additionalProperties":false,
                "description":"Bounding box of everything to keep visible throughout the zoom (host, HUD, action). Normalized source picture coordinates without bars, left < right and top < bottom. Limits scale and shifts focus as needed. Skip zoom if it cannot fit at 1.05x or more.",
                "required":["left","top","right","bottom"],
                "properties":{
                    "left":{"type":"number","minimum":0,"maximum":1},
                    "top":{"type":"number","minimum":0,"maximum":1},
                    "right":{"type":"number","minimum":0,"maximum":1},
                    "bottom":{"type":"number","minimum":0,"maximum":1}
                }
            },
            "ease_in_frames":{"type":"integer","minimum":0,"default":0},
            "ease_out_frames":{"type":"integer","minimum":0,"default":0}
        }), "Add only. Synchronized muted video on one playing clip. Supply scale and optional normalized focus (default center, clamped to edges). Static by default. Positive eases push in from the first frame or return by the last, about a fixed focus. Their sum must be less than duration_frames."),
        variant("spotlight", json!({
            "position":schema(json!({
                "x":{"type":"number","minimum":0,"maximum":1920},
                "y":{"type":"number","minimum":0,"maximum":1080}
            }), &["x","y"]),
            "width":{"type":"number","minimum":16,"maximum":1920,"default":480},
            "height":{"type":"number","minimum":16,"maximum":1080,"default":300},
            "opacity":{"type":"number","minimum":0,"maximum":1,"default":0.6}
        }), "Dim outside a clear ellipse. Add requires position (center). Map the 1920×1080 editor rectangle to the output on each axis. Must fit the main track. Returns an effect:spotlight sticker; update as spotlight."),
        variant("transition", json!({
            "preset":{"type":"string","enum":["fade-to-black","flash"]}
        }), "Fade through black or white over lower tracks without changing audio or length. Add requires preset. For cut C use from_frame=C-floor(duration_frames/2). At least 3 frames and 0.1s, at most 10s; must fit the main track. Returns an effect: sticker; update as transition."),
        variant("shape", json!({
            "shape":{"type":"string","enum":["rect","ellipse","line"],"description":"Required on add. Defaults: rect 360×200, ellipse 240×240, line 480×8. Use position.rotation to turn a line."},
            "position":position,
            "width":{"type":"number","minimum":2,"maximum":1600},
            "height":{"type":"number","minimum":2,"maximum":1600},
            "fill":{"type":"string","pattern":"^#[0-9a-fA-F]{6}$","default":"#85E3FF"},
            "radius":{"type":"number","minimum":0,"maximum":800,"description":"Corner radius in pixels for rect and line, capped at half the shorter side (default 0, line 4)."},
            "animation":animation,"keyframes":keyframes
        }), "Solid geometry, centered by default. Center maps from 1920×1080; dimensions scale uniformly like stickers. No image, URL, path or template role. Returns a shape: sticker; update as shape, omitting fields to keep them."),
        motion,
        variant("backdrop",json!({
            "fill":{"type":"string","pattern":"^#[0-9a-fA-F]{6}$","default":"#000000"},
            "opacity":{"type":"number","minimum":0,"maximum":1,"default":0.6}
        }), "Full-frame tint above base video tracks and below lettering. No fade. Must fit main. Update effect:backdrop with this kind.")
    ]})
}

fn explainer_schema() -> Value {
    let mut story = super::super::story_schema();
    let fields = &mut story["properties"];
    let scenes = &mut fields["scenes"];
    scenes["maxItems"] = json!(6);
    let item = &mut scenes["items"]["properties"];
    item.as_object_mut().unwrap().remove("audio");
    item["art"]["description"] =
        json!("Defaults to none unless animate:true. Prefer a diagram tied to the footage.");
    let mut spec = schema(
        json!({
            "from_frame":{"type":"integer","minimum":0,"maximum":u32::MAX,"description":"First project frame to cover, on this revision."},
            "frame_ref":{"type":"integer","minimum":0,"maximum":u32::MAX,"description":"Optional main-track frame for a muted, tinted still behind the text instead of a flat background. No existing overlays are baked in."},
            "theme":fields["theme"],"scenes":fields["scenes"]
        }),
        &["from_frame", "theme", "scenes"],
    );
    spec["description"] = json!("Use alone. Cover an existing recording with editable full-frame graphic scenes, 30 seconds total at most, entirely within the main track. No ripple, voice, caption, or audio changes. Avoid covering existing overlays. Inspect the draft before saving.");
    spec
}

pub(in crate::mcp::workflow) fn definitions() -> Vec<(&'static str, String, Value)> {
    let project = json!({"type":"integer","description":"Project id."});
    let mut edit = schema(
        json!({
            "op":{"type":"string","enum":["add","update","remove"]},
            "id":text("Existing clip or timed item id, required only for update and remove. Remove takes only op and id; clips cannot be removed."),
            "from_frame":{"type":"integer","minimum":0,"description":"Zero-based project frame on the main track, not clip-relative. Not used for clips."},
            "from_edit":{
                "type":"object","additionalProperties":false,"required":["index","edge"],
                "description":"Instead of from_frame/from_subtitle, synchronize a layer with an earlier explicitly timed overlay or audio edit in this same batch. Index counts ALL edits starting at 0. No live binding. Must end within the main track.",
                "properties":{
                    "index":{"type":"integer","minimum":0,"maximum":MAX_EDITS-2},
                    "edge":{"type":"string","enum":["start","end"]},
                    "delay_frames":{"type":"integer","minimum":0,"default":0}
                }
            },
            "from_subtitle": {
                "type":"object","additionalProperties":false,"required":["id","edge"],
                "description":"Instead of from_frame for overlays or audio: place once relative to a visible subtitle on the edited main track. Use end for a reaction after a punchline. Do not edit the anchor cue in the same batch. Must end within the main track.",
                "properties":{
                    "id":text("Visible subtitle item id, not a clip id."),
                    "edge":{"type":"string","enum":["start","end"]},
                    "delay_frames":{"type":"integer","minimum":0,"default":0}
                }
            },
            "duration_frames":{"type":"integer","minimum":1,"description":"0.1s to 24h for timed items. End is exclusive. Non-subtitle layers can extend over later clips or black."},
            "item":item_schema()
        }),
        &["op"],
    );
    edit["oneOf"] = json!([
        {
            "properties": { "op": { "enum": ["add"] } },
            "required": ["duration_frames", "item"],
            "oneOf":[{"required":["from_frame"]},{"required":["from_subtitle"]},{"required":["from_edit"]}],
            "not": { "required": ["id"] }
        },
        {
            "properties": {
                "op": { "enum": ["update"] },
                "item": { "not":{"required":["frame_ref"]}, "properties": { "kind": { "not": { "enum": ["callout"] } } } }
            },
            "required": ["id", "item"]
        },
        {
            "properties": { "op": { "enum": ["remove"] } },
            "required": ["id"],
            "maxProperties": 2
        }
    ]);
    let mut request = schema(
        json!({
            "id":project,
            "revision":text("Exact revision from get_project_composition."),
            "dry_run":{"type":"boolean","default":true,"description":"Preview without writing. Repeat with false to save. New ids in a preview are temporary."},
            "subtitle_style":super::subtitle_style::schema(),
            "graphic_template":super::graphics::schema(),
            "explain":explainer_schema(),
            "edits":{"type":"array","maxItems":MAX_EDITS,"items":edit}
        }),
        &["id", "revision"],
    );
    request["if"] = json!({"anyOf":[{"required":["subtitle_style"]},{"required":["graphic_template"]},{"required":["explain"]}]});
    request["not"] = json!({"required":["explain"],"anyOf":[{"required":["edits"]},{"required":["subtitle_style"]},{"required":["graphic_template"]}]});
    request["else"] = json!({"required":["edits"],"properties":{"edits":{"minItems":1}}});
    vec![
        (
            "cut_project_ranges",
            "Cut the saved main track using [from_frame, from_frame + duration_frames) on the ORIGINAL get_project_composition snapshot, within main_duration_frames. keep concatenates in supplied order (repeat or overlap for replay); remove deletes the union; split cuts at both edges without deleting anything. Timed items follow retained footage. Leave at least 0.1s per new clip and at most 500 clips. Returns clips, their edited_ids in order and the first page of items. Reinspect on stale revision.".into(),
            schema(json!({
                "id":project,
                "revision":text("Exact revision from get_project_composition."),
                "dry_run":{"type":"boolean","default":true,"description":"Preview without writing. Repeat with false to save. New ids in a preview are temporary."},
                "mode":{"type":"string","enum":["keep","remove","split"]},
                "snap_dialogue":{"type":"boolean","default":false,"description":"For keep/remove only. Move edges inside visible subtitles to the nearest whole-line boundary. Inspect applied_ranges in original project frames in a dry run first."},
                "ranges":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":schema(json!({
                    "from_frame":{"type":"integer","minimum":0,"maximum":u32::MAX},
                    "duration_frames":{"type":"integer","minimum":1,"maximum":u32::MAX}
                }), &["from_frame","duration_frames"])}
            }), &["id","revision","mode","ranges"]),
        ),
        (
            "get_project_composition",
            "Inspect a saved project's revision, render fps, dimensions, durations, clips, subtitle_style and timed items. Style uses 1920×1080 script units, ASS keypad alignment and inverse alpha (0 opaque, 255 transparent); source=default means export defaults. Frame spans are [from_frame, from_frame + duration_frames); hidden items are trimmed away. Raw start/end values are anchor material seconds. Items are paged in overlay (bottom first), audio, then subtitle order.".into(),
            schema(json!({
                "id":project,
                "offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_PAGE,"default":100}
            }), &["id"]),
        ),
        (
            "edit_project_composition",
            "Atomically edit a saved project. Supply explain alone for an editable full-screen cutaway over existing footage, or graphic_template, subtitle_style and/or edits. Assign text and decorative sticker roles for consistent layouts. Switching graphic_template alone reapplies all tagged layers; inspect get_project_composition for their new fields. Update clips first, then timed items. Add and retime need duration_frames plus one of from_frame, from_subtitle or from_edit. Edit each id once. Returns edited_ids in request order (generated layer order for explain) and explicitly edited items. Inspect again on stale revision.".into(),
            request,
        )
    ]
    .into_iter()
    .chain(super::rhythm::definitions())
    .collect()
}
