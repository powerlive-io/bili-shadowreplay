import { invoke } from "../invoker";
import { normalizeToolArguments } from "./messages";

// Never dispatch a model-provided name as a Tauri command or HTTP route.
// Rust checks the current catalog and read-only mode for approved operations,
// then uses the same argument defaults, task IDs and image results as MCP.
export function invokeToolByName(name: string, args: unknown): Promise<unknown> {
  return invoke("confirm_agent_tool", { name, args: normalizeToolArguments(args) });
}
