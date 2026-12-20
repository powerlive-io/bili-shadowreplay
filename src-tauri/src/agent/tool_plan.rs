//! Keep the dispatcher and its validation intact. Only narrow the schemas
//! advertised to the provider, and only for the lifetime of this request.

use super::{BsrTool, ExecutedToolCall, Run, State};
use rig_core::completion::{CompletionRequest, Message, ToolDefinition};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

pub(super) const MAX_TURNS: usize = 24;
pub(super) const LOAD: &str = "load_tool_group";

pub(super) async fn requires_approval(state: &State, name: &str, args: &Value) -> bool {
    // Agent project creation defers material auto-transcription entirely.
    // Any subsequent cloud fallback is a separate, explicit approval.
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
        "get_task" => {
            tool.description = "Check an existing task. Use a positive wait_seconds to resume waiting in Rust until settled or timed out. Never repeatedly poll.".into();
            tool.parameters["properties"]["wait_seconds"]["description"] = json!("0: check once. Positive: wait for completion (agent timeout 15 min).");
        }
        "generate_materials" => {
            tool.description = "Cut selected archive ranges into materials and optionally create a project. Returns result.material_ids and result.project_id if created. Project creation does not start transcription.".into();
            let align = &mut tool.parameters["properties"]["align_project"];
            align.as_object_mut().expect("align_project schema").remove("default");
            align["description"] = json!("Trim to the requested ranges using actual keyframe timing and import available archive subtitles. Defaults to true only for create_project=true and merge=false.");
        }
        "clip_range" => tool.description = "Join selected archive ranges into one material. On success read result.video_id. Prefer generate_materials for one material per range or a new project.".into(),
        "highlight_danmu" => tool.description.push_str(" The assistant requires sync to save. For visible_chat, first sample the cited material time with extract_video_frames, or cite a sampled project frame on this revision."),
        "cut_project_ranges" => tool.description.push_str(" Assistant cuts must not bisect a spoken cue. Keep complete utterances or remove them whole."),
        "generate_whole_clip" => tool.description = "Combine up to 100 full recording parts of one session in order. May use remote storage and automatic subtitles. On success use get_videos to find the material.".into(),
        "generate_archive_summary" => tool.description = "Request approval to summarize a finished archive. May send audio and transcripts to configured services. On success use get_archive_summary.".into(),
        "encode_video_subtitle" => tool.description = "Burn subtitles into a video. Waits for the encoder to finish.".into(),
        "export_project" => tool.description = "Export the saved project as MP4 without editing. Only use path and download (relative to /cache/) on success. Network-dependent image danmaku require the editor.".into(),
        "generate_video_subtitle" => tool.description = "Transcribe a short material, replacing its SRT. Check for existing subtitles first. Cloud transcription awaits user approval. Once successful use import_project_subtitles.".into(),
        "generate_archive_subtitle" => tool.description = "Only for explicitly requested full archive transcription. Will ask the user before processing the entire recording. Never use for highlight selection.".into(),
        _ => (),
    }
}

pub(super) fn loader() -> ToolDefinition {
    BsrTool::action_schema(
        LOAD,
        "Expose additional named tools on the next turn. editing: materials, frames, audio, subtitles, timeline and export. publishing: uploads, drafts and covers. library: archive transcription/summary, screenshots, recording management, settings, accounts and deletion. Does not execute or authorize an action.",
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
            | "get_danmu_record"
            | "find_clip_candidates"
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

pub(super) fn prepare(request: &mut CompletionRequest, run: &Run) {
    let turn = run.turns.fetch_add(1, Ordering::Relaxed) + 1;
    let calls = run.lock_calls();
    // Don't spend the last model call starting work it cannot verify or report.
    let closing = if calls.iter().any(|c| !c.executed) {
        Some("等待用户在界面批准。说明待执行的操作和影响，未执行的操作不能宣称已完成。")
    } else if run.wait_timed_out.load(Ordering::Relaxed) {
        Some("等待已超时。交代已完成的成果和未确认的任务 ID，不要重试或声称任务已失败。")
    } else if turn >= MAX_TURNS {
        Some("已到最后一轮。根据已有回执交付已完成的成果、待办、任务 ID 和限制，不再请求工具。")
    } else {
        None
    };
    if let Some(instruction) = closing {
        request.tools.clear();
        request.tool_choice = None;
        if let Some(Message::System { content }) = request.chat_history.iter_mut().next() {
            content.push('\n');
            content.push_str(instruction);
        } else {
            let preamble = request.preamble.get_or_insert_default();
            preamble.push('\n');
            preamble.push_str(instruction);
        }
        return;
    }
    let mut groups = Groups::default();
    for call in calls.iter() {
        groups.include(call);
    }
    request.tools.retain(|tool| groups.offers(&tool.name));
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
        run.turns.store(MAX_TURNS - 2, Ordering::Relaxed);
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
        assert!(!editing.offers("generate_archive_subtitle"));
        assert!(!editing.offers("design_upload_cover"));
    }
}
