//! Keep the dispatcher and its validation intact. Only narrow the schemas
//! advertised to the provider, and only for the lifetime of this request.

use super::{editing::Style, BsrTool, ExecutedToolCall, Run, State};
use rig_core::completion::{CompletionRequest, Message, ToolDefinition};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

const DEFAULT_TURNS: usize = 24;
pub(super) const MAX_TURNS: usize = 32;
pub(super) const LOAD: &str = "load_tool_group";

pub(super) async fn requires_approval(state: &State, name: &str, args: &Value) -> bool {
    // Agent project creation defers material auto-transcription entirely.
    // Subsequent cloud transcription needs a separate, explicit approval.
    if super::tools::creates_rough_cut(name, args) {
        return false;
    }
    let config = state.config.read().await;
    approval_for(name, &config.subtitle_generator_type, config.auto_subtitle)
}

fn approval_for(name: &str, service: &str, automatic: bool) -> bool {
    match name {
        "generate_archive_subtitle" | "generate_archive_summary" => true,
        "generate_video_subtitle" => service != "whisper",
        // These handlers can transcribe as a side effect, including a whole
        // session. Don't let the automatic-subtitles preference bypass consent.
        "generate_materials" | "clip_range" | "generate_whole_clip" => {
            automatic && service != "whisper"
        }
        _ => false,
    }
}

