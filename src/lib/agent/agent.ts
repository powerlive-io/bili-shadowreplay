import { streamAgentChat, type AgentProgress } from "./stream";
import { protocolPartsFromAttachments } from "./attachments";
import {
  isAssistantMessage,
  isToolMessage,
  normalizeToolCalls,
  type AssistantMessage,
  type ChatMessage,
  type ToolCall,
} from "./messages";

function contentText(message: ChatMessage): string {
  return typeof message.content === "string"
    ? message.content
    : JSON.stringify(message.content);
}

function completedWrite(call: ToolCall) {
  return call.executed && !call.error && call.writeReceipt != null;
}

// A failed turn has no provider continuation. Send a factual assistant note,
// not the API error, private tool payloads or synthetic executable calls.
function recoveryNote(message: AssistantMessage): string {
  const writes = message.toolCalls.filter(completedWrite)
    .map(({ name, writeReceipt }) => ({ name, result: writeReceipt }));
  return writes.length ? `回复中断前的写入回执：${JSON.stringify(writes)}` : "";
}

/** Keep legacy tool calls paired with their explicit client-side resolutions. */
export async function agentChat(
  conversation: ChatMessage[],
  onProgress: (frame: AgentProgress) => void,
): Promise<AssistantMessage> {
  const toolResultIds = new Set(
    conversation.filter(isToolMessage).map((message) => message.toolCallId),
  );
  const protocolToolCallIds = new Set(
    conversation.flatMap((message) =>
      isAssistantMessage(message)
        ? message.toolCalls
            .filter(
              (call) => call.executed === false || toolResultIds.has(call.id),
            )
            .map((call) => call.id)
        : [],
    ),
  );

  const messages = conversation
    .filter((message) => {
      if (isToolMessage(message)) {
        return protocolToolCallIds.has(message.toolCallId);
      }
      return !(
        isAssistantMessage(message) &&
        message.isError === true &&
        !message.toolCalls.some((call) => call.executed === false || completedWrite(call))
      );
    })
    .map((message) => {
      if (message.kind === "human") {
        const parts = protocolPartsFromAttachments(message.attachments);
        return parts.length > 0
          ? { role: "user", content: message.content, parts }
          : { role: "user", content: message.content };
      }
      if (message.kind === "tool") {
        return {
          role: "tool",
          content: contentText(message),
          toolCallId: message.toolCallId,
        };
      }
      return {
        role: "assistant",
        content: message.isError ? recoveryNote(message) : contentText(message),
        ...(message.continuationId ? { continuationId: message.continuationId } : {}),
        toolCalls: message.toolCalls
          .filter((call) => protocolToolCallIds.has(call.id))
          .map(({ id, name, args }) => ({ id, name, args })),
      };
    });

  const response = await streamAgentChat({ messages, supportsOpenUI: true }, onProgress);

  return {
    kind: "assistant",
    content: response.error
      ? `❌ **LLM API 错误**\n\n${response.error}`
      : response.content,
    timestamp: new Date().toISOString(),
    toolCalls: normalizeToolCalls(response.toolCalls),
    isError: Boolean(response.error),
    ...(response.continuationId ? { continuationId: response.continuationId } : {}),
  };
}
