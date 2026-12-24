//! One graphic system per project. Templates are an editing convenience,
//! not another renderer: write the same fields as a manual editor change.
use super::{Item, STYLES};
use crate::project::{
    timeline_frame, GraphicTemplate, Overlay, OverlayContent, Timeline, GRAPHIC_TEMPLATES,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CardPatch {
    detail: Option<String>,
    icon: Option<native_overlay::cover::CardIcon>,
}

// Only explicit template/role assignments reset typography and opt cards into
// a design. resolve() also visits linked layers on timing and copy edits.
fn assign_design(overlay: &mut Overlay, template: &str, role: &str) {
    if let OverlayContent::Text { element } = &mut overlay.content {
        let Some(fields) = element.as_object_mut() else {
            return; // The regular text validator reports malformed layers.
        };
        fields.remove("tracking");
        fields.remove("emphasis");
        if role != "card" {
            return;
        }
        if !element["card"].is_object() {
            element["card"] = json!({"icon":"none","detail":""});
        }
        element["card"]["design"] = json!(template);
    }
}

// Store the component inside the text element. Once detached, moving, trimming
// or copying the layer must still preserve its appearance and children.
pub(super) fn patch_card(
    element: &mut Value,
    role: Option<&str>,
    patch: Option<CardPatch>,
) -> Result<(), String> {
    if role.is_some_and(|role| role != "card") {
        element.as_object_mut().unwrap().remove("card");
    }
    if let Some(patch) = patch {
        if !element["card"].is_object() {
            return Err("Choose graphic_role=card and a graphic_template first".into());
        }
        if let Some(detail) = patch.detail {
            if detail.chars().count() > 14
                || detail
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err("Card detail needs one line of at most 14 characters".into());
            }
            element["card"]["detail"] = json!(detail.trim());
        }
        if let Some(icon) = patch.icon {
            element["card"]["icon"] = json!(icon);
        }
    }
    Ok(())
}

pub(super) fn schema() -> Value {
    let choices = GRAPHIC_TEMPLATES
        .iter()
        .map(|(id, t)| {
            let limits = ["title", "kicker", "heading", "note"]
                .map(|role| t.slots[role].limit.expect("text slot limit").to_string());
            format!("{id} {}: {} ({})", t.label, t.description, limits.join("/"))
        })
        .collect::<Vec<_>>()
        .join("; ");
    json!({"type":"string","enum":GRAPHIC_TEMPLATES.keys().collect::<Vec<_>>(),
        "description":format!("Choose once per project. Restyles ALL role-tagged graphics, never dialogue, callouts or free layers. Single-line limits for title/kicker/heading/note (characters): {choices}. Omit to keep.")})
}

pub(super) fn assign(
    overlay: &mut Overlay,
    item: &Item,
    new: bool,
    template: Option<&str>,
) -> Result<(), String> {
    let (role, custom, default) = match item {
        Item::Text {
            graphic_role,
            card,
            position,
            font_size,
            tracking,
            emphasis,
            style,
            bold,
            animation,
            keyframes,
            ..
        } => (
            graphic_role,
            position.is_some()
                || font_size.is_some()
                || tracking.is_some()
                || emphasis.is_some()
                || style.is_some()
                || bold.is_some()
                || keyframes.is_some()
                || animation.is_some(),
            if card.is_some() { "card" } else { "note" },
        ),
        Item::Sticker {
            graphic_role,
            position,
            size,
            animation,
            keyframes,
            ..
        } => (
            graphic_role,
            position.is_some() || size.is_some() || animation.is_some() || keyframes.is_some(),
            "sticker",
        ),
        _ => return Ok(()),
    };
    let role = role
        .as_deref()
        .or((new && template.is_some()).then_some(default));
    match (role, template) {
        (Some("free"), _) => overlay.graphic_role = None,
        (Some(_), None) => {
            return Err("Choose a project graphic_template before assigning graphic_role".into())
        }
        (Some(_), _) if custom => return Err(
            "Omit position, style, size, tracking, emphasis, animation and keyframes for template layers or use graphic_role=free"
                .into(),
        ),
        (Some(name), Some(template)) => {
            assign_design(overlay, template, name);
            overlay.graphic_role = Some(name.into());
        }
        // A deliberate manual adjustment releases just this layer. Content,
        // sticker source, flip, and timing changes keep the role.
        (None, _) if custom => overlay.graphic_role = None,
        (None, _) => (),
    }
    Ok(())
}