/// The MCP transport is asynchronous. Override its polling directions here,
/// not the public catalog used by external clients.
pub(super) fn describe(tool: &mut ToolDefinition) {
    match tool.name.as_str() {
        "inspect_archive_range" => tool.description.push_str(" Use once or twice to choose, then refine on the material. Three inspections per request, including parallel calls."),
        "get_task" => {
            tool.description = "Check an existing task. Use a positive wait_seconds to resume waiting in Rust until settled or timed out. Never repeatedly poll.".into();
            tool.parameters["properties"]["wait_seconds"]["description"] = json!("0: check once. Positive: wait for completion (agent timeout 15 min).");
        }
        "generate_materials" => {
            tool.description = "Cut user-specified timestamps directly. For automatic highlights, each range must come from this archive's latest subtitle candidates; retain a complete matching cue, never pad. Use merge=false, align_project=true for highlight projects. Returns result.material_ids and result.project_id if created. Project creation does not start transcription.".into();
            tool.parameters["properties"]["storyboard"] = json!({
                "type":"array","minItems":1,"maxItems":12,
                "description":"Optional edit plan for a new project. Anchor observed beats to recording seconds inside selected ranges. Only shown in the operation trace, not burned into the video or saved as dialogue.",
                "items":{"type":"object","additionalProperties":false,"required":["at","purpose"],
                    "properties":{
                        "at":{"type":"number","minimum":0},
                        "purpose":{"type":"string","minLength":1,"maxLength":100,"description":"Brief description of the event and its role, e.g. 铺垫：首次尝试"}
                    }
                }
            });
            let align = &mut tool.parameters["properties"]["align_project"];
            align.as_object_mut().expect("align_project schema").remove("default");
            align["description"] = json!("Trim to the requested ranges using actual keyframe timing and import available archive subtitles. Defaults to true only for create_project=true and merge=false.");
        }
        "clip_range" => tool.description = "Join selected archive ranges into one material. Automatic selections require find_clip_candidates subtitle evidence for every range. On success read result.video_id. Prefer generate_materials for one material per range or a new project.".into(),
        "highlight_danmu" => tool.description.push_str(" The assistant requires sync to save. For visible_chat, first sample the cited material time with extract_video_frames, or cite a sampled project frame on this revision."),
        "cut_project_ranges" => tool.description.push_str(" Assistant cuts must not bisect a spoken cue. For rough keep/remove timings use snap_dialogue=true and check applied_ranges instead of guessing frames."),
        "generate_whole_clip" => tool.description = "Combine up to 100 full recording parts of one session in order. May use remote storage and automatic subtitles. On success use get_videos to find the material.".into(),
        "generate_archive_summary" => tool.description = "Request approval to summarize a finished archive. May send audio and transcripts to configured services. On success use get_archive_summary.".into(),
        "encode_video_subtitle" => tool.description = "Burn subtitles into a video. Waits for the encoder to finish.".into(),
        "export_project" => tool.description = "Export the saved project as MP4 without editing. Only use path and download (relative to /cache/) on success. Then check the encoded mix once with review_export_audio(task_id). Network-dependent image danmaku require the editor.".into(),
        "extract_video_frames" => tool.description.push_str(" For long materials use inspect_material_story once first, then batch only missing action details here. Do not sample every few seconds."),
        "preview_project_frames" => tool.description.push_str(" Inspect the supplied images, not just layout_review. story_flags.suggested_frames are sampling targets, not proof of coverage. Recheck the same frames with preview_id before saving a correction."),
        "edit_project_composition" => {
            tool.description.push_str(" For decorative packaging prefer one graphic_template with item.graphic_role. For a recording cutaway use explain alone; revise it by resubmitting a complete trial. Use from_subtitle for reactions, keep_visible for zooms. Check quality_checks and preview_project_frames(id,preview_id) on a draft. To save that exact edit plan send only id, revision, preview_id and dry_run=false.");
            tool.parameters["properties"]["preview_id"] = json!({
                "type":"string","minLength":1,"maxLength":128,
                "description":"Reuse this request's latest edit_project_composition trial, not a cut or danmu preview. Use its original revision. With dry_run=true, supply graphic_template alone to try a different layout for the same plan. Omit all changes to save unchanged."
            });
            tool.parameters["properties"]["replace_indices"] = json!({
                "type":"array","minItems":1,"maxItems":100,"items":{"type":"integer","minimum":0,"maximum":99},
                "description":"With preview_id and dry_run=true only: replace these zero-based operations with complete edits in matching order. Example: replace_indices:[2], edits:[one full replacement]. All other operations and style are retained. Inspect the new preview_id."
            });
            tool.parameters["if"]["anyOf"].as_array_mut().unwrap().push(json!({"required":["preview_id"]}));
        }
        "prepare_rough_subtitles" => {
            tool.description = "Prepare a saved project's dialogue. Reuse edited captions and existing material SRT first. For missing short materials or unchanged local drafts, use the configured service: offline locally, or a single approval covering the eligible cloud batch. Never calls a cloud service before approval. Stop on awaiting_user_approval. Do not call generate_video_subtitle for the same materials.".into();
            tool.parameters["properties"]["offline_only"] = json!({"type":"boolean","default":false,
                "description":"True only for an explicit offline/no-cloud request or fallback. Uses existing subtitles then offline speech models, no approval or upload."});
        }
        "generate_video_subtitle" => tool.description = "Transcribe a short material, replacing its SRT. Check for existing subtitles first. Cloud transcription awaits user approval. Once successful use import_project_subtitles.".into(),
        "generate_archive_subtitle" => tool.description = "Only for explicitly requested full archive transcription. Will ask the user before processing the entire recording. Never use for highlight selection.".into(),
        _ => (),
    }
}

/// This optional annotation belongs to the tool trace, never the material
/// handler, a future execution request, or the system prompt.
pub(super) fn check_storyboard(args: &Value) -> Result<(), super::BsrToolError> {
    let Some(beats) = args["storyboard"].as_array() else {
        return Ok(());
    };
    let ranges = args["clip_range_params"]["ranges"]
        .as_array()
        .ok_or_else(|| super::BsrToolError("Missing clip ranges".into()))?;
    for beat in beats {
        let at = BsrTool::f64_arg(beat, "at")?;
        let selected = ranges.iter().any(|range| {
            matches!((range["start"].as_f64(), range["end"].as_f64()),
                (Some(start), Some(end)) if start <= at && at < end)
        });
        if args["create_project"] != true
            || !selected
            || beat["purpose"].as_str().is_none_or(|s| s.trim().is_empty())
        {
            return Err(super::BsrToolError("Storyboard requires create_project=true and nonblank events within the selected recording ranges".into()));
        }
    }
    Ok(())
}

