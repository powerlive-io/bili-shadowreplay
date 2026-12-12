<script lang="ts">
  import { List, RefreshCw } from "lucide-svelte";
  import ProviderPicker from "./ProviderPicker.svelte";
  import { onMount, untrack } from "svelte";
  import type { LlmConfig, LlmProvider } from "../interface";
  import { invoke, TAURI_ENV } from "../invoker";
  import { llmConnectionArgs, llmConnectionReady, llmMissingApiKey, llmRequiresApiKey, llmUsesEndpoint } from "../llm";

  let { initialConfig }: { initialConfig: LlmConfig } = $props();
  const id = $props.id();
  const cloudProviders = ["glm", "kimi", "deepseek", "openrouter", "openai"] as const;
  const providers: Record<LlmProvider, { name: string; example: string; logo?: string }> = {
    glm: { name: "GLM", example: "glm-5.4", logo: "glm" },
    kimi: { name: "Kimi", example: "kimi-k3.1-pro", logo: "kimi" },
    deepseek: { name: "DeepSeek", example: "deepseek-flash", logo: "deepseek" },
    openrouter: { name: "OpenRouter", example: "openai/gpt-4.1-mini", logo: "openrouter" },
    openai: { name: "OpenAI", example: "gpt-4.1-mini", logo: "openai" },
    ollama: { name: "Ollama", example: "qwen3:8b", logo: "ollama" },
    custom: { name: "自定义", example: "输入服务商提供的模型名称" },
  };

  const initial = untrack(() => normalize(initialConfig));
  function pickerOption(value: LlmProvider, detail?: string) {
    const { name, logo } = providers[value];
    return { value, name, logo: logo && `imgs/model-providers/${logo}.svg`, detail };
  }
  const presets = cloudProviders.map(value => pickerOption(value));
  const other = [pickerOption("ollama", "本地服务"), pickerOption("custom", "OpenAI 兼容")];
  let saved = $state.raw(initial);
  let draft = $state({ ...initial });
  let keyInput = $state("");
  let clearKey = $state(false);
  let apiKey = $derived(clearKey ? "" : keyInput.trim() || undefined);
  let sameConnection = $derived(
    draft.provider === saved.provider && cleanEndpoint(draft.endpoint) === saved.endpoint,
  );
  let hasSavedKey = $derived(sameConnection && saved.api_key_configured);
  let next = $derived({
    ...normalize(draft),
    api_key_configured: apiKey === undefined ? hasSavedKey : !!apiKey,
  });
  let dirty = $derived(
    !sameConnection || apiKey !== undefined || saved.model !== next.model,
  );
  let provider = $derived(providers[draft.provider] ?? providers.custom);
  let missing = $derived([
    next.provider === "custom" && !next.endpoint && "API Endpoint",
    llmMissingApiKey(next) && "API Key",
    !next.model && "模型名称",
  ].filter(Boolean).join("、"));
  let saving = $state(false);
  let saveNotice = $state("");
  let saveError = $state("");
  let models = $state<string[] | null>(null);
  let discovering = $state(false);
  let discoveryError = $state("");
  let discoveryId = 0;
  let modelInput: HTMLInputElement;

  function cleanEndpoint(value: string) {
    return value.trim().replace(/\/+$/, "");
  }

  function normalize(config: LlmConfig): LlmConfig {
    return {
      provider: config.provider,
      endpoint: llmUsesEndpoint(config.provider) ? cleanEndpoint(config.endpoint) : "",
      api_key_configured: config.api_key_configured,
      model: config.model.trim(),
    };
  }

  function clearSaveStatus() {
    saveNotice = "";
    saveError = "";
  }

  function closeDiscovery() {
    discoveryId++;
    models = null;
    discovering = false;
    discoveryError = "";
  }

  function connectionChanged() {
    closeDiscovery();
    clearSaveStatus();
  }

  function chooseProvider(provider: LlmProvider) {
    draft = provider === saved.provider
      ? { ...saved }
      : { provider, endpoint: "", api_key_configured: false, model: "" };
    keyInput = "";
    clearKey = false;
    connectionChanged();
  }

  function editEndpoint(value: string) {
    if (cleanEndpoint(value) !== cleanEndpoint(draft.endpoint)) {
      keyInput = "";
      clearKey = false;
    }
    draft.endpoint = value;
    connectionChanged();
  }

  async function toggleModels() {
    if (models !== null) {
      closeDiscovery();
      return;
    }
    if (discovering || !llmConnectionReady(next)) return;
    const request = ++discoveryId;
    discovering = true;
    discoveryError = "";
    try {
      const list = await invoke<string[]>("list_llm_models", llmConnectionArgs(next, apiKey));
      if (request !== discoveryId) return;
      if (list.length) models = list;
      else discoveryError = "未获取到可用模型，请直接输入模型名称。";
    } catch {
      if (request === discoveryId) {
        discoveryError = "未能获取模型列表，请检查连接设置，或直接输入模型名称。";
      }
    } finally {
      if (request === discoveryId) discovering = false;
    }
  }

  function selectModel(model: string) {
    if (!model) return;
    draft.model = model;
    closeDiscovery();
    clearSaveStatus();
    modelInput?.focus();
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (saving || !dirty) return;
    const config = next;
    saving = true;
    clearSaveStatus();
    closeDiscovery();
    try {
      await invoke("update_llm_config", { ...llmConnectionArgs(config, apiKey), model: config.model });
      saved = config;
      draft = { ...config };
      keyInput = "";
      clearKey = false;
      saveNotice = "模型配置已保存";
      window.dispatchEvent(new CustomEvent("llm-config-updated"));
    } catch (error) {
      saveError = `模型配置未保存：${error}`;
    } finally {
      saving = false;
    }
  }

  function syncModel(event: Event) {
    const model = (event as CustomEvent<{ model?: string }>).detail?.model;
    if (typeof model !== "string") return;
    // The assistant only changes the saved model; leave a draft for another
    // provider (or a manually edited model) untouched.
    if (draft.provider === saved.provider && draft.model === saved.model) draft.model = model;
    saved = { ...saved, model };
  }

  onMount(() => {
    window.addEventListener("llm-config-updated", syncModel);
    return () => window.removeEventListener("llm-config-updated", syncModel);
  });
