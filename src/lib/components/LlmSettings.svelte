<script lang="ts">
  import { Check, List, Plug, RefreshCw } from "lucide-svelte";
  import { onMount, untrack } from "svelte";
  import type { LlmConfig, LlmProvider } from "../interface";
  import { invoke, TAURI_ENV } from "../invoker";
  import { llmConnectionArgs, llmConnectionReady, llmRequiresApiKey, llmUsesEndpoint } from "../llm";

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
  let saved = $state.raw(initial);
  let draft = $state({ ...initial });
  let next = $derived(normalize(draft));
  let dirty = $derived(
    saved.provider !== next.provider || saved.endpoint !== next.endpoint ||
    saved.api_key !== next.api_key || saved.model !== next.model,
  );
  let provider = $derived(providers[draft.provider] ?? providers.custom);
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
      api_key: llmRequiresApiKey(config.provider) ? config.api_key.trim() : "",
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
      : { provider, endpoint: "", api_key: "", model: "" };
    connectionChanged();
  }

  function editEndpoint(value: string) {
    if (
      draft.provider === "custom" && saved.provider === "custom" &&
      cleanEndpoint(value) !== saved.endpoint && draft.api_key === saved.api_key
    ) {
      // Do not send a saved key to a new custom destination by accident.
      draft.api_key = "";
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
      const list = await invoke<string[]>("list_llm_models", llmConnectionArgs(next));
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
      await invoke("update_llm_config", { ...llmConnectionArgs(config), model: config.model });
      saved = config;
      draft = { ...config };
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

{#snippet providerOption(value: LlmProvider, compact: boolean)}
  {@const option = providers[value]}
  <label class="block min-w-0">
    <input
      class="peer sr-only"
      type="radio"
      name="{id}-provider"
      {value}
      checked={draft.provider === value}
      onchange={() => chooseProvider(value)}
    />
    <span class="relative flex h-full min-w-0 cursor-pointer rounded-[8px] border border-line bg-surface text-fg hover:border-line-strong hover:bg-control peer-checked:border-accent peer-checked:bg-accent-soft peer-focus:outline peer-focus:outline-2 peer-focus:outline-offset-2 peer-focus:outline-accent peer-disabled:cursor-default peer-disabled:opacity-60 {compact
      ? 'items-center gap-2 py-1.5 pl-2.5 pr-7'
      : 'min-h-[76px] flex-col items-start justify-center gap-1.5 px-2 py-2'}">
      {#if option.logo}
        <span class="inline-flex shrink-0 items-center justify-center rounded-[7px] border border-slate-200 bg-white {compact ? 'h-6 w-6' : 'h-8 w-8'}">
          <img src="{import.meta.env.BASE_URL}imgs/model-providers/{option.logo}.svg" alt="" width={compact ? 15 : 21} height={compact ? 15 : 21} class="block" />
        </span>
      {:else}
        <Plug class="mx-1 h-4 w-4 shrink-0 text-fg-muted" aria-hidden="true" />
      {/if}
      <span class="text-xs font-semibold">{option.name}</span>
      {#if compact}
        <span class="text-[11px] text-fg-muted">{value === "ollama" ? "本地服务" : "OpenAI 兼容"}</span>
      {/if}
      {#if draft.provider === value}
        <span class="absolute right-2 grid h-4 w-4 place-items-center rounded-full bg-accent-fg text-surface {compact ? '' : 'top-2'}" aria-hidden="true">
          <Check size={11} strokeWidth={3} />
        </span>
      {/if}
    </span>
  </label>
{/snippet}

<form class="ui-card divide-y divide-line" data-setting="llm" onsubmit={save} autocomplete="off">
  <fieldset class="min-w-0 px-4 py-3" data-setting="llm-provider" disabled={saving}>
    <legend class="sr-only">模型提供商</legend>
    <h3 class="ui-label">模型提供商</h3>
    <p class="ui-hint mt-0.5">AI 助手、录播总结和 AI 封面共用此配置。</p>
    <div class="mt-3 grid max-w-[45rem] grid-cols-[repeat(auto-fit,minmax(min(100%,5.4rem),1fr))] gap-2">
      {#each cloudProviders as value (value)}
        {@render providerOption(value, false)}
      {/each}
    </div>
    <div class="mt-2 flex flex-wrap gap-2">
      {@render providerOption("ollama", true)}
      {@render providerOption("custom", true)}
    </div>
  </fieldset>

  <fieldset class="min-w-0 px-4 py-3" disabled={saving}>
    <legend class="sr-only">{provider.name} 连接设置</legend>
    <div class="grid max-w-[50rem] grid-cols-[repeat(auto-fit,minmax(min(100%,14rem),1fr))] gap-3">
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
            bind:value={draft.api_key}
            oninput={connectionChanged}
            placeholder="输入 API Key"
            aria-describedby="{id}-key-help"
          />
          <p id="{id}-key-help" class="ui-hint mt-1.5">密钥保存在运行 BSR 的机器上。</p>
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

  <div class="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
    {#if saveError}
      <p role="alert" class="min-w-0 flex-1 break-words text-xs text-danger-fg">{saveError}</p>
    {:else}
      <p role="status" class="text-xs {saveNotice ? 'text-success-fg' : 'text-fg-muted'}">
        {saving ? "正在保存…" : saveNotice || (dirty ? "有未保存的更改" : "")}
      </p>
    {/if}
    <div class="ml-auto flex gap-2">
      {#if dirty}
        <button class="ui-btn ui-btn-ghost" type="button" disabled={saving} onclick={() => chooseProvider(saved.provider)}>还原</button>
      {/if}
      <button class="ui-btn ui-btn-primary" type="submit" disabled={saving || !dirty}>保存配置</button>
    </div>
  </div>
</form>
