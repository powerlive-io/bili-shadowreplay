<script lang="ts">
  import { ArrowLeft, Check, ChevronRight, Cpu, Scissors, Settings, Trash2 } from "lucide-svelte";
  import { clipStyles, type ClipPreference } from "../agent/clip-style";
  import { tick } from "svelte";
  import { clickOutside } from "../actions/clickOutside";
  import type { GraphicTemplate, LlmConfig } from "../interface";
  import templates from "../../../src-tauri/crates/native-overlay/src/graphic-templates.json";
  import { invoke, TAURI_ENV } from "../invoker";
  import { llmConnectionArgs, llmConnectionReady } from "../llm";

  let { settings, busy, canClear, onModelChange, onClear, onConfigure, preference, onStyleChange }: {
    settings: LlmConfig | null;
    busy: boolean;
    canClear: boolean;
    onModelChange: (model: string) => Promise<void>;
    onClear: () => void;
    onConfigure?: () => void;
    preference: ClipPreference;
    onStyleChange: (preference: ClipPreference) => void;
  } = $props();

  const id = $props.id();
  let view = $state<"menu" | "model" | "style" | "clear" | null>(null);
  const styles = Object.keys(clipStyles) as ClipPreference["style"][];
  const layouts = Object.keys(templates) as GraphicTemplate[];
  let layout = $state<GraphicTemplate | "auto">("auto");
  let selected = $state<ClipPreference["style"]>("highlight");
  let note = $state("");
  let trigger = $state<HTMLButtonElement>();
  let panel = $state<HTMLDivElement>();
  let draft = $state("");
  let models = $state<string[]>([]);
  let discovery = $state<"loading" | "unavailable" | null>(null);
  let saving = $state(false);
  let error = $state("");
  let discoveryId = 0;
  let currentModel = $derived(settings?.model ?? "");
  let connectionReady = $derived(settings !== null && llmConnectionReady(settings));
  let matches = $derived(models.filter(model => draft === currentModel ||
    model.toLowerCase().includes(draft.trim().toLowerCase())));

  async function show(next: NonNullable<typeof view>) {
    view = next;
    await tick();
    (panel?.querySelector<HTMLElement>("[data-initial-focus]:not(:disabled)") ??
      panel?.querySelector<HTMLElement>("button:not(:disabled)"))?.focus();
  }

  function close(restoreFocus = false) {
    discoveryId++;
    view = null;
    if (restoreFocus) trigger?.focus();
  }

  function applyStyle() {
    if (busy || (selected === "custom" && !note.trim())) return;
    try {
      onStyleChange({ style: selected, note: note.trim(), graphicTemplate: layout === "auto" ? undefined : layout });
      close(true);
    } catch {
      error = "无法保存偏好，请检查本地存储设置。";
    }
  }

  async function chooseModel() {
    draft = currentModel;
    models = [];
    error = "";
    discovery = null;
    void show("model");
    if (!TAURI_ENV || !settings || !connectionReady) return;
    // Use the same desktop-only discovery as Settings. Web never proxies
    // model discovery through the BSR server.
    const request = ++discoveryId;
    discovery = "loading";
    try {
      const found = await invoke<string[]>("list_llm_models", llmConnectionArgs(settings));
      if (request !== discoveryId || view !== "model") return;
      models = [...new Set(found)];
      discovery = models.length ? null : "unavailable";
    } catch {
      if (request === discoveryId && view === "model") discovery = "unavailable";
    }
  }

  async function save(model: string) {
    model = model.trim();
    if (busy || saving || !model || !connectionReady) return;
    if (model === currentModel) { close(true); return; }
    error = "";
    saving = true;
    try {
      await onModelChange(model);
      if (view === "model") close(true);
    } catch {
      error = "未能切换模型，请重试。";
    } finally {
      saving = false;
    }
  }
</script>

<svelte:window onkeydown={e => {
  if (view && e.key === "Escape" && (trigger === document.activeElement || panel?.contains(document.activeElement))) {
    e.preventDefault();
    e.stopPropagation();
    close(true);
  }
}} />

