<script lang="ts">
  import { Check, Plus, Replace } from "lucide-svelte";
  import { newText } from "../../cover-elements";
  import type { GraphicTemplate, GraphicTextRole, TextOverlay } from "../../interface";
  import { drawText } from "../cover/render";
  import { graphicStyle, templates, textLabels } from "./graphic-templates";
  import { LIBRARY_LIMIT, loadGraphics, savedGraphic, storeGraphics, type SavedGraphic } from "./graphic-library";

  interface Props {
    template: GraphicTemplate;
    selected: TextOverlay | null;
    onSwitch: (template: GraphicTemplate) => void;
    onAdd: (role: GraphicTextRole) => void;
    onApply: (role: GraphicTextRole) => void;
    onInsert: (entry: SavedGraphic) => void;
  }

  let { template, selected, onSwitch, onAdd, onApply, onInsert }: Props = $props();
  const choices = Object.keys(templates) as GraphicTemplate[];
  const roles = (Object.keys(textLabels) as GraphicTextRole[]).filter((role) => role !== "card");
  let applyTo = $state<string | null>(null);
  let applying = $derived(!!selected && selected.id === applyTo);
  let library = $state(loadGraphics());
  let name = $state("");
  let error = $state("");

  function sample(canvas: HTMLCanvasElement, role: GraphicTextRole) {
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const slot = templates[template][role];
    const text = newText([], { x: canvas.width / 2, y: canvas.height / 2 }, graphicStyle(slot.style));
    text.content = textLabels[role];
    // Keep small captions legible while preserving the title hierarchy.
    text.fontSize = Math.round(24 + slot.size * 0.36);
    if (role === "card") {
      text.card = { design: template, accent: templates[template].card.accent, icon: "signal", detail: "补充说明" };
    }
    drawText(ctx, text);
  }

  function saveLibrary(next: SavedGraphic[]) {
    if (!storeGraphics(next)) {
      error = "无法保存，请检查样式或本机存储空间。";
      return;
    }
    library = next;
    name = error = "";
  }

  function saveCurrent() {
    if (!selected || !name.trim()) return;
    const entries = loadGraphics();
    if (entries.some(entry => entry.name === name.trim())) {
      error = "名称已存在，请换一个名称。";
      return;
    }
    saveLibrary([savedGraphic(name, selected), ...entries]);
  }
</script>

