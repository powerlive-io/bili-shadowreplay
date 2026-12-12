import type { LlmConfig, LlmProvider } from "./interface";

export function llmUsesEndpoint(provider: LlmProvider): boolean {
  return provider === "custom" || provider === "ollama";
}

export function llmRequiresApiKey(provider: LlmProvider): boolean {
  return provider !== "ollama";
}

export function llmMissingApiKey(config: LlmConfig): boolean {
  return llmRequiresApiKey(config.provider) && !config.api_key_configured;
}

export function llmConnectionReady(config: LlmConfig): boolean {
  return !llmMissingApiKey(config) && (config.provider !== "custom" || !!config.endpoint.trim());
}

export function llmConnectionArgs(config: LlmConfig, apiKey?: string) {
  return {
    provider: config.provider,
    ...(llmUsesEndpoint(config.provider) ? { endpoint: config.endpoint } : {}),
    ...(llmRequiresApiKey(config.provider) && apiKey !== undefined ? { apiKey } : {}),
  };
}
