//! The same payload creates a scene illustration and edits a saved sticker.
use super::{json, schema, Value};

pub(super) fn definition() -> Value {
    let label = json!({"type":"string","minLength":1,"maxLength":8});
    let position = json!({"type":"number","minimum":40,"maximum":960});
    let fraction = json!({"type":"number","minimum":0,"maximum":1});
    let point = schema(
        json!({
            "x":position,"y":position,"label":label,"at":fraction
        }),
        &["x", "y"],
    );
    let route = schema(
        json!({
            "points":{"type":"array","minItems":2,"maxItems":8,"items":point,
                "description":"Space labels apart. For timed waypoints set at on ALL points increasing from 0 to 1, otherwise travel by distance."},
            "curve":{"type":"string","enum":["smooth","straight"]},
            "marker":{"type":"string","enum":["packet","dot","arrow"]},
            "trail":{"type":"boolean"},"glow":{"type":"boolean"}
        }),
        &["points"],
    );
    let data = schema(
        json!({
            "label":label,"value":{"type":"number","minimum":0,"maximum":99999,"description":"Up to two decimal places."}
        }),
        &["label", "value"],
    );
    let chart = schema(
        json!({
            "style":{"type":"string","enum":["bars","rank","line","progress","metrics"]},
            "items":{"type":"array","minItems":1,"maxItems":6,"items":data,
                "description":"progress: one value (max defaults to 100); metrics: 1–4; otherwise 2–6."},
            "unit":{"type":"string","maxLength":4},
            "max":{"type":"number","exclusiveMinimum":0,"maximum":99999,"description":"At least the largest value. Up to two decimal places."}
        }),
        &["style", "items"],
    );
    let step = schema(
        json!({
            "label":label,"detail":{"type":"string","minLength":1,"maxLength":16}
        }),
        &["label", "detail"],
    );
    let sequence = schema(
        json!({
            "style":{"type":"string","enum":["compare","timeline","steps","profile","replay"]},
            "items":{"type":"array","minItems":1,"maxItems":4,"items":step,
                "description":"compare: two; profile: one; otherwise 2–4. Single-line input, automatic wrapping."}
        }),
        &["style", "items"],
    );
    // Avoid expanding a recursive tool schema three times in every prompt.
    // The native decoder validates the full tree, including the shared budget.
    let layer = schema(
        json!({
            "route":route,"chart":chart,"sequence":sequence,
            "group":{"type":"object","description":"Nested group with the same layers format."},
            "start":fraction,"end":fraction,
            "x":{"type":"number","minimum":0,"maximum":900},
            "y":{"type":"number","minimum":0,"maximum":900},
            "size":{"type":"number","minimum":100,"maximum":1000},
            "mask":{"type":"string","enum":["circle","iris","wipe"]},
            "blur":{"type":"number","minimum":0,"maximum":16}
        }),
        &[],
    );
    schema(
        json!({
            "layers":{"type":"array","minItems":1,"maxItems":8,"items":layer,
                "description":"Replaces art/animate. Back to front, one of route/chart/sequence/group per layer. Up to 8 total including groups, 3 levels. Top-left x,y default 0, size 1000, fit parent 1000 square. Parent fractions 0 <= start < end <= 1, hidden before start then hold after end. Default 0..1."}
        }),
        &["layers"],
    )
}
