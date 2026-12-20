import { Channel, invoke } from "@tauri-apps/api/core";
import { invoke as command } from "../invoker";
import { ENDPOINT, TAURI_ENV } from "../web-endpoint";
import type { ToolCall } from "./messages";

export type AgentControl = (action: "stop" | "steer") => Promise<boolean>;

export interface AgentChatResponse {
  content: string;
  toolCalls?: ToolCall[];
  error?: string | null;
  continuationId?: string;
  draftId?: string;
  interrupted?: "stop" | "steer";
}

/** Only present on the completion frame of a validated, unsaved edit. */
export interface ProjectPreview {
  timeline: string;
  editedIds: string[];
}

export type AgentProgress =
  | { type: "text"; delta: string }
  | { type: "nextTurn" }
  | { type: "tool"; call: ToolCall; running: boolean; progress?: string; preview?: ProjectPreview };
type StreamEvent = AgentProgress | { type: "ready"; token: string };
type Frame = StreamEvent | { type: "done"; response: AgentChatResponse };

/** A fetch chunk is neither a UTF-8 nor a message boundary. */
export async function readAgentStream(
  body: ReadableStream<Uint8Array>, onProgress: (frame: StreamEvent) => void,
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
  onControl?: (control: AgentControl) => void,
): Promise<AgentChatResponse> {
  // Never persist a control token. Only this stream can interrupt its run.
  const receive = (event: StreamEvent) => {
    if (event.type === "ready") {
      onControl?.(action => command<boolean>("interrupt_agent", { token: event.token, action }));
    } else {
      onProgress(event);
    }
  };
  if (onControl) request = { ...request, controllable: true };
  if (TAURI_ENV) {
    const channel = new Channel<StreamEvent>(receive);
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
  return readAgentStream(response.body, receive);
}
