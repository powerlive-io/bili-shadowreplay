//! A model turn should decide what to do, not be a timer for an existing job.
use super::{AgentFrame, AgentMessage, BsrTool, ExecutedToolCall, FrameSender};
use crate::mcp::{jobs, tools};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
use tokio::time::Instant;

const WAIT_LIMIT: Duration = Duration::from_secs(15 * 60);

fn task_to_follow<'a>(name: &str, args: &Value, output: &'a Value) -> Option<&'a str> {
    match name {
        // A zero wait is a status query, not a request to block the conversation.
        "get_task"
            if args["wait_seconds"].as_u64().unwrap_or_default() > 0
                && jobs::needs_wait(&output["task"]) =>
        {
            output["task"]["id"].as_str()
        }
        "generate_materials"
        | crate::handlers::project::TRANSCRIBE_BATCH
        | "clip_range"
        | "generate_video_subtitle"
        | "generate_archive_subtitle"
        | "generate_whole_clip"
        | "generate_archive_summary"
        | "encode_video_subtitle"
        | "export_project"
            if output.get("result").is_none() =>
        {
            output["task_id"].as_str()
        }
        _ => None,
    }
}

/// Keep the fast and slow paths identical for the model. In particular, don't
/// send the entire task metadata (input parameters and inline covers) back.
fn apply_result(output: &mut Value, row: &Value, query: bool) {
    if query {
        output["task"] = row.clone();
    } else {
        output["status"] = row["status"].clone();
        output["message"] = row["message"].clone();
        if let Some(result) = row["metadata"].get("result") {
            output["result"] = result.clone();
        }
        if output.get("task").is_some() {
            output["task"] = row.clone();
        }
    }
}

impl BsrTool {
    /// Native analysis doesn't create a queued job. Keep its trace alive on
    /// both transports, without putting audio, images or cue text in a frame.
    pub(super) async fn with_local_progress<T>(
        &self,
        call: &ExecutedToolCall,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        let Some(tx) = self.frames.as_ref() else {
            return work.await;
        };
        let label = match call.name.as_str() {
            "prepare_rough_subtitles" => "准备字幕",
            "inspect_material_story" => "分析素材与画面布局",
            "review_export_audio" => "检查成片混音",
            "analyze_material_rhythm" => "分析原声与切点",
            _ => return work.await,
        };
        let start = Instant::now();
        tokio::pin!(work);
        loop {
            tokio::select! {
                _ = self.run.control.requested() => return Err(format!("已中止{label}，请回读原工程核对进度")),
                result = &mut work => return result,
                _ = tx.closed() => return Err("对话已断开".into()),
                _ = tokio::time::sleep(Duration::from_secs(3)) => {
                    tx.send(AgentFrame::Tool{
                        call:Box::new(call.clone()), running:true, preview:None,
                        progress:Some(format!("{label} · 已等待 {} 秒",start.elapsed().as_secs())),
                    }).await.map_err(|_| "对话已断开")?;
                }
            }
        }
    }

