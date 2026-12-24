//! Reduce only recognized, reloadable tool data. In particular, never infer
//! tool output from user text, or reconstruct calls from the UI's local IDs.

use rig_core::{
    completion::Message,
    message::{AssistantContent, ToolResult, ToolResultContent, UserContent},
    OneOrMany,
};
use serde_json::{json, Value};
use std::collections::HashMap;

const BULKY_BYTES: usize = 2048;
const SAMPLE_BYTES: usize = 120;

#[derive(Default)]
struct Project {
    read_revision: Option<String>,
    rhythm_revision: Option<String>,
    saved: bool,
    raw_timeline: bool,
}

pub(super) fn compact(history: &mut OneOrMany<Message>) {
    // Rig can group parallel results into one message; resumed approvals can
    // have several. Only a subsequent assistant turn proves the batch was seen.
    let mut consumed = false;
    let mut projects = HashMap::new();
    let mut pending = Vec::new();
    for message in history.iter_mut().collect::<Vec<_>>().into_iter().rev() {
        match message {
            Message::User { content } => {
                for part in content.iter_mut() {
                    if let UserContent::ToolResult(result) = part {
                        pending.push(result);
                    }
                }
            }
            Message::Assistant { content, .. } => {
                for result in pending.drain(..) {
                    if let Some(name) = tool_name(content, result) {
                        reduce(name, result, consumed, &mut projects);
                    }
                }
                consumed = true;
            }
            Message::System { .. } => (),
        }
    }
}

fn tool_name<'a>(calls: &'a OneOrMany<AssistantContent>, result: &ToolResult) -> Option<&'a str> {
    // Provider IDs may repeat between turns or even within a parallel batch.
    let mut names = calls.iter().filter_map(|part| match part {
        AssistantContent::ToolCall(call)
            if call.id == result.id && call.call_id == result.call_id =>
        {
            Some(call.function.name.as_str())
        }
        _ => None,
    });
    let name = names.next()?;
    names.all(|other| other == name).then_some(name)
}

fn reduce(
    name: &str,
    result: &mut ToolResult,
    consumed: bool,
    projects: &mut HashMap<i64, Project>,
) {
    let rows = match name {
        "extract_video_frames"
        | "plan_graphic_story"
        | "inspect_material_story"
        | "inspect_archive_range"
        | "preview_project_frames"
        | "get_recording_screenshot"
        | "get_video_cover" => {
            if consumed {
                omit_images(name, result);
            }
            return;
        }
        "get_danmu_record" | "get_material_danmu" => Some("danmu_record"),
        "search_danmu_keywords" => Some("matches"),
        "analyze_danmu_highlights" => Some("highlights"),
        "find_clip_candidates" => Some("candidates"),
        "get_project_composition"
        | "analyze_material_rhythm"
        | "cut_project_ranges"
        | "edit_project_composition"
        | "highlight_danmu"
        | "get_project"
        | "create_project"
        | "set_project_clips"
        | "update_project_info"
        | "update_project_output_settings" => None,
        // This includes subtitle sources, job results, approvals and failures.
        _ => return,
    };
    if result.content.len() != 1 {
        return;
    }
    let ToolResultContent::Text(text) = result.content.first_mut() else {
        return;
    };
    let bulky = consumed && text.text.len() > BULKY_BYTES;
    if rows.is_some() && !bulky {
        return;
    }
    let Ok(mut output) = serde_json::from_str::<Value>(&text.text) else {
        return;
    };
    if output.get("error").is_some() {
        return;
    }
    // Even a small or current view can supersede a large historical one.
    let reload = match rows {
        Some(key) => sample_rows(key, &mut output).map(|()| name),
        None => superseded(name, &mut output, projects),
    };
    let Some(reload) = reload.filter(|_| bulky) else {
        return;
    };
    output["details_omitted"] = json!(true);
    output["reload"] = json!(reload);
    let receipt = output.to_string();
    if receipt.len() < text.text.len() {
        text.text = receipt;
    }
}

fn sample_rows(key: &str, output: &mut Value) -> Option<()> {
    let rows = output.get_mut(key)?.as_array_mut()?;
    let count = rows.len();
    if key != "candidates" {
        rows.truncate(3);
    }
    for row in rows {
        let fields = row.as_object_mut()?;
        if key == "candidates" {
            // Keep dialogue through the end of the passage, not just the
            // opening line. Reaction counts suffice after the first read.
            fields.remove("comments");
            continue;
        }
        fields.remove("sample_comments");
        for key in ["content", "keyword"] {
            let Some(Value::String(line)) = fields.get_mut(key) else {
                continue;
            };
            if line.len() > SAMPLE_BYTES {
                line.truncate(line.floor_char_boundary(SAMPLE_BYTES));
                line.push('…');
            }
        }
    }
    output["original_count"] = json!(count);
    Some(())
}

fn superseded(
    name: &str,
    output: &mut Value,
    projects: &mut HashMap<i64, Project>,
) -> Option<&'static str> {
    if let Some(project) = output.get_mut("project") {
        let recent = projects.entry(project["id"].as_i64()?).or_default();
        let fields = project.as_object_mut()?;
        if !fields.contains_key("timeline") {
            return None;
        }
        let old = recent.raw_timeline || recent.read_revision.is_some();
        recent.raw_timeline = true;
        if old {
            fields.remove("timeline");
            return Some("get_project");
        }
        return None;
    }
    let revision = output["revision"].as_str()?;
    let recent = projects.entry(output["id"].as_i64()?).or_default();
    let reload = match name {
        // Keep all pages and clip-specific analyses for the newest revision.
        // A write may only return changed items; it cannot replace a full read.
        "get_project_composition" | "analyze_material_rhythm" => {
            let (last, reload) = if name == "get_project_composition" {
                (&mut recent.read_revision, "get_project_composition")
            } else {
                (&mut recent.rhythm_revision, "analyze_material_rhythm")
            };
            if last.get_or_insert_with(|| revision.to_owned()).as_str() == revision {
                return None;
            }
            reload
        }
        "cut_project_ranges" | "edit_project_composition" | "highlight_danmu" => {
            let old = recent.saved || recent.read_revision.is_some();
            if !output["dry_run"].as_bool()? {
                recent.saved = true;
            }
            if !old {
                return None;
            }
            "get_project_composition"
        }
        _ => return None,
    };
    // Keep receipts and quality counts, not dialogue from superseded cuts.
    // Never suggest repeating a write to reload history.
    if let Some(edit) = output
        .pointer_mut("/quality_checks/editorial")
        .and_then(Value::as_object_mut)
    {
        edit.remove("cut_dialogue");
    }
    let fields = output.as_object_mut()?;
    for key in [
        "clips",
        "items",
        "comments",
        "strong_intervals",
        "quiet_intervals",
        "audio_cuts",
    ] {
        fields.remove(key);
    }
    Some(reload)
}

fn omit_images(name: &str, result: &mut ToolResult) {
    let mut images = 0;
    let mut metadata = None;
    for part in result.content.iter() {
        match part {
            ToolResultContent::Image(_) => images += 1,
            ToolResultContent::Text(text) => {
                let Ok(Value::Object(fields)) = serde_json::from_str(&text.text) else {
                    return;
                };
                if metadata.replace(fields).is_some() {
                    return;
                }
            }
        }
    }
    if images != 0 {
        let mut receipt = Value::Object(metadata.unwrap_or_default());
        receipt["images_omitted"] = json!(images);
        receipt["reload"] = json!(name);
        result.content = OneOrMany::one(ToolResultContent::text(receipt.to_string()));
    }
}
