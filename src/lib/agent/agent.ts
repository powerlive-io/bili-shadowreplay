import { streamAgentChat, type AgentControl, type AgentProgress } from "./stream";
export type { AgentControl } from "./stream";
import { protocolPartsFromAttachments } from "./attachments";
import type { ClipPreference } from "./clip-style";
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

// Keep the actual project and task IDs available for follow-ups even if the
// model replied briefly. Never replay inputs as executable tool calls.
function assistantContext(message: AssistantMessage, followup: boolean): string {
  const text = message.isError ? "" : contentText(message);
  // Older successful turns already have their visible replies. Avoid sending
  // every prior edit's receipt again on each turn of a long conversation.
  if (!followup && !message.isError && !message.interrupted && message.toolCalls.every(c => c.executed)) return text;
  const writes = message.toolCalls.filter(completedWrite)
    .map(({ name, writeReceipt }) => ({ name, result: writeReceipt }));
  const sources = new Set(message.toolCalls
    .filter(c => c.name === "find_clip_candidates" && c.executed && !c.error)
    .map(({ args: { platform, room_id, live_id } }) => JSON.stringify({ platform, room_id, live_id })));
  return [
    text,
    sources.size === 1 && !writes.length && `查询过的录播（仅供参考）：${[...sources][0]}`,
    writes.length > 0 && `已有写入回执：${JSON.stringify(writes)}`,
  ].filter(Boolean).join("\n");
}

/** Keep pending tool calls paired with their explicit client-side resolutions. */
export async function agentChat(
  conversation: ChatMessage[],
  onProgress: (frame: AgentProgress) => void,
  preference?: ClipPreference,
  onControl?: (control: AgentControl) => void,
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
        !message.draftId &&
        !message.toolCalls.some((call) => call.executed === false || completedWrite(call))
      );
    })
    .map((message, index, history) => {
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
        content: assistantContext(message, index === history.length - 2),
        ...(message.continuationId ? { continuationId: message.continuationId } : {}),
        ...(message.draftId ? { draftId: message.draftId } : {}),
        toolCalls: message.toolCalls
          .filter((call) => protocolToolCallIds.has(call.id))
          .map(({ id, name, args }) => ({ id, name, args })),
      };
    });

  // Free text belongs to the user's message, never the system prompt.
  if (preference?.style === "custom" && preference.note) {
    const current = [...messages].reverse().find(m => m.role === "user");
    if (current) current.content += `\n\n剪辑偏好（仅剪辑时参考，本次明确要求优先）：${preference.note}`;
  }
  const response = await streamAgentChat({
    messages, supportsOpenUI: true, clipStyle: preference?.style, graphicTemplate: preference?.graphicTemplate,
  }, onProgress, onControl);

  return {
    kind: "assistant",
    content: response.error
      ? `❌ **LLM API 错误**\n\n${response.error}`
      : response.content,
    timestamp: new Date().toISOString(),
    toolCalls: normalizeToolCalls(response.toolCalls),
    isError: Boolean(response.error),
    ...(response.continuationId ? { continuationId: response.continuationId } : {}),
    ...(response.draftId ? { draftId: response.draftId } : {}),
    ...(response.interrupted ? { interrupted: response.interrupted } : {}),
  };
}
