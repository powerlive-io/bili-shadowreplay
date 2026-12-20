//! Rig puts images inside tool results, which Chat Completions cannot encode.
//! Adapt the full request (including the latest prompt) on every model turn,
//! without modifying the provider's original calls in the replay cache.

use rig_core::{
    completion::{
        CompletionError, CompletionModel, CompletionRequest, CompletionResponse, Message,
    },
    message::{ToolResultContent, UserContent},
    streaming::StreamingCompletionResponse,
    OneOrMany,
};
use std::sync::Arc;

mod context;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) struct ChatModel<M>(pub M, pub Option<Arc<super::Run>>);

impl<M> ChatModel<M> {
    fn check_active(&self) -> Result<(), CompletionError> {
        if self
            .1
            .as_ref()
            .is_some_and(|r| r.control.action().is_some())
        {
            return Err(CompletionError::ResponseError("对话已中断".into()));
        }
        Ok(())
    }

    fn prepare(&self, mut request: CompletionRequest) -> CompletionRequest {
        if let Some(run) = &self.1 {
            super::tool_plan::prepare(&mut request, run);
        }
        // Work on Rig's outgoing copy, while tool images are still distinct
        // from actual user attachments. Neither the replay nor the trace changes.
        context::compact(&mut request.chat_history);
        with_tool_images(request)
    }
}

fn with_tool_images(mut request: CompletionRequest) -> CompletionRequest {
    let mut messages = Vec::new();
    let mut images = Vec::new();
    for mut message in request.chat_history {
        let mut tool_message = false;
        if let Message::User { content } = &mut message {
            for part in content.iter_mut() {
                let UserContent::ToolResult(result) = part else {
                    continue;
                };
                tool_message = true;
                if result
                    .content
                    .iter()
                    .any(|item| matches!(item, ToolResultContent::Image(_)))
                {
                    let parts = std::mem::replace(
                        &mut result.content,
                        OneOrMany::one(ToolResultContent::text("")),
                    );
                    let (text, image) = super::split_tool_parts(parts);
                    result.content = OneOrMany::one(ToolResultContent::text(text));
                    images.extend(image);
                }
            }
        }
        // All tool_call_ids in a batch must be answered before a user message.
        if !tool_message {
            messages.append(&mut images);
        }
        messages.push(message);
    }
    messages.append(&mut images);
    request.chat_history = OneOrMany::many(messages).expect("the input always includes a prompt");
    request
}

impl<M: CompletionModel> CompletionModel for ChatModel<M> {
    type Response = M::Response;
    type StreamingResponse = M::StreamingResponse;
    type Client = M::Client;

    fn make(client: &Self::Client, model: impl Into<String>) -> Self {
        Self(M::make(client, model), None)
    }

    async fn completion(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse<Self::Response>, CompletionError> {
        self.check_active()?;
        self.0.completion(self.prepare(request)).await
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<StreamingCompletionResponse<Self::StreamingResponse>, CompletionError> {
        self.check_active()?;
        self.0.stream(self.prepare(request)).await
    }
}