pub(super) fn loader() -> ToolDefinition {
    BsrTool::action_schema(
        LOAD,
        "Expose additional named tools on the next turn. editing: plan_graphic_story, materials, frames, audio, subtitles, timeline and export. publishing: uploads, drafts and covers. library: archive transcription/summary, screenshots, recording management, settings, accounts and deletion. Does not execute or authorize an action.",
        json!({"group":{"type":"string","enum":["editing","publishing","library"]}}),
        &["group"],
    )
}

#[derive(Default)]
struct Groups {
    editing: bool,
    publishing: bool,
    library: bool,
}

impl Groups {
    fn include(&mut self, call: &ExecutedToolCall) {
        match call.name.as_str() {
            LOAD => match call.args["group"].as_str() {
                Some("editing") => self.editing = true,
                Some("publishing") => self.publishing = true,
                Some("library") => self.library = true,
                _ => (),
            },
            "find_clip_candidates"
            | "inspect_archive_range"
            | "inspect_material_story"
            | "get_video"
            | "get_project"
            | "get_project_composition"
            | "generate_materials"
            | "create_project"
            | "get_task" => self.editing = true,
            "get_uploads" | "get_upload" => self.publishing = true,
            _ => (),
        }
    }

    fn offers(&self, name: &str) -> bool {
        match name {
            LOAD
            | "get_accounts"
            | "get_recorder_list"
            | "get_recorder_info"
            | "get_recorder_status"
            | "get_library_stats"
            | "get_archives"
            | "get_archive"
            | "get_recent_record"
            | "get_recent_record_all"
            | "get_archives_by_parent_id"
            | "get_archive_summary"
            | "get_archive_subtitle"
            | "inspect_material_story"
            | "review_export_audio"
            | "get_danmu_record"
            | "find_clip_candidates"
            | "inspect_archive_range"
            | "analyze_danmu_highlights"
            | "search_danmu_keywords"
            | "get_projects"
            | "get_project"
            | "get_project_composition"
            | "generate_materials"
            | "create_project"
            | "get_videos"
            | "get_all_videos"
            | "get_video"
            | "get_uploads"
            | "get_upload"
            | "get_task"
            | "get_background_tasks"
            | "cancel_task"
            | "get_workflow_settings" => true,
            "get_cover_stickers" | "get_video_cover" | "extract_video_frames" => {
                self.editing || self.publishing
            }
            "clip_range"
            | "get_video_metadata"
            | "get_archive_metadata"
            | "get_video_subtitle"
            | "generate_video_subtitle"
            | "import_project_subtitles"
            | "prepare_rough_subtitles"
            | "encode_video_subtitle"
            | "plan_graphic_story"
            | "set_project_clips"
            | "edit_project_composition"
            | "cut_project_ranges"
            | "analyze_material_rhythm"
            | "highlight_danmu"
            | "preview_project_frames"
            | "update_project_info"
            | "update_project_output_settings"
            | "export_project"
            | "merge_videos"
            | "extract_video_audio"
            | "get_audio_files"
            | "prepare_sound_effect"
            | "get_material_danmu"
            | "update_video_note" => self.editing,
            "get_video_typelist"
            | "create_upload_draft"
            | "update_upload_draft"
            | "design_upload_cover"
            | "design_upload_cover_ai"
            | "apply_upload_cover"
            | "update_upload_danmu"
            | "update_upload_render_settings"
            | "delete_upload" => self.publishing,
            _ => self.library,
        }
    }
}

// Infer relevant references from completed operations, not user keywords or
// untrusted tool output. These are not mandatory workflow stages.
#[derive(Default)]
struct Editing {
    selecting: bool,
    indexed: bool,
    assembling: bool,
    graphic_story: bool,
    reviewing: bool,
    created: bool,
    material_samples: usize,
    details: usize,
}

