//! A request owns a single trial cut. Neither replayed chat nor an external
//! client can populate the slot or provide timeline JSON to the renderer.
use super::{argument, Caller, ProjectPreview, State};
use crate::handlers::project::{
    preview_project_frames,
    review_frames::{Draft, Request, MAX_TIMELINE_BYTES},
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct PreviewSlot(Mutex<Option<(Instant, Arc<Draft>)>>);

impl PreviewSlot {
    pub(crate) fn stage(&self, preview_id: &str, view: &mut Value, preview: &ProjectPreview) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // Even an unreviewable new trial supersedes the previous one.
        *slot = None;
        if preview.timeline.len() > MAX_TIMELINE_BYTES {
            view["preview_error"] = json!("Timeline too large for frame review");
            return;
        }
        let (Some(project_id), Some(revision), Some(fps)) = (
            view["id"].as_i64(),
            view["revision"].as_str(),
            view["fps"].as_f64(),
        ) else {
            view["preview_error"] = json!("Missing project snapshot for frame review");
            return;
        };
        let draft = Draft {
            preview_id: preview_id.to_owned(),
            project_id,
            base_revision: revision.to_owned(),
            fps,
            timeline: preview.timeline.clone(),
            edited_ids: preview.edited_ids.clone(),
        };
        *slot = Some((Instant::now() + Duration::from_secs(300), Arc::new(draft)));
        view["preview_id"] = json!(preview_id);
    }

    fn get(&self, preview_id: &str) -> Result<Arc<Draft>, String> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|(until, _)| Instant::now() >= *until)
        {
            *slot = None;
        }
        slot.as_ref()
            .filter(|(_, draft)| draft.preview_id == preview_id)
            .map(|(_, draft)| Arc::clone(draft))
            .ok_or_else(|| "Unknown, replaced or expired preview_id; repeat the dry run".into())
    }

    pub(crate) fn check_base(&self, key: &str, args: &Value) -> Result<(), String> {
        let draft = self.get(key)?;
        if draft.project_id != args["id"] || draft.base_revision != args["revision"] {
            return Err("Use the same project and base revision as the preview".into());
        }
        Ok(())
    }
}

pub(super) async fn review(
    state: &State,
    args: &Value,
    caller: Caller<'_>,
) -> Result<Value, String> {
    let id = argument(args, "id")?;
    let request = match (args.get("frames"), args.get("page"), args.get("window")) {
        (None, None, None) => Request::Automatic(0),
        (Some(_), None, None) => Request::Explicit(argument(args, "frames")?),
        (None, Some(_), None) => Request::Automatic(argument(args, "page")?),
        (None, None, Some(_)) => Request::Window(argument(args, "window")?),
        _ => return Err("Choose at most one of frames, page or window".into()),
    };
    let Some(key) = args.get("preview_id") else {
        return preview_project_frames(state, id, request, None).await;
    };
    let Caller::Assistant(_, slot) = caller else {
        return Err("preview_id is only available in the originating assistant request".into());
    };
    let key = key.as_str().ok_or("Invalid preview_id")?;
    let draft = slot.get(key)?;
    let mut output = preview_project_frames(state, id, request, Some(&draft)).await?;
    // Another parallel edit may have replaced this one while it rendered.
    slot.get(key)?;
    // IDs assigned on a dry run are temporary. Refer the assistant back
    // to the edit in that request, not a future ID on the saved timeline.
    for key in ["artwork_flags", "motion_docks"] {
        if let Some(flags) = output["response"]["layout_review"]
            .get_mut(key)
            .and_then(Value::as_array_mut)
        {
            for flag in flags {
                if let Some(index) = draft.edited_ids.iter().position(|id| flag["id"] == *id) {
                    flag["edited_index"] = json!(index);
                }
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_slot_is_request_local_bounded_and_expires_without_falling_back() {
        let slot = PreviewSlot::default();
        let view = || json!({"id":12,"revision":"rev","fps":30.0,"dry_run":true});
        let mut trial = ProjectPreview {
            timeline: "{}".into(),
            edited_ids: vec![],
        };
        slot.stage("first", &mut view(), &trial);
        assert!(PreviewSlot::default().get("first").is_err());
        slot.stage("next", &mut view(), &trial);
        assert!(slot.get("first").is_err());
        assert_eq!(slot.get("next").unwrap().base_revision, "rev");
        slot.0.lock().unwrap().as_mut().unwrap().0 = Instant::now();
        assert!(slot.get("next").is_err());
        assert!(slot.0.lock().unwrap().is_none());

        slot.stage("small", &mut view(), &trial);
        trial.timeline = " ".repeat(MAX_TIMELINE_BYTES + 1);
        let mut output = view();
        slot.stage("large", &mut output, &trial);
        assert!(output.get("preview_id").is_none());
        assert!(output["preview_error"]
            .as_str()
            .unwrap()
            .contains("too large"));
        assert!(slot.get("large").is_err());
        assert!(slot.get("small").is_err());
    }
}
