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

/// Navigation aids for a reviewed cache export. Neither a model-supplied
/// path nor a link from the assistant's Markdown belongs in the player.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixReview {
    analyzed_seconds: f64,
    complete: bool,
    peak_dbfs: Option<f64>,
    peaks: Vec<f64>,
    quiet_count: u64,
    quiet: Vec<f64>,
}

impl MixReview {
    pub(super) fn from_output(output: &Value) -> Option<Self> {
        let channels = ["left", "right"].map(|side| &output["channels"][side]);
        let mut peaks: Vec<_> = channels
            .iter()
            .filter(|c| c["peak_risk"] == true)
            .filter_map(|c| c["sample_peak_seconds"].as_f64())
            .collect();
        peaks.sort_by(f64::total_cmp);
        peaks.dedup_by(|a, b| (*a - *b).abs() < 0.2);
        Some(Self {
            analyzed_seconds: output["coverage"]["analyzed_seconds"].as_f64()?,
            complete: output["coverage"]["complete"].as_bool()?,
            peak_dbfs: channels
                .into_iter()
                .filter_map(|c| c["sample_peak_dbfs"].as_f64())
                .reduce(f64::max),
            peaks,
            quiet_count: output["silence"]["count"].as_u64()?,
            quiet: output["silence"]["intervals"]
                .as_array()?
                .iter()
                .filter_map(|span| span["start_seconds"].as_f64())
                .take(3)
                .collect(),
        })
    }
}

/// Only compact, computed facts reach the trace. Composited frames never do.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    revision: String,
    fps: f64,
    frames: Vec<u64>,
    page: Option<u64>,
    total_pages: Option<u64>,
    dark_center_frames: Vec<u64>,
    artwork_flag_frames: Vec<u64>,
}

impl Inspection {
    pub(super) fn from_output(output: &Value) -> Option<Self> {
        let meta = &output["response"];
        Some(Self {
            revision: meta["revision"].as_str()?.to_owned(),
            fps: meta["fps"].as_f64()?,
            frames: serde_json::from_value(meta["frames"].clone()).ok()?,
            page: meta["page"].as_u64(),
            total_pages: meta["total_pages"].as_u64(),
            dark_center_frames: serde_json::from_value(
                meta["layout_review"]["dark_center_frames"].clone(),
            )
            .unwrap_or_default(),
            artwork_flag_frames: meta["layout_review"]["artwork_flags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|flag| flag["frame"].as_u64())
                .collect(),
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
    early_text_examples: usize,
    zoom_crop_count: u64,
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
            early_text_examples: edit["early_text_matches"].as_array().map_or(0, Vec::len),
            zoom_crop_count: checks["zoom_crop_count"].as_u64().unwrap_or_default(),
            review_pacing: edit["review_pacing"].as_bool()?,
            truncated_subtitles: checks["truncated_subtitles"].as_u64()?,
            frames_past_main: checks["frames_past_main_video"].as_u64()?,
        })
    }
}

impl BsrTool {
    /// Recover the successful *operations*, not the draft timeline. Dispatch
    /// them through the normal edit path so source probes, dialogue guards,
    /// the saved revision and the atomic write are all checked again.
    pub(super) fn reuse_edit_plan(&self, args: &Value) -> Result<Value, String> {
        let key = args["preview_id"]
            .as_str()
            .ok_or("replace_indices requires preview_id")?;
        self.run.previews.check_base(key, args)?;
        let mut plan = self
            .run
            .lock_calls()
            .iter()
            .find(|c| {
                c.id == key
                    && c.name == "edit_project_composition"
                    && c.executed
                    && c.error.is_none()
                    && c.args["dry_run"] != false
            })
            .ok_or("Expected an edit_project_composition preview, not a cut or highlight")?
            .args
            .clone();
        if args.get("explain").is_some()
            || (plan.get("explain").is_some()
                && (args.get("edits").is_some() || args.get("graphic_template").is_some()))
        {
            return Err("To change an explainer submit a full new trial without preview_id".into());
        }
        if args.get("subtitle_style").is_some() {
            return Err(
                "To change the subtitle style submit a full new trial without preview_id".into(),
            );
        }
        let save = args["dry_run"] == false;
        if let Some(template) = args.get("graphic_template") {
            if save {
                return Err("Preview a template change before confirming it".into());
            }
            plan["graphic_template"] = template.clone();
        }
        match (args.get("replace_indices"), args.get("edits")) {
            (None, None) if save || args.get("graphic_template").is_some() => (),
            (Some(Value::Array(indices)), Some(Value::Array(replacements))) if !save => {
                if indices.is_empty() || indices.len() != replacements.len() {
                    return Err("Supply one complete edit per replacement index".into());
                }
                let mut seen = std::collections::HashSet::new();
                for (index, replacement) in indices.iter().zip(replacements) {
                    let index = index.as_u64().and_then(|n| usize::try_from(n).ok())
                        .ok_or("Invalid edit index")?;
                    if !seen.insert(index) {
                        return Err("Replace each index only once".into());
                    }
                    let operation = plan["edits"].get_mut(index)
                        .ok_or("Index outside preview edits")?;
                    *operation = replacement.clone();
                }
            }
            _ => return Err(
                "Use dry_run=false without edits to save, or replace_indices and edits for a new trial."
                    .into(),
            ),
        }
        plan["dry_run"] = Value::Bool(!save);
        Ok(plan)
    }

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
