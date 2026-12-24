//! Opt-in offline media regressions. Both use the assistant's real tool
//! definitions and dispatcher in a private library, without a model.
use super::{tool_plan, tools, BsrTool, State};
use serde_json::{json, Value};
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

mod bench;
mod recording;

type BenchResult<T> = Result<T, Box<dyn Error>>;

async fn library() -> BenchResult<(tempfile::TempDir, State)> {
    let dir = tempfile::tempdir()?;
    let mut state = crate::state::test_state(dir.path()).await;
    state.resource_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut queue = crate::task::TaskManager::new();
    queue.start();
    state.task_manager = Arc::new(queue);
    Ok((dir, state))
}

fn session(state: &State) -> BsrTool {
    BsrTool {
        state: state.clone(),
        run: Arc::default(),
        frames: None,
    }
}

async fn call(backend: &BsrTool, name: &str, args: Value) -> BenchResult<Value> {
    let mut def = tools::agent_definitions(false)
        .find(|d| d.name == name)
        .ok_or_else(|| format!("Unknown tool: {name}"))?;
    tool_plan::describe(&mut def);
    Ok(backend.call_action(&def, args).await?)
}

async fn export_project(backend: &BsrTool, id: i64, output: &Path) -> BenchResult<()> {
    let task = call(backend, "export_project", json!({"id":id})).await?;
    if task["status"] != "success" {
        return Err(task.to_string().into());
    }
    fs::copy(
        task["result"]["path"].as_str().ok_or("missing export")?,
        output,
    )?;
    Ok(())
}
