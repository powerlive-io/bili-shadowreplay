use super::super::{schema, text};
use super::{MAX_EDITS, MAX_PAGE, STYLES};
use crate::project::MAX_VOLUME;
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
    json!({"oneOf":[
        variant("clip", json!({
            "index":{"type":"integer","minimum":0,"description":"Move to this zero-based index."},
            "source_start_frame":source,"volume":volume
        }), "Update only. Set duration_frames to trim length; otherwise keep the out point. Anchored items follow the clip; trims can hide them."),
        variant("text", json!({
            "text":content,"position":position,
            "font_size":{"type":"integer","minimum":12,"maximum":800},
            "bold":{"type":"boolean"},"style":style_schema()
        }), "Timed lettering. Defaults to centered, 120px, bold, white with a dark outline."),
        variant("sticker", json!({
            "sticker_id":text("Required on add. Built-in sticker (e.g. builtin:1f600) or imported sticker id, optionally prefixed custom:. Never a URL or path."),
            "position":position,"size":{"type":"integer","minimum":24,"maximum":1600},
            "flip":{"type":"boolean","description":"Mirror horizontally."}
        }), "Timed sticker, centered by default; size is the longer side, default 280px."),
        variant("video", json!({
            "material_id":material,"source_start_frame":source,"volume":volume,
            "position":position,"width":{"type":"number","minimum":16,"maximum":7680},
            "opacity":{"type":"number","minimum":0,"maximum":1}
        }), "Picture-in-picture. Add requires material_id. Defaults to 640px wide at bottom right, original sound, opaque."),
        variant("audio", json!({
            "audio_id":{"type":"integer","minimum":1,"description":"Audio library file id."},
            "material_id":material,"source_start_frame":source,"volume":volume,
            "fade_in_frames":{"type":"integer","minimum":0},"fade_out_frames":{"type":"integer","minimum":0}
        }), "Add with exactly one of audio_id or material_id. Combined fades must fit the duration."),
        variant("subtitle", json!({"text":content}), "One subtitle cue within one clip. Split at cuts."),
        variant("zoom", json!({
            "scale":{"type":"number","minimum":1.05,"maximum":2},
            "focus_x":{"type":"number","minimum":0,"maximum":1},
            "focus_y":{"type":"number","minimum":0,"maximum":1}
        }), "Add only. Brief punch-in on one playing clip. Supply scale (e.g. 1.3) and optional normalized focus (default center, clamped to edges). Creates an editable, synchronized muted video item.")
    ]})
}

pub(in crate::mcp::workflow) fn definitions() -> Vec<(&'static str, String, Value)> {
    let project = json!({"type":"integer","description":"Project id."});
    let mut edit = schema(
        json!({
            "op":{"type":"string","enum":["add","update","remove"]},
            "id":text("Existing clip or timed item id, required only for update and remove. Remove takes only op and id; clips cannot be removed."),
            "from_frame":{"type":"integer","minimum":0,"description":"Zero-based project frame on the main track, not clip-relative. Not used for clips."},
            "duration_frames":{"type":"integer","minimum":1,"description":"0.1s to 24h for timed items. End is exclusive. Non-subtitle layers can extend over later clips or black."},
            "item":item_schema()
        }),
        &["op"],
    );
    edit["oneOf"] = json!([
        {
            "properties": { "op": { "enum": ["add"] } },
            "required": ["from_frame", "duration_frames", "item"],
            "not": { "required": ["id"] }
        },
        {
            "properties": { "op": { "enum": ["update"] } },
            "required": ["id", "item"]
        },
        {
            "properties": { "op": { "enum": ["remove"] } },
            "required": ["id"],
            "maxProperties": 2
        }
    ]);
    vec![
        (
            "cut_project_ranges",
            "Cut the saved main track using [from_frame, from_frame + duration_frames) on the ORIGINAL get_project_composition snapshot, within main_duration_frames. keep concatenates in supplied order (repeat or overlap for replay); remove deletes the union; split cuts at both edges without deleting anything. Timed items follow retained footage. Leave at least 0.1s per new clip and at most 500 clips. Returns clips, their edited_ids in order and the first page of items. Reinspect on stale revision.".into(),
            schema(json!({
                "id":project,
                "revision":text("Exact revision from get_project_composition."),
                "dry_run":{"type":"boolean","default":true,"description":"Preview without writing. Repeat with false to save. New ids in a preview are temporary."},
                "mode":{"type":"string","enum":["keep","remove","split"]},
                "ranges":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":schema(json!({
                    "from_frame":{"type":"integer","minimum":0,"maximum":u32::MAX},
                    "duration_frames":{"type":"integer","minimum":1,"maximum":u32::MAX}
                }), &["from_frame","duration_frames"])}
            }), &["id","revision","mode","ranges"]),
        ),
        (
            "get_project_composition",
            "Inspect a saved project's revision, render fps, dimensions, durations, clips and timed items. Frame spans are [from_frame, from_frame + duration_frames); hidden items are trimmed away. Raw start/end values are anchor material seconds. Items are paged in overlay (bottom first), audio, then subtitle order.".into(),
            schema(json!({
                "id":project,
                "offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_PAGE,"default":100}
            }), &["id"]),
        ),
        (
            "edit_project_composition",
            "Atomically edit the saved composition, not an open editor. Update clips first, then add/update/remove timed items. Add and update require item.kind; add and retime require both from_frame and duration_frames. All frames use the project's fps after clip edits. Omitted fields stay unchanged. Edit each id once. Returns clips, edited_ids in request order and affected items. Inspect again on stale revision.".into(),
            schema(json!({
                "id":project,
                "revision":text("Exact revision from get_project_composition."),
                "dry_run":{"type":"boolean","default":true,"description":"Preview without writing. Repeat with false to save. New ids in a preview are temporary."},
                "edits":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":edit}
            }), &["id","revision","edits"]),
        )
    ]
    .into_iter()
    .chain(super::rhythm::definitions())
    .collect()
}