pub(super) fn apply_text_style(element: &mut Value, name: &str) -> Result<(), String> {
    let style = STYLES.get(name).ok_or("Unknown text style")?;
    for field in ["fill", "stroke", "strokeWidth", "background", "shadow"] {
        element[field] = style[field].clone();
    }
    Ok(())
}

impl GraphicTemplate {
    fn apply(&self, overlay: &mut Overlay, role: &str) -> Result<(), String> {
        if overlay.is_effect() || overlay.is_shape() || overlay.is_motion() {
            return Err("Effects, motion components and vector shapes cannot occupy a decorative sticker slot".into());
        }
        let slot = self
            .slots
            .get(role)
            .ok_or_else(|| format!("Unknown graphic_role: {role}"))?;
        let element = match &mut overlay.content {
            OverlayContent::Text { element } if role != "sticker" => {
                let content = element["content"].as_str().ok_or("Expected text content")?;
                let limit = slot.limit.expect("bundled text slot limit");
                if content.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
                    || content.chars().count() > limit
                {
                    return Err(format!("{role} needs one line of at most {limit} characters; shorten the copy or detach it with graphic_role=free"));
                }
                if role == "card" && element["card"]["design"].is_null() {
                    // Copy/timing edits must leave the legacy plate and palette intact.
                    return Ok(());
                }
                element["font"] = json!("");
                element["fontSize"] = json!(slot.size);
                element["bold"] = json!(true);
                if role == "card" {
                    element["card"]["accent"] = json!(slot.accent);
                    element["align"] = json!("left");
                } else {
                    element["align"] = json!("center");
                }
                apply_text_style(element, slot.style.as_deref().expect("bundled text style"))?;
                element
            }
            OverlayContent::Sticker { element } if role == "sticker" && element.is_object() => {
                if element["src"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("builtin:callout-"))
                {
                    return Err(
                        "A callout follows its target, not the decorative sticker slot".into(),
                    );
                }
                element["size"] = json!(slot.size);
                element
            }
            _ => return Err(format!("Incompatible graphic_role: {role}")),
        };
        element["x"] = json!(slot.x);
        element["y"] = json!(slot.y);
        element["rotation"] = json!(0);
        overlay.animation = slot.animation;
        overlay.keyframes.clear();
        Ok(())
    }
}

pub(super) fn resolve(
    timeline: &mut Timeline,
    changed: &[String],
    switch: bool,
    fps: f64,
) -> Result<usize, String> {
    let Some(name) = timeline.graphic_template.as_deref() else {
        return Ok(0);
    };
    let template = GRAPHIC_TEMPLATES
        .get(name)
        .ok_or("Unknown graphic_template")?;
    let mut count = 0;
    let changed: HashSet<_> = changed.iter().collect();
    for overlay in timeline.tracks.iter_mut().flat_map(|t| &mut t.items) {
        if !switch && !changed.contains(&overlay.id) {
            continue;
        }
        if let Some(role) = overlay.graphic_role.clone() {
            if switch {
                assign_design(overlay, name, &role);
            }
            template
                .apply(overlay, &role)
                .map_err(|e| format!("Overlay {}: {e}", overlay.id))?;
            count += 1;
        }
    }
    // Tracks are independent, but two items in a template slot would occupy
    // the exact same pixels. Adjacent exclusive ends are fine.
    let mut occupied = BTreeMap::new();
    for placed in timeline.placed_overlays() {
        if let Some(role) = placed.overlay.graphic_role.as_deref() {
            let (start, end) = (
                timeline_frame(placed.start, fps),
                timeline_frame(placed.end, fps),
            );
            if start < end {
                let slots = if role == "card" {
                    &["heading", "note", "sticker"][..]
                } else {
                    std::slice::from_ref(&role)
                };
                for &slot in slots {
                    occupied
                        .entry(slot)
                        .or_insert_with(Vec::new)
                        .push((start, end));
                }
            }
        }
    }
    for (role, mut times) in occupied {
        times.sort_unstable();
        if let Some([a, b]) = times.array_windows().find(|[a, b]| a.1 > b.0) {
            return Err(format!("Two {role} layers overlap at frame {}. Start the second at frame {} or later, or choose a different role",b.0,a.1));
        }
    }
    Ok(count)
}