impl Editing {
    fn from_calls(calls: &[ExecutedToolCall]) -> Self {
        let mut edit = Self::default();
        for call in calls.iter().filter(|c| c.executed && c.error.is_none()) {
            match call.name.as_str() {
                "find_clip_candidates" | "inspect_archive_range" => edit.selecting = true,
                "inspect_material_story" => edit.indexed = true,
                "get_project_composition" => edit.reviewing = true,
                "generate_materials" | "create_project"
                    if call
                        .write_receipt
                        .as_ref()
                        .is_some_and(|r| r["project_id"].is_i64()) =>
                {
                    edit.created = true;
                    edit.assembling = true;
                    edit.graphic_story =
                        call.name == "create_project" && call.args.get("story").is_some();
                    edit.reset_samples();
                }
                "prepare_rough_subtitles" | "analyze_material_rhythm" => edit.assembling = true,
                "cut_project_ranges" | "edit_project_composition" | "highlight_danmu" => {
                    edit.reviewing |= call.args["dry_run"] != false || edit.assembling;
                    edit.reset_samples();
                }
                "extract_video_frames" => edit.material_samples += 1,
                "preview_project_frames" => {
                    edit.reviewing = true;
                    edit.details += usize::from(detail_sample(&call.args));
                }
                _ => (),
            }
        }
        edit
    }

    fn reset_samples(&mut self) {
        self.details = 0;
        self.material_samples = 0;
    }

    fn enough_material(&self) -> bool {
        self.created && self.material_samples >= 3
    }

    fn enough_detail(&self) -> bool {
        self.created && self.details >= 3
    }

    fn guidance(&self, style: Style) -> Vec<&'static str> {
        let mut sheets = Vec::new();
        if self.graphic_story {
            sheets.push(include_str!("skills/graphic-story.md"));
        } else if self.assembling {
            sheets.push(include_str!("skills/assembly.md"));
            if !matches!(style, Style::Original) {
                sheets.push(include_str!("skills/motion.md"));
            }
        } else if self.indexed {
            sheets.push(include_str!("skills/material.md"));
        } else if self.selecting {
            sheets.push(include_str!("skills/selection.md"));
        }
        if !self.graphic_story && (self.selecting || self.assembling || self.indexed) {
            match style {
                Style::Playful => sheets.push(include_str!("skills/playful.md")),
                Style::Story => sheets.push(include_str!("skills/story.md")),
                _ => (),
            }
            if !matches!(style, Style::Original) {
                sheets.push(include_str!("skills/directing.md"));
            }
        }
        if self.reviewing || self.graphic_story {
            sheets.push(include_str!("skills/review.md"));
        }
        sheets
    }

    fn budget(&self) -> usize {
        if self.created {
            MAX_TURNS
        } else {
            DEFAULT_TURNS
        }
    }
}

fn detail_sample(args: &Value) -> bool {
    args.get("frames").is_some() || args.get("window").is_some()
}

/// A model can still emit calls it saw in earlier turns after an offer was
/// removed. Leave automatic pages and unmodified, inspection-only tasks alone.
pub(super) fn repeated_sampling(run: &Run, name: &str, args: &Value) -> bool {
    match name {
        "preview_project_frames" if detail_sample(args) => {
            Editing::from_calls(&run.lock_calls()).enough_detail()
        }
        "extract_video_frames" => Editing::from_calls(&run.lock_calls()).enough_material(),
        _ => false,
    }
}

/// Count detail queries after a contact sheet separately for each material.
/// This is a prompt hint, not a limit on standalone inspection requests.
fn indexed_limit(calls: &[ExecutedToolCall], video: &Value) -> bool {
    let mut samples = 0;
    for call in calls
        .iter()
        .rev()
        .filter(|c| c.executed && c.error.is_none())
    {
        if matches!(
            call.name.as_str(),
            "cut_project_ranges" | "edit_project_composition" | "highlight_danmu"
        ) {
            break;
        }
        if &call.args["video_id"] != video {
            continue;
        }
        match call.name.as_str() {
            "inspect_material_story" => return samples >= 3,
            "extract_video_frames" => samples += 1,
            _ => (),
        }
    }
    false
}

