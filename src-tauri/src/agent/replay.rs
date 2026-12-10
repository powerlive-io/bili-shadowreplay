//! Some providers require their original assistant messages, including private
//! reasoning, on a later request. The client only gets an opaque reference.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use rig_core::{completion::Message, message::ToolResult, OneOrMany};
use sha2::{Digest, Sha256};

use super::{
    rig_messages, split_tool_result, AgentMessage, AssistantContent, ExecutedToolCall,
    ToolResultContent, UserContent,
};
use crate::config::{LlmConnection, LlmProvider};

const MAX_TURNS: usize = 128;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct ReplayCache(Arc<Mutex<VecDeque<CachedTurn>>>);

struct CachedTurn {
    id: String,
    scope: ReplayScope,
    messages: Vec<u8>,
}

#[derive(PartialEq, Eq)]
pub(super) struct ReplayScope {
    provider: LlmProvider,
    endpoint: String,
    model: String,
    key_digest: [u8; 32],
}

impl ReplayScope {
    pub(super) fn for_model(connection: &LlmConnection<'_>, model: &str) -> Option<Self> {
        matches!(connection.provider, LlmProvider::Glm | LlmProvider::Kimi).then(|| Self {
            provider: connection.provider,
            endpoint: connection.endpoint.to_owned(),
            model: model.to_owned(),
            key_digest: Sha256::digest(connection.api_key.as_bytes()).into(),
        })
    }
}

fn confirmation_id(result: &ToolResult) -> Option<&str> {
    #[derive(serde::Deserialize)]
    struct Confirmation<'a> {
        confirmation_required: bool,
        tool_call_id: &'a str,
    }

    let Some(ToolResultContent::Text(text)) = result.content.iter().next() else {
        return None;
    };
    let confirmation: Confirmation<'_> = serde_json::from_str(&text.text).ok()?;
    confirmation
        .confirmation_required
        .then_some(confirmation.tool_call_id)
}

impl ReplayCache {
    pub(super) fn remember(
        &self,
        scope: ReplayScope,
        messages: &[Message],
        calls: &[ExecutedToolCall],
    ) -> Option<String> {
        // Rig reports just this run's messages, starting with the input prompt.
        // The browser already supplies that prompt; only cache the new turns.
        let mut messages = messages.get(1..)?;
        let pending: HashSet<_> = calls
            .iter()
            .filter(|call| !call.executed)
            .map(|call| call.id.as_str())
            .collect();
        if !pending.is_empty() {
            let last_approval = messages.iter().rposition(|message| {
                matches!(message, Message::User { content } if content.iter().any(|part| {
                    matches!(part, UserContent::ToolResult(result)
                        if confirmation_id(result).is_some_and(|id| pending.contains(id)))
                }))
            })?;
            // The displayed "waiting for confirmation" answer came after the
            // provisional result. Resume at the tool result, not that answer.
            messages = &messages[..=last_approval];
        }
        if messages.is_empty() {
            return None;
        }
        let messages = serde_json::to_vec(messages).ok()?;
        if messages.len() > MAX_BYTES {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut bytes: usize = turns.iter().map(|turn| turn.messages.len()).sum();
        while turns.len() >= MAX_TURNS || bytes + messages.len() > MAX_BYTES {
            bytes -= turns.pop_front()?.messages.len();
        }
        turns.push_back(CachedTurn {
            id: id.clone(),
            scope,
            messages,
        });
        Some(id)
    }

    fn load(&self, id: &str, scope: &ReplayScope) -> Option<Vec<Message>> {
        let turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let turn = turns
            .iter()
            .find(|turn| turn.id == id && turn.scope == *scope)?;
        serde_json::from_slice(&turn.messages).ok()
    }

    pub(super) fn prepare_chat(
        &self,
        messages: &[AgentMessage],
        scope: &ReplayScope,
    ) -> Result<(Message, Vec<Message>), String> {
        let results: HashMap<_, _> = messages
            .iter()
            .filter(|message| message.role == "tool")
            .filter_map(|message| Some((message.tool_call_id.as_deref()?, message)))
            .collect();
        let mut replayed_results = HashSet::new();
        let mut history = Vec::new();
        for message in messages {
            match message.role.as_str() {
                "assistant" => {
                    if let Some(turn) = message
                        .continuation_id
                        .as_deref()
                        .and_then(|id| self.load(id, scope))
                    {
                        let call_ids: HashSet<_> = message
                            .tool_calls
                            .iter()
                            .map(|call| call.id.as_str())
                            .collect();
                        for mut step in turn {
                            let mut images = Vec::new();
                            if let Message::User { content } = &mut step {
                                for part in content.iter_mut() {
                                    let UserContent::ToolResult(result) = part else {
                                        continue;
                                    };
                                    let Some(id) = confirmation_id(result)
                                        .and_then(|id| call_ids.get(id).copied())
                                    else {
                                        continue;
                                    };
                                    if let Some(resolution) = results.get(id) {
                                        let (text, image) =
                                            split_tool_result(resolution.content.clone());
                                        result.content =
                                            OneOrMany::one(ToolResultContent::text(text));
                                        images.extend(image);
                                        replayed_results.insert(id);
                                    }
                                }
                            }
                            history.push(step);
                            history.extend(images);
                        }
                    } else if !message.content.is_empty() {
                        // Older clients, a restart or a model switch may leave
                        // only the visible transcript. Do not synthesize tool
                        // calls without the original provider context.
                        history.push(Message::Assistant {
                            id: None,
                            content: OneOrMany::one(AssistantContent::text(
                                message.content.clone(),
                            )),
                        });
                    }
                }
                "tool" => {
                    let id = message
                        .tool_call_id
                        .as_deref()
                        .ok_or_else(|| "Tool message is missing toolCallId".to_owned())?;
                    if !replayed_results.contains(id) {
                        let (text, images) = split_tool_result(message.content.clone());
                        history.push(Message::user(format!(
                            "BSR 已收到工具调用 {id} 的处理结果。请根据结果继续，不要重复申请该操作。\n{text}"
                        )));
                        history.extend(images);
                    }
                }
                _ => history.extend(rig_messages(message)?),
            }
        }
        let prompt = history
            .pop()
            .ok_or_else(|| "Conversation must contain at least one message".to_owned())?;
        Ok((prompt, history))
    }
}
