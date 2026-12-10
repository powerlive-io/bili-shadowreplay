import { Channel, invoke } from "@tauri-apps/api/core";
import { ENDPOINT, TAURI_ENV } from "../web-endpoint";
import type { ToolCall } from "./messages";

export interface AgentChatResponse {
  content: string;
  toolCalls?: ToolCall[];
  error?: string | null;
  continuationId?: string;
}

export type AgentProgress =
  | { type: "text"; delta: string }
  | { type: "nextTurn" }
  | { type: "tool"; call: ToolCall; running: boolean };
type Frame = AgentProgress | { type: "done"; response: AgentChatResponse };

/** A fetch chunk is neither a UTF-8 nor a message boundary. */
export async function readAgentStream(
  body: ReadableStream<Uint8Array>, onProgress: (frame: AgentProgress) => void,
): Promise<AgentChatResponse> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let rest = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      rest += decoder.decode(value, { stream: !done });
      const lines = rest.split("\n");
      rest = done ? "" : lines.pop()!;
      for (const line of lines) {
        if (!line.trim()) continue;
        const frame: Frame = JSON.parse(line);
        if (frame.type === "done") return frame.response;
        onProgress(frame);
      }
      if (done) throw new Error("连接已中断，未收到完整回复。");
    }
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

export async function streamAgentChat(
  request: object, onProgress: (frame: AgentProgress) => void,
): Promise<AgentChatResponse> {
  if (TAURI_ENV) {
    const channel = new Channel<AgentProgress>(onProgress);
    try {
      return await invoke<AgentChatResponse>("agent_chat_stream", { request, onFrame: channel });
    } finally {
      channel.onmessage = () => {}; // Ignore in-flight deltas after the authoritative result.
    }
  }
  const response = await fetch(`${ENDPOINT}/api/agent_chat_stream`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(request),
  });
  if (!response.ok || !response.body) throw new Error(`无法连接助手（HTTP ${response.status}）`);
  return readAgentStream(response.body, onProgress);
}