    /// Confirming an action is a separate IPC call. Join only tasks from the
    /// just-resolved batch before sending its results to the model. Never
    /// dispatch a tool name or write arguments supplied by chat history.
    pub(super) async fn resume_approved(&self, messages: &mut [AgentMessage]) {
        let Some(index) = messages.iter().rposition(|m| m.role != "tool") else {
            return;
        };
        let (history, results) = messages.split_at_mut(index + 1);
        let assistant = &history[index];
        if results.is_empty() || assistant.role != "assistant" {
            return;
        }
        let Some(query) = tools::agent_definitions(tools::readonly(&self.state))
            .find(|tool| tool.name == "get_task")
        else {
            return;
        };
        for result in results {
            let Some(call) = assistant
                .tool_calls
                .iter()
                .find(|call| Some(&call.id) == result.tool_call_id.as_ref())
            else {
                continue;
            };
            let Ok(mut output) = serde_json::from_str::<Value>(&result.content) else {
                continue;
            };
            if call.name == crate::handlers::project::TRANSCRIBE_BATCH
                && (output["rejected"] == true || output["cloud_declined"] == true)
            {
                self.run
                    .subtitle_declined
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            if !matches!(
                output["status"].as_str(),
                Some("pending" | "processing" | "success")
            ) {
                continue;
            }
            let Some(id) = task_to_follow(&call.name, &call.args, &output) else {
                continue;
            };
            let args = json!({"id":id,"wait_seconds":20});
            if let Ok(current) = self.call_action(&query, args).await {
                if current["wait_timed_out"] == true {
                    output["wait_timed_out"] = json!(true);
                    output["status"] = json!("unknown");
                } else {
                    apply_result(&mut output, &current["task"], false);
                }
                result.content = output.to_string();
            }
        }
    }

    pub(super) async fn follow_job(&self, call: &mut ExecutedToolCall, output: &mut Value) {
        let Some(id) = task_to_follow(&call.name, &call.args, output) else {
            return;
        };
        let query = call.name == "get_task";
        // A progress frame already carries the ID so a disconnected client can
        // resume this job instead of submitting it again.
        call.write_receipt = tools::write_receipt(&call.name, &call.args, output);
        let row = tokio::select! {
            _ = self.run.control.requested() => return,
            row = wait_for_result(call, self.frames.as_ref(), || jobs::task(&self.state, id)) => row,
        };
        if let Some(row) = row {
            apply_result(output, &row, query);
            if !query && matches!(row["status"].as_str(), Some("failed" | "cancelled")) {
                call.error = Some(
                    row["message"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("任务未完成")
                        .to_owned(),
                );
            }
        } else {
            output["wait_timed_out"] = json!(true);
            output["message"] = json!("未取得最终结果。报告任务 ID，稍后查询，勿重复提交。");
            if !query {
                output["status"] = json!("unknown");
            }
            self.run
                .wait_timed_out
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

async fn wait_for_result<F: Future<Output = Result<Value, String>>>(
    call: &ExecutedToolCall,
    frames: Option<&FrameSender>,
    mut read: impl FnMut() -> F,
) -> Option<Value> {
    let start = Instant::now();
    let deadline = start + WAIT_LIMIT;
    let mut next_update = start;
    loop {
        let mut snapshot = tokio::time::timeout_at(deadline, read()).await.ok()?;
        let now = Instant::now();
        // A queued worker may not have created the task row at startup.
        // On a missing row or timeout preserve the receipt for a later turn.
        if now >= deadline || (snapshot.is_err() && now - start >= Duration::from_secs(10)) {
            return None;
        }
        let mut label = "等待后台任务";
        if let Ok(snapshot) = &mut snapshot {
            let row = &mut snapshot["task"];
            if !jobs::needs_wait(row) {
                return Some(row.take());
            }
            if let Some(stage) = row["message"].as_str().filter(|s| !s.is_empty()) {
                label = stage;
            }
        }
        if let Some(tx) = frames.filter(|_| now >= next_update) {
            let elapsed = (now - start).as_secs();
            let frame = AgentFrame::Tool {
                call: Box::new(call.clone()),
                running: true,
                progress: Some(format!("{label} · 已等待 {elapsed} 秒")),
                preview: None,
            };
            tokio::time::timeout_at(deadline, tx.send(frame))
                .await
                .ok()?
                .ok()?;
            next_update = now + Duration::from_secs(3);
        }
        tokio::time::sleep_until(deadline.min(now + Duration::from_millis(500))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submitted() -> ExecutedToolCall {
        ExecutedToolCall {
            id: "call".into(),
            name: "generate_materials".into(),
            args: json!({"create_project":true}),
            executed: true,
            error: None,
            write_receipt: Some(json!({"task_id":"mcp-cut","status":"pending"})),
            review: None,
            inspection: None,
            mix: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_job_keeps_one_call_and_streams_progress_until_products_are_visible() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(200);
        let start = Instant::now();
        let row = wait_for_result(&submitted(), Some(&tx), || async {
            let mut row = json!({"id":"mcp-cut","task_type":"generate_materials","message":"正在裁剪","status":"processing"});
            if start.elapsed().as_secs() >= 490 {
                row["status"] = json!("success");
            }
            if start.elapsed().as_secs() >= 491 {
                row["metadata"] = json!({"result":{"project_id":28}});
            }
            Ok(json!({"task":row}))
        }).await.unwrap();
        assert_eq!(row["metadata"]["result"]["project_id"], 28);
        let mut updates = 0;
        while let Ok(frame) = rx.try_recv() {
            let frame = json!(frame);
            assert_eq!(frame["call"]["id"], "call");
            assert_eq!(frame["call"]["writeReceipt"]["task_id"], "mcp-cut");
            assert!(frame["progress"].as_str().unwrap().contains("正在裁剪"));
            updates += 1;
        }
        assert!((160..170).contains(&updates));
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_tasks_are_bounded_and_failure_or_cancel_is_immediate() {
        for status in ["failed", "cancelled"] {
            let row = wait_for_result(&submitted(), None, || async {
                Ok(json!({"task":{"status":status}}))
            })
            .await
            .unwrap();
            assert_eq!(row["status"], status);
        }
        let start = Instant::now();
        assert!(wait_for_result(&submitted(), None, || async {
            Ok(json!({"task":{"status":"processing"}}))
        })
        .await
        .is_none());
        assert_eq!(start.elapsed(), WAIT_LIMIT);
    }

    #[test]
    fn wait_for_product_ids_not_just_success_and_keep_the_fast_result_shape() {
        let mut started = json!({"task_id":"mcp-1","status":"success"});
        assert_eq!(
            task_to_follow("generate_materials", &Value::Null, &started),
            Some("mcp-1")
        );
        let mut row = json!({"id":"mcp-1","task_type":"generate_materials","status":"success","metadata":{"params":{"cover":"large"}}});
        assert!(jobs::needs_wait(&row));
        row["metadata"]["result"] = json!({"project_id":28,"material_ids":[130]});
        assert!(!jobs::needs_wait(&row));
        apply_result(&mut started, &row, false);
        assert_eq!(started["result"]["project_id"], 28);
        assert!(!started.to_string().contains("large"));
        assert_eq!(
            task_to_follow("generate_materials", &Value::Null, &started),
            None
        );
    }

    #[test]
    fn explicit_status_queries_and_terminal_tasks_do_not_block() {
        let mut output = json!({"task":{"id":"existing","status":"processing"}});
        let wait = json!({"wait_seconds":20});
        assert_eq!(task_to_follow("get_task", &json!({}), &output), None);
        assert_eq!(task_to_follow("get_task", &wait, &output), Some("existing"));
        for status in ["success", "failed", "cancelled"] {
            output["task"]["status"] = json!(status);
            assert_eq!(task_to_follow("get_task", &wait, &output), None);
        }
    }
}