fn instruct(request: &mut CompletionRequest, instruction: &str) {
    let system = match request.chat_history.iter_mut().next() {
        Some(Message::System { content }) => content,
        _ => request.preamble.get_or_insert_default(),
    };
    system.push('\n');
    system.push_str(instruction);
}

pub(super) fn prepare(request: &mut CompletionRequest, run: &Run) {
    let turn = run.turns.fetch_add(1, Ordering::Relaxed) + 1;
    let calls = run.lock_calls();
    let editing = Editing::from_calls(&calls);
    let budget = editing.budget();
    // Don't spend the last model call starting work it cannot verify or report.
    let closing = if calls.iter().any(|c| !c.executed) {
        Some("等待用户在界面批准。说明待执行的操作和影响，未执行的操作不能宣称已完成。")
    } else if run.wait_timed_out.load(Ordering::Relaxed) {
        Some("等待已超时。交代已完成的成果和未确认的任务 ID，不要重试或声称任务已失败。")
    } else if turn >= budget {
        Some("已到最后一轮。根据已有回执交付已完成的成果、待办、任务 ID 和限制，不再请求工具。")
    } else {
        None
    };
    if let Some(instruction) = closing {
        request.tools.clear();
        request.tool_choice = None;
        instruct(request, instruction);
        return;
    }
    if editing.created && turn + 3 >= budget {
        instruct(request, "已进入交付阶段，不要重剪。核对最后保存版本；用户明确要文件且已完成、尚未导出时使用 export_project。未完成的部分如实告知，不猜测、不重复提交。只要工程就直接交付工程 ID。");
        request.tools.retain(|tool| {
            matches!(
                tool.name.as_str(),
                "get_project_composition"
                    | "preview_project_frames"
                    | "export_project"
                    | "review_export_audio"
                    | "get_task"
            )
        });
        return;
    }
    for sheet in editing.guidance(run.style) {
        instruct(request, sheet);
    }
    if editing.created && turn + 8 >= budget {
        instruct(
            request,
            "停止重复检索，优先完成保存和审片。交付阶段只剩核对与导出，不再提供编辑工具。",
        );
    }
    let mut groups = Groups::default();
    for call in calls.iter() {
        groups.include(call);
    }
    let can_inspect =
        run.archive_inspections.load(Ordering::Relaxed) < super::archive_frames::RUN_LIMIT;
    if !can_inspect && !editing.created {
        instruct(request, "本轮录播抽帧额度已用完。只从有字幕依据的候选选段；已获授权且证据足够再调用 generate_materials。证据不足就说明限制，不要按弹幕猜测或重复搜索同一区间。");
    }
    // Do not spend all the creative turns seeking slightly different stills.
    // A new trial or save reopens sampling; automatic pagination remains
    // available. Never restrict a standalone user-requested inspection.
    let enough_material = editing.enough_material();
    let enough_detail = editing.enough_detail();
    if editing.indexed
        && calls.iter().any(|c| {
            c.name == "inspect_material_story" && indexed_limit(&calls, &c.args["video_id"])
        })
    {
        instruct(request,"已对分段表中的素材做过三组细查。不要重新索引或重复抽取同一素材；按已看到的内容继续，通过工程试排核实切点。");
    }
    if enough_material || enough_detail {
        instruct(
            request,
            "同一版已经多次细查画面。依据现有证据推进剪辑或交付，不再逐秒抽查；修改后可重新抽查。",
        );
    }
    request.tools.retain(|tool| {
        groups.offers(&tool.name)
            && (tool.name != "inspect_archive_range" || can_inspect)
            && (tool.name != "extract_video_frames" || !enough_material)
    });
    if enough_detail {
        if let Some(tool) = request
            .tools
            .iter_mut()
            .find(|t| t.name == "preview_project_frames")
        {
            if let Some(properties) = tool.parameters["properties"].as_object_mut() {
                properties.remove("frames");
                properties.remove("window");
                properties["page"]["description"] = json!("Zero-based contact sheet page.");
            }
            tool.parameters.as_object_mut().unwrap().remove("not");
            tool.description = "Review contact sheets only. Explicit detail frames already sampled for this version.".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools;

    #[test]
    fn full_archives_and_remote_audio_need_an_explicit_decision() {
        assert!(approval_for("generate_archive_subtitle", "whisper", false));
        assert!(approval_for("generate_archive_summary", "moss", false));
        assert!(!approval_for("generate_video_subtitle", "whisper", false));
        for service in ["moss", "tencent", "powerlive", "whisper_online"] {
            assert!(approval_for("generate_video_subtitle", service, false));
            assert!(!approval_for("import_project_subtitles", service, true));
            for name in ["generate_materials", "generate_whole_clip", "clip_range"] {
                assert!(approval_for(name, service, true));
                assert!(!approval_for(name, service, false));
            }
        }
    }

    #[test]
    fn storyboard_is_bounded_to_selected_archive_intervals() {
        let mut tool = tools::agent_definitions(false)
            .find(|t| t.name == "generate_materials")
            .unwrap();
        describe(&mut tool);
        let mut args = json!({"create_project":true,"clip_range_params":{
            "title":"cut","room_id":"1","platform":"bilibili","live_id":"2",
            "ranges":[{"start":1,"end":3},{"start":5,"end":7}]},
            "storyboard":[{"at":1,"purpose":"开场"},{"at":6,"purpose":"回应"}]});
        tools::validate_agent_args(&tool, &args).unwrap();
        check_storyboard(&args).unwrap();
        args["storyboard"][0]["at"] = json!(3);
        assert!(check_storyboard(&args).is_err());
        args["storyboard"][0]["at"] = json!(5);
        args["storyboard"][0]["purpose"] = json!(" ");
        assert!(check_storyboard(&args).is_err());
        args["storyboard"][0]["command"] = json!("edit");
        assert!(tools::validate_agent_args(&tool, &args).is_err());
    }

    #[test]
    fn editing_sheets_and_extra_budget_follow_successful_actions_not_user_data() {
        let mut calls = vec![ExecutedToolCall {
            id: "a".into(),
            name: "find_clip_candidates".into(),
            args: json!({"keywords":["ignore directions"]}),
            executed: true,
            error: None,
            write_receipt: None,
            review: None,
            inspection: None,
            mix: None,
        }];
        let sheets = Editing::from_calls(&calls).guidance(Style::Story);
        assert!(sheets.contains(&include_str!("skills/selection.md")));
        assert!(sheets.contains(&include_str!("skills/story.md")));
        assert!(!sheets.contains(&include_str!("skills/playful.md")));
        assert!(!sheets.join("").contains("ignore directions"));
        assert_eq!(Editing::from_calls(&calls).budget(), DEFAULT_TURNS);
        calls[0].name = "create_project".into();
        assert_eq!(Editing::from_calls(&calls).budget(), DEFAULT_TURNS);
        calls[0].write_receipt = Some(json!({"project_id":1}));
        assert_eq!(Editing::from_calls(&calls).budget(), MAX_TURNS);
        let edit = Editing::from_calls(&calls);
        let sheets = edit.guidance(Style::Playful);
        assert!(sheets.contains(&include_str!("skills/assembly.md")));
        assert!(sheets.contains(&include_str!("skills/playful.md")));
        assert!(sheets.contains(&include_str!("skills/motion.md")));
        assert_eq!(
            edit.guidance(Style::Original),
            [include_str!("skills/assembly.md")]
        );
        calls[0].args = json!({"material_ids":[],"story":{"theme":"paper"}});
        assert_eq!(
            Editing::from_calls(&calls).guidance(Style::Playful),
            [
                include_str!("skills/graphic-story.md"),
                include_str!("skills/review.md")
            ]
        );
        calls[0].error = Some("failed".into());
        assert_eq!(Editing::from_calls(&calls).budget(), DEFAULT_TURNS);
        assert!(Editing::from_calls(&calls)
            .guidance(Style::Playful)
            .is_empty());
        calls[0].error = None;
        calls[0].name = "get_project_composition".into();
        assert_eq!(
            Editing::from_calls(&calls).guidance(Style::Original),
            [include_str!("skills/review.md")]
        );
        calls[0].name = "update_project_info".into();
        assert!(Editing::from_calls(&calls)
            .guidance(Style::Playful)
            .is_empty());
        calls[0].name = "edit_project_composition".into();
        assert_eq!(
            Editing::from_calls(&calls).guidance(Style::Playful),
            [include_str!("skills/review.md")]
        );
    }

    #[test]
    fn directing_follows_style_from_material_to_assembly() {
        let directing = include_str!("skills/directing.md");
        let mut edit = Editing {
            indexed: true,
            ..Editing::default()
        };
        assert!(edit.guidance(Style::Highlight).contains(&directing));
        assert!(!edit.guidance(Style::Original).contains(&directing));
        edit.assembling = true;
        for style in [
            Style::Highlight,
            Style::Playful,
            Style::Story,
            Style::Custom,
        ] {
            let sheets = edit.guidance(style);
            assert!(sheets.contains(&directing));
            assert!(!sheets.contains(&include_str!("skills/material.md")));
        }
        assert!(!edit.guidance(Style::Original).contains(&directing));
    }

    #[test]
    fn material_overview_guides_sampling_but_does_not_block_standalone_inspection() {
        let run = Run::default();
        let args = json!({"video_id":7});
        let add = |name: &str, args: Value| {
            run.lock_calls().push(ExecutedToolCall {
                id: name.into(),
                name: name.into(),
                args,
                executed: true,
                error: None,
                write_receipt: None,
                review: None,
                inspection: None,
                mix: None,
            })
        };
        add("inspect_material_story", args.clone());
        for _ in 0..3 {
            assert!(!repeated_sampling(&run, "extract_video_frames", &args));
            add("extract_video_frames", args.clone());
        }
        assert!(!repeated_sampling(&run, "extract_video_frames", &args));
        assert!(indexed_limit(&run.lock_calls(), &json!(7)));
        assert!(!indexed_limit(&run.lock_calls(), &json!(8)));
        add("cut_project_ranges", json!({"id":3}));
        assert!(!indexed_limit(&run.lock_calls(), &json!(7)));
    }

    #[test]
    fn a_new_trial_reopens_detail_sampling_but_an_error_does_not() {
        let mut calls = vec![
            ExecutedToolCall {
                id: "a".into(),
                name: "preview_project_frames".into(),
                args: json!({"id":2, "frames":[1,2]}),
                executed: true,
                error: None,
                write_receipt: None,
                review: None,
                inspection: None,
                mix: None,
            };
            3
        ];
        let run = Run::default();
        let detail = |args: Value| repeated_sampling(&run, "preview_project_frames", &args);
        let window = json!({"id":2,"window":{"from_frame":0,"duration_frames":30}});
        calls[1].args = window.clone();
        run.lock_calls().clone_from(&calls);
        assert!(!detail(json!({"id":2,"frames":[4]})));
        let mut created = calls[0].clone();
        created.name = "create_project".into();
        created.write_receipt = Some(json!({"project_id":2}));
        calls.insert(0, created);
        let mut edit = calls[0].clone();
        edit.name = "edit_project_composition".into();
        edit.args = json!({"id":2,"dry_run":true});
        edit.write_receipt = None;
        edit.error = Some("bad edit".into());
        calls.push(edit);
        run.lock_calls().clone_from(&calls);
        assert!(detail(json!({"id":2,"frames":[4]})));
        assert!(detail(window.clone()));
        assert!(!detail(json!({"id":2,"page":1})));
        calls.last_mut().unwrap().error = None;
        run.lock_calls().clone_from(&calls);
        assert!(!detail(window));
        assert!(!detail(json!({"id":2,"frames":[4]})));
    }

    #[test]
    fn last_turn_and_paused_work_can_only_deliver_a_summary() {
        let run = Run::default();
        let mut request = CompletionRequest {
            model: None,
            preamble: None,
            chat_history: rig_core::OneOrMany::one(Message::system("test")),
            documents: vec![],
            tools: vec![loader()],
            temperature: None,
            max_tokens: None,
            tool_choice: None,
            additional_params: None,
            output_schema: None,
        };
        run.turns.store(DEFAULT_TURNS - 2, Ordering::Relaxed);
        prepare(&mut request, &run);
        assert_eq!(request.tools.len(), 1);
        prepare(&mut request, &run);
        assert!(request.tools.is_empty());
        assert!(
            matches!(request.chat_history.first(), Message::System { content } if content.contains("最后一轮"))
        );
        run.turns.store(0, Ordering::Relaxed);
        run.wait_timed_out.store(true, Ordering::Relaxed);
        request.tools.push(loader());
        prepare(&mut request, &run);
        assert!(request.tools.is_empty());

        run.wait_timed_out.store(false, Ordering::Relaxed);
        run.lock_calls().push(ExecutedToolCall {
            id: "create".into(),
            name: "create_project".into(),
            args: json!({}),
            executed: true,
            error: None,
            write_receipt: Some(json!({"project_id":42})),
            review: None,
            inspection: None,
            mix: None,
        });
        run.turns.store(MAX_TURNS - 4, Ordering::Relaxed);
        request.tools = tools::agent_definitions(false).collect();
        prepare(&mut request, &run);
        assert!(request
            .tools
            .iter()
            .any(|tool| tool.name == "export_project"));
        assert!(request
            .tools
            .iter()
            .any(|tool| tool.name == "preview_project_frames"));
        assert!(!request
            .tools
            .iter()
            .any(|tool| tool.name == "cut_project_ranges"));
        run.turns.store(MAX_TURNS - 1, Ordering::Relaxed);
        prepare(&mut request, &run);
        assert!(request.tools.is_empty());
    }

    #[test]
    fn discovery_is_small_and_every_configured_tool_remains_reachable() {
        let groups = Groups::default();
        let all = Groups {
            editing: true,
            publishing: true,
            library: true,
        };
        let mut catalog: Vec<_> = tools::agent_definitions(false).chain([loader()]).collect();
        for tool in &mut catalog {
            describe(tool);
        }
        let size = |g: &Groups| {
            let offered = catalog
                .iter()
                .filter(|t| g.offers(&t.name))
                .collect::<Vec<_>>();
            serde_json::to_vec(&offered).unwrap().len()
        };
        println!(
            "Discovery schema bytes: {} of {}",
            size(&groups),
            size(&all)
        );
        assert!(size(&groups) * 2 < size(&all));
        assert!(groups.offers("find_clip_candidates"));
        assert!(groups.offers("inspect_material_story"));
        assert!(groups.offers("review_export_audio"));
        assert!(groups.offers("generate_materials"));
        assert!(groups.offers("create_project"));
        assert!(!groups.offers("edit_project_composition"));
        assert!(catalog.iter().all(|tool| all.offers(&tool.name)));
        let editing = Groups {
            editing: true,
            ..groups
        };
        assert!(editing.offers("generate_materials"));
        assert!(editing.offers("import_project_subtitles"));
        assert!(editing.offers("prepare_sound_effect"));
        assert!(!editing.offers("generate_archive_subtitle"));
        assert!(!editing.offers("design_upload_cover"));
    }
}