<div class="relative" use:clickOutside={() => { if (view) close(); }} data-no-drag
  onfocusout={e => { if (view && e.relatedTarget instanceof Node && !e.currentTarget.contains(e.relatedTarget)) close(); }}>
  <button bind:this={trigger} type="button" class="titlebar-icon-button" class:active={view !== null}
    title="助手设置" aria-label="助手设置" aria-expanded={view !== null} aria-controls={view ? id : undefined}
    onclick={() => view ? close() : show("menu")}>
    <Settings size={16} />
  </button>
  {#if view}
    <div bind:this={panel} id={id} role="group" aria-label="助手设置选项"
      class="ui-menu absolute right-0 top-full z-30 mt-1.5 w-72 max-w-[calc(100vw-96px)]">
      {#if view === "menu"}
        <button type="button" class="ui-menu-item" onclick={chooseModel}>
          <Cpu size={15} class="shrink-0" />
          <span>选择模型</span>
          <span class="ml-auto truncate text-[11px] text-fg-muted" title={currentModel}>{currentModel || "未选择"}</span>
          <ChevronRight size={13} class="shrink-0" />
        </button>
        <button type="button" class="ui-menu-item" onclick={() => {
          selected = preference.style; note = preference.note;
          layout = preference.graphicTemplate ?? "auto";
          error = ""; void show("style");
        }}>
          <Scissors size={15} class="shrink-0" />
          <span>剪辑风格</span>
          <span class="ml-auto truncate text-[11px] text-fg-muted">{clipStyles[preference.style][0]}{preference.graphicTemplate ? ` · ${templates[preference.graphicTemplate].label}` : ""}</span>
          <ChevronRight size={13} class="shrink-0" />
        </button>
        <button type="button" class="ui-menu-item danger" disabled={!canClear || saving} onclick={() => show("clear")}>
          <Trash2 size={15} /> 清空上下文
        </button>
      {:else}
        <div class="flex items-center gap-1.5 border-b border-line px-1 pb-1.5">
          <button type="button" class="ui-btn ui-btn-icon ui-btn-sm ui-btn-ghost" aria-label="返回助手设置"
            onclick={() => { discoveryId++; void show("menu"); }}><ArrowLeft size={14} /></button>
          <strong class="text-xs font-medium">{view === "model" ? "选择模型" : view === "style" ? "剪辑风格" : "清空上下文"}</strong>
        </div>
        {#if view === "style"}
          <form class="max-h-[calc(100dvh-110px)] overflow-y-auto pt-1" onsubmit={e => { e.preventDefault(); applyStyle(); }}>
            {#each styles as style}
              <button type="button" class="ui-menu-item" aria-pressed={selected === style} disabled={busy}
                data-initial-focus={selected === style ? "" : undefined} onclick={() => selected = style}>
                <span class="min-w-0 text-left">{clipStyles[style][0]}
                  <span class="mt-0.5 block text-[11px] text-fg-muted">{clipStyles[style][1]}</span>
                </span>
                {#if selected === style}<Check size={15} class="ml-auto shrink-0 text-accent-fg" />{/if}
              </button>
            {/each}
            <div class="space-y-2 p-2">
              {#if selected === "custom"}
                <textarea class="ui-input w-full resize-none" aria-label="自定义剪辑偏好" rows="3" maxlength="300"
                  placeholder="例如：保留笑声，不加音效，每段只强调一句弹幕" disabled={busy} bind:value={note}></textarea>
                <p class="text-[11px] text-fg-muted">启用后，偏好会随每条请求发给模型。</p>
              {/if}
              <label class="flex items-center justify-between gap-2 border-t border-line pt-2 text-xs">
                图文版式
                <select class="ui-input w-auto text-xs" aria-label="图文版式" bind:value={layout} disabled={busy}>
                  <option value="auto">自动选版</option>
                  {#each layouts as key}
                    <option value={key}>{templates[key].label}</option>
                  {/each}
                </select>
              </label>
              <p class="text-[11px] leading-4 text-fg-muted">
                {layout === "auto" ? "按画面选择版式，已有工程沿用原版式。" : `${templates[layout].description}。新工程包装时优先使用。`}
                {selected === "original" ? "原味切片默认不加包装。" : ""}
              </p>
              <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] text-fg-muted">{busy ? "当前操作结束后可更改" : "保存在本机，对话要求优先"}</span>
                <button class="ui-btn ui-btn-sm ui-btn-primary" disabled={busy || (selected === "custom" && !note.trim())}>应用</button>
              </div>
              {#if error}<p role="alert" class="text-[11px] text-danger-fg">{error}</p>{/if}
            </div>
          </form>
        {:else if view === "model"}
          {#if connectionReady}
            <form class="space-y-2 p-2" onsubmit={e => { e.preventDefault(); void save(draft); }}>
              <div class="flex gap-1.5">
                <input class="ui-input min-w-0 flex-1" aria-label="模型名称" data-initial-focus
                  bind:value={draft} disabled={busy || saving} placeholder="输入模型名称" />
                <button class="ui-btn ui-btn-sm self-center" disabled={busy || saving || !draft.trim() || draft.trim() === currentModel}>切换</button>
              </div>
              {#if discovery === "loading"}<p role="status" class="text-[11px] text-fg-muted">正在获取模型列表…</p>
              {:else if discovery === "unavailable"}<p class="text-[11px] text-fg-muted">未获取到模型列表，可以直接输入模型名称。</p>{/if}
              {#if matches.length}
                <ul class="max-h-40 overflow-y-auto" aria-label="可用模型">
                  {#each matches as model (model)}
                    <li><button type="button" class="ui-menu-item" disabled={busy || saving} onclick={() => save(model)}>
                      <span class="min-w-0 flex-1 truncate" title={model}>{model}</span>
                      {#if model === currentModel}<Check size={13} class="shrink-0 text-accent-fg" aria-label="当前模型" />{/if}
                    </button></li>
                  {/each}
                </ul>
              {/if}
              <p class="text-[11px] text-fg-muted">{busy && !saving ? "当前操作结束后可以切换。" : "助手和录播总结共用此模型。"}</p>
              {#if error}<p role="alert" class="text-[11px] text-danger-fg">{error}</p>{/if}
            </form>
          {:else}
            <p class="px-2.5 py-2 text-xs text-fg-secondary">请先在设置中配置模型服务。</p>
            <button type="button" class="ui-menu-item" onclick={() => { close(); onConfigure?.(); }}>打开模型设置</button>
          {/if}
        {:else}
          <div class="space-y-2 p-2.5">
            <p class="text-xs leading-relaxed text-fg-secondary">清空当前对话和附件，开始新的上下文。不会删除录播或素材。</p>
            <div class="flex justify-end gap-2">
              <button type="button" class="ui-btn ui-btn-sm" onclick={() => show("menu")}>取消</button>
              <button type="button" class="ui-btn ui-btn-sm ui-btn-danger" disabled={!canClear || saving}
                onclick={() => { if (canClear) { onClear(); close(true); } }}>确认清空</button>
            </div>
          </div>
        {/if}
      {/if}
    </div>
  {/if}
</div>
