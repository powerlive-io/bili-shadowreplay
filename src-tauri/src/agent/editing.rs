//! Style is prompt guidance. The editor follows actual tool results, not a
//! predicted sequence of operations.
use super::BsrTool;
use crate::project::Timeline;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Style {
    Original,
    #[default]
    Highlight,
    Playful,
    Story,
    Custom,
}

impl Style {
    pub fn guidance(self) -> &'static str {
        match self {
            Self::Original => "原味切片：优先保留连续原声和上下文，只修整必要的头尾，不主动包装。",
            Self::Highlight => "高光精剪：压缩无关过场，保留铺垫和反应，在关键节点突出真实互动。",
            Self::Playful => "整活剪辑：强调铺垫与反差，用节奏切换、短回放、重点弹幕和表情贴纸衬托包袱，不提前剧透。",
            Self::Story => "叙事混剪：围绕一条主线，把多段素材按起因、发展、转折和结果组织，保持原意和时空关系。",
            Self::Custom => "自定义：按用户提供的风格偏好处理节奏、包装和留白。",
        }
    }
}

/// Only compact, computed facts reach the trace. Composited frames never do.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    revision: String,
    frames: Vec<u64>,
    page: Option<u64>,
    total_pages: Option<u64>,
}

impl Inspection {
    pub(super) fn from_output(output: &Value) -> Option<Self> {
        let meta = &output["response"];
        Some(Self {
            revision: meta["revision"].as_str()?.to_owned(),
            frames: serde_json::from_value(meta["frames"].clone()).ok()?,
            page: meta["page"].as_u64(),
            total_pages: meta["total_pages"].as_u64(),
        })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    revision: String,
    visible_subtitles: u64,
    local_asr_cues: u64,
    clips_without_original_sound: usize,
    cuts: u64,
    graphics: u64,
    interior_graphics: u64,
    longest_plain_seconds: f64,
    longest_shot_seconds: f64,
    longest_uncaptioned_seconds: f64,
    clips_without_cues: usize,
    hard_to_read_count: u64,
    review_pacing: bool,
    truncated_subtitles: u64,
    frames_past_main: u64,
}

impl Review {
    pub(super) fn from_view(view: &Value) -> Option<Self> {
        let checks = &view["quality_checks"];
        let edit = &checks["editorial"];
        Some(Self {
            revision: view["revision"].as_str()?.to_owned(),
            visible_subtitles: checks["visible_subtitles"].as_u64()?,
            local_asr_cues: checks["local_asr_cues"].as_u64().unwrap_or_default(),
            clips_without_original_sound: checks["clips_without_original_sound"].as_array()?.len(),
            cuts: edit["cuts"].as_u64()?,
            graphics: edit["graphics"].as_u64()?,
            interior_graphics: edit["interior_graphics"].as_u64()?,
            longest_plain_seconds: edit["longest_plain_seconds"].as_f64()?,
            longest_shot_seconds: edit["longest_shot_seconds"].as_f64()?,
            longest_uncaptioned_seconds: checks["longest_uncaptioned_seconds"].as_f64()?,
            clips_without_cues: checks["clips_without_cues"].as_array()?.len(),
            hard_to_read_count: edit["hard_to_read_count"].as_u64()?,
            review_pacing: edit["review_pacing"].as_bool()?,
            truncated_subtitles: checks["truncated_subtitles"].as_u64()?,
            frames_past_main: checks["frames_past_main_video"].as_u64()?,
        })
    }
}

impl BsrTool {
    /// A supplied timestamp alone isn't an observation. Check the material
    /// occurrence or a frame from the same revision, not unrelated images.
    pub(super) async fn check_highlight_evidence(&self, args: &Value) -> Result<(), String> {
        let sync = args["sync"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or("突出弹幕需要提供 sync，引用核实过的画面或字幕回应，不要猜偏移量。")?;
        let id = args["id"].as_i64().ok_or("Invalid project id")?;
        let saved = self.state.db.get_project(id).await?;
        let timeline = Timeline::parse(&saved.timeline)?;
        let calls = self.run.lock_calls();
        for anchor in sync.iter().filter(|a| a["evidence"] == "visible_chat") {
            let material = timeline
                .clips
                .iter()
                .find(|c| anchor["clip_id"] == c.id)
                .ok_or("重新读取工程和弹幕，参考片段已失效")?
                .material_id;
            let observed = calls.iter().any(|call| {
                if !call.executed || call.error.is_some() {
                    return false;
                }
                if let Some(at) = anchor["observed_project_frame"].as_u64() {
                    return call.args["id"] == id
                        && call.inspection.as_ref().is_some_and(|p| {
                            args["revision"] == p.revision && p.frames.contains(&at)
                        });
                }
                call.name == "extract_video_frames"
                    && call.args["video_id"] == material
                    && anchor["observed_material_seconds"]
                        .as_f64()
                        .is_some_and(|at| {
                            call.args["timestamps"].as_array().is_some_and(|times| {
                                times
                                    .iter()
                                    .take(call.args["max_frames"].as_u64().unwrap_or(5) as usize)
                                    .filter_map(Value::as_f64)
                                    .any(|t| (t - at).abs() < 0.001)
                            })
                        })
            });
            if !observed {
                return Err("尚未抽查该时刻，请引用 extract_video_frames 或 preview_project_frames 中实际可见的同一句弹幕。".into());
            }
        }
        Ok(())
    }
}
