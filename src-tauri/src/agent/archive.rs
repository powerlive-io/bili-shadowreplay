//! The previous assistant message can carry a short-lived reference to one
//! archive. It is a cache hint, not a plan, a permission or a tool call.
use super::{AgentMessage, DanmuCache, ReplayScope};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(20 * 60);

#[derive(Clone, Default)]
pub(super) struct Handoff(Arc<Mutex<Option<Snapshot>>>);

struct Snapshot {
    id: String,
    expires: Instant,
    scope: ReplayScope,
    cache: DanmuCache,
}

impl Handoff {
    pub(super) fn save(&self, cache: DanmuCache, scope: ReplayScope) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let expires = Instant::now() + TTL;
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Snapshot {
            id: id.clone(),
            expires,
            scope,
            cache,
        });
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(slot) = weak.upgrade() {
                slot.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take_if(|s| s.expires <= Instant::now());
            }
        });
        id
    }

    pub(super) fn resume(
        &self,
        messages: &[AgentMessage],
        scope: &ReplayScope,
    ) -> Option<DanmuCache> {
        let [.., prior, next] = messages else {
            return None;
        };
        if prior.role != "assistant" || next.role != "user" {
            return None;
        }
        let id = prior.draft_id.as_deref()?;
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_if(|s| s.id == id && &s.scope == scope && s.expires > Instant::now())
            .map(|s| s.cache.resume())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LlmConnection, LlmProvider};
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn cache_handoff_is_scoped_single_use_and_expires_without_parsing_user_intent() {
        let handoff = Handoff::default();
        let scope = |key| {
            ReplayScope::new(
                &LlmConnection {
                    provider: LlmProvider::OpenAi,
                    endpoint: "https://fixture.invalid",
                    api_key: key,
                },
                "fixture",
            )
        };
        let reply = |id: String| {
            serde_json::from_value::<Vec<AgentMessage>>(json!([
                {"role":"assistant","content":"选段建议","draftId":id},
                {"role":"user","content":"换一个时间段，不要字幕"}
            ]))
            .unwrap()
        };
        let messages = reply(handoff.save(DanmuCache::default(), scope("a")));
        assert!(handoff.resume(&messages, &scope("other")).is_none());
        assert!(handoff.resume(&messages, &scope("a")).is_some());
        assert!(handoff.resume(&messages, &scope("a")).is_none());
        let expired = reply(handoff.save(DanmuCache::default(), scope("a")));
        tokio::time::advance(TTL).await;
        assert!(handoff.resume(&expired, &scope("a")).is_none());
    }
}