</script>

<form class="ui-card divide-y divide-line" data-setting="llm" onsubmit={save} autocomplete="off">
  <ProviderPicker setting="llm-provider" title="模型提供商" hint="保存后生效。AI 助手、录播总结和 AI 封面共用此配置。"
    {presets} {other} selected={draft.provider} disabled={saving} onchoose={chooseProvider} />

  <fieldset class="min-w-0 px-4 py-3" disabled={saving}>
    <legend class="sr-only">{provider.name} 连接设置</legend>
    <div class="grid max-w-[45rem] grid-cols-[repeat(auto-fit,minmax(min(100%,14rem),1fr))] gap-3">
      {#if llmUsesEndpoint(draft.provider)}
        <div class:col-span-full={draft.provider === "custom"} class="min-w-0" data-setting="llm-endpoint">
          <label for="{id}-endpoint" class="ui-label block">API Endpoint</label>
          <input
            id="{id}-endpoint"
            class="ui-input mt-1.5 w-full"
            type="url"
            required={draft.provider === "custom"}
            value={draft.endpoint}
            oninput={(event) => editEndpoint(event.currentTarget.value)}
            placeholder={draft.provider === "ollama" ? "http://localhost:11434" : "https://example.com/v1"}
            aria-describedby="{id}-endpoint-help"
            spellcheck={false}
          />
          <p id="{id}-endpoint-help" class="ui-hint mt-1.5">
            {draft.provider === "ollama" ? "留空则使用本机 Ollama。" : "填写兼容 Chat Completions 的基础地址。更换地址后需重新填写密钥。"}
          </p>
        </div>
      {/if}
      {#if llmRequiresApiKey(draft.provider)}
        <div class="min-w-0" data-setting="llm-api-key">
          <label for="{id}-key" class="ui-label block">API Key</label>
          <input
            id="{id}-key"
            class="ui-input mt-1.5 w-full"
            type="password"
            autocomplete="new-password"
            bind:value={keyInput}
            oninput={connectionChanged}
            disabled={clearKey}
            required={saved.api_key_configured && !sameConnection}
            placeholder={hasSavedKey ? "已配置，留空保留原密钥" : "未配置，请输入 API Key"}
            aria-describedby="{id}-key-help"
          />
          <p id="{id}-key-help" class="ui-hint mt-1.5">密钥保存在运行 BSR 的机器上，不会回显。</p>
          {#if hasSavedKey}
            <label class="ui-hint mt-1.5 flex items-center gap-1.5">
              <input type="checkbox" bind:checked={clearKey} onchange={connectionChanged} />
              保存时清除密钥
            </label>
          {/if}
        </div>
      {/if}
      <div class="min-w-0" data-setting="llm-model">
        <label for="{id}-model" class="ui-label block">模型名称</label>
        <div class="mt-1.5 flex gap-2">
          <input
            id="{id}-model"
            class="ui-input min-w-0 flex-1"
            bind:this={modelInput}
            bind:value={draft.model}
            oninput={clearSaveStatus}
            placeholder={provider.example}
            aria-describedby="{id}-model-help"
            spellcheck={false}
          />
          {#if TAURI_ENV}
            <button
              class="ui-btn"
              type="button"
              onclick={toggleModels}
              disabled={discovering || !llmConnectionReady(next)}
              aria-expanded={models !== null}
              aria-controls={models === null ? undefined : `${id}-models`}
              title="获取模型列表"
            >
              {#if discovering}<RefreshCw size={13} class="motion-safe:animate-spin" />{:else}<List size={14} />{/if}
              {discovering ? "获取中…" : models ? "收起列表" : "模型列表"}
            </button>
          {/if}
        </div>
        <p id="{id}-model-help" class="ui-hint mt-1.5">
          {TAURI_ENV ? "从列表选择，或直接输入模型名称。" : "输入服务商提供的模型名称。"}
        </p>
        {#if models}
          <select
            id="{id}-models"
            class="ui-input mt-2 w-full"
            aria-label="从模型列表选择"
            value=""
            onchange={(event) => selectModel(event.currentTarget.value)}
          >
            <option value="" disabled>选择模型（{models.length} 个）</option>
            {#each models as model (model)}
              <option value={model}>{model}</option>
            {/each}
          </select>
        {/if}
        {#if discoveryError}
          <p role="status" class="mt-1.5 text-xs text-danger-fg">{discoveryError}</p>
        {/if}
      </div>
    </div>
  </fieldset>

  <div class="px-4 py-3">
    <div class="flex max-w-[45rem] flex-wrap items-center gap-2">
      {#if saveError}
        <p role="alert" class="min-w-0 flex-1 break-words text-xs text-danger-fg">{saveError}</p>
      {:else}
        <p role="status" class="text-xs {saveNotice && !missing ? 'text-success-fg' : 'text-fg-muted'}">
          {saving ? "正在保存…" : saveNotice || (dirty ? "有未保存的更改" : "")}
          {#if !saving && missing}
            使用前还需填写{missing}。
          {/if}
        </p>
      {/if}
      <div class="ml-auto flex gap-2">
        {#if dirty}
          <button class="ui-btn ui-btn-ghost" type="button" disabled={saving} onclick={() => chooseProvider(saved.provider)}>还原</button>
        {/if}
        <button class="ui-btn ui-btn-primary" type="submit" disabled={saving || !dirty}>保存配置</button>
      </div>
    </div>
  </div>
</form>