<details class="preset-section" open>
  <summary>图文版式<span class="ml-auto text-[10px] font-normal text-fg-muted">切换会重排已套版图层</span></summary>
  <div class="preset-grid grid-cols-3">
    {#each choices as key (key)}
      {@const layout = templates[key]}
      <button
        type="button"
        class="preset-tile"
        aria-pressed={template === key}
        title={layout.description}
        onclick={() => onSwitch(key)}
      >
        <svg viewBox="0 0 1920 1080" class="w-full rounded bg-[#101722]" aria-hidden="true">
          <path d="M0 780L380 560L780 880L1370 620L1920 860V1080H0Z" fill="#283549" />
          <path d="M0 900L420 720L1200 1020L1920 800V1080H0Z" fill="#3b4b62" />
          {#each roles as role}
            {@const slot = layout[role]}
            {@const style = graphicStyle(slot.style)}
            {@const width = slot.size * Math.min(7, slot.limit)}
            <rect
              x={slot.x - width / 2} y={slot.y - slot.size / 2}
              {width} height={slot.size} rx="18" fill={style.background ?? style.fill}
              stroke={style.background ? style.fill : "none"} stroke-width="12"
            />
          {/each}
          <circle cx={layout.sticker.x} cy={layout.sticker.y} r={layout.sticker.size / 2} fill="currentColor" />
        </svg>
        {layout.label}
      </button>
    {/each}
  </div>
  <p class="mt-1.5 text-[11px] leading-4 text-fg-muted">{templates[template].description}</p>
  <div class="mt-2 flex h-7 items-center justify-between">
    <h4 class="text-xs font-medium text-fg-secondary">版式元素</h4>
    {#if selected}
      <div class="mode" role="group" aria-label="版式元素操作">
        <button type="button" aria-pressed={!applying} onclick={() => (applyTo = null)}>新增</button>
        <button type="button" aria-pressed={applying} onclick={() => (applyTo = selected.id)}>套用选中</button>
      </div>
    {/if}
  </div>
  <div class="role-grid">
    {#key template}
      {#each [...roles, "card" as const] as role (role)}
        {@const action = applying ? "将选中文字设为" : "在播放位置新增"}
        {@const label = `${action}${textLabels[role]}，单行最多 ${templates[template][role].limit} 字`}
        <button
          type="button"
          class="preset-tile"
          class:card-sample={role === "card"}
          aria-pressed={applying ? selected.graphic_role === role : undefined}
          title={label}
          aria-label={label}
          onclick={() => applying ? onApply(role) : onAdd(role)}
        >
          <canvas width="300" height="132" use:sample={role} aria-hidden="true"></canvas>
          <span class="role-caption">
            最多 {templates[template][role].limit} 字
            {#if !applying}
              <Plus size={13} />
            {:else if selected.graphic_role === role}
              <Check size={13} />
            {:else}
              <Replace size={13} />
            {/if}
          </span>
        </button>
      {/each}
    {/key}
  </div>
</details>
  <details class="preset-section text-xs" ontoggle={() => { library = loadGraphics(); }}>
    <summary>我的版式（{library.length}）</summary>
    <p class="mb-2 text-[11px] leading-4 text-fg-muted">选中文字或信息卡，保存外观、位置和预设动效到本机。不保存文案和关键帧。点击名称插入独立图层。</p>
    {#if selected}
      <form class="mb-1 flex gap-1" onsubmit={(event) => { event.preventDefault(); saveCurrent(); }}>
        <input class="panel-input min-w-0 flex-1" aria-label="版式名称" placeholder="版式名称" maxlength="32" bind:value={name}/>
        <button class="tool-button" type="submit" disabled={!name.trim() || library.length >= LIBRARY_LIMIT}>保存版式</button>
      </form>
    {/if}
    {#if error}<p role="alert" class="text-[11px] text-danger">{error}</p>{/if}
    {#each library as entry (entry.name)}
      <div class="flex items-center gap-1 py-0.5">
        <button type="button" class="tool-button min-w-0 flex-1 !justify-start" title={`插入「${entry.name}」`} onclick={() => onInsert(entry)}>
          <span class="rounded px-1 text-[11px]" style:background={entry.layout.background} style:color={entry.layout.fill}>{entry.layout.card ? "卡" : "字"}</span>
          <span class="truncate">{entry.name}</span>
        </button>
        <button type="button" class="icon-button" aria-label={`移除版式「${entry.name}」`}
          onclick={() => saveLibrary(loadGraphics().filter(item => item.name !== entry.name))}>移除</button>
      </div>
    {/each}
  </details>

<style>
  .mode {
    display: flex;
    padding: 2px;
    border-radius: 6px;
    background: #0f131a;
    font-size: 11px;
    color: #a8b3c3;
  }

  .mode button {
    padding: 3px 8px;
    border-radius: 4px;
  }

  .mode [aria-pressed="true"] {
    color: #90d5ff;
    background: #173754;
  }

  .role-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
    margin-top: 5px;
  }

  .role-grid canvas {
    width: 100%;
    height: 42px;
    object-fit: contain;
  }

  .role-caption {
    display: flex;
    width: 100%;
    align-items: center;
    justify-content: space-between;
    padding: 0 5px;
    font-size: 10px;
    color: #a8b3c3;
  }

  .role-grid .card-sample {
    grid-column: span 2;
    flex-direction: row;
  }

  .card-sample canvas {
    width: 50%;
  }

  .preset-tile:hover .role-caption,
  .preset-tile[aria-pressed="true"] .role-caption {
    color: #75c9ff;
  }
</style>
