<script lang="ts">
  import { cardIcons, type TextCard } from "../../cover-elements";
  import type { GraphicTemplate, GraphicTextRole, TextOverlay } from "../../interface";
  import { graphicStyle, templates, textLabels } from "./graphic-templates";
  import { LIBRARY_LIMIT, loadGraphics, savedGraphic, storeGraphics, type SavedGraphic } from "./graphic-library";

  interface Props {
    template: GraphicTemplate;
    selected: TextOverlay | null;
    onSwitch: (template: GraphicTemplate) => void;
    onAdd: (role: GraphicTextRole) => void;
    onApply: (role: GraphicTextRole) => void;
    onCard: (card: TextCard) => void;
    onInsert: (entry: SavedGraphic) => void;
  }

  let { template, selected, onSwitch, onAdd, onApply, onCard, onInsert }: Props = $props();
  const choices = Object.keys(templates) as GraphicTemplate[];
  const roles = (Object.keys(textLabels) as GraphicTextRole[]).filter((role) => role !== "card");
  const icons = { none: "无图标", signal: "信号", replay: "回放", spark: "闪光", person: "人物" };
  const marks = Object.keys(icons) as TextCard["icon"][];
  const card = $derived(selected?.element.card);
  let library = $state(loadGraphics());
  let name = $state("");
  let error = $state("");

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

<section class="mb-3 shrink-0 space-y-1.5" aria-label="图文版式">
  <div class="flex items-center justify-between">
    <h4 class="text-[12px] font-medium text-fg-secondary">图文版式</h4>
    <span class="text-[11px] text-fg-muted">切换会重排已套版图层</span>
  </div>
  <div class="grid grid-cols-3 gap-1">
    {#each choices as key (key)}
      {@const layout = templates[key]}
      <button
        type="button"
        class="tool-button flex-col !h-auto !gap-0 !py-1"
        class:active={template === key}
        aria-pressed={template === key}
        title={layout.description}
        onclick={() => onSwitch(key)}
      >
        <svg viewBox="0 0 1920 1080" class="w-full rounded bg-black/30" aria-hidden="true">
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
  <p class="text-[11px] leading-4 text-fg-muted">{templates[template].description}</p>
  {#snippet row(apply: boolean)}
    <div class="grid grid-cols-[auto_repeat(4,minmax(0,1fr))] items-center gap-1">
      <span class="text-[11px] text-fg-muted">{apply ? "套用" : "新增"}</span>
      {#each roles as role (role)}
        {@const action = apply ? "将选中文字设为" : "在播放位置新增"}
        {@const label = `${action}${textLabels[role]}，单行最多 ${templates[template][role].limit} 字`}
        <button
          type="button"
          class="tool-button !px-0"
          class:active={apply && selected?.graphic_role === role}
          aria-pressed={apply ? selected?.graphic_role === role : undefined}
          title={label}
          aria-label={label}
          onclick={() => apply ? onApply(role) : onAdd(role)}
        >{textLabels[role]}</button>
      {/each}
    </div>
  {/snippet}
  {@render row(false)}
  {#if selected}
    {@render row(true)}
  {/if}
  <div class="flex gap-1">
    <button type="button" class="tool-button min-w-0 flex-1" onclick={() => onAdd("card")}>
      <svg viewBox="0 0 24 24" class="h-3.5 w-3.5" aria-hidden="true"><path fill="currentColor" d={cardIcons.signal}/></svg>
      新增信息卡
    </button>
    {#if selected}
      <button type="button" class="tool-button" class:active={selected.graphic_role === "card"}
        onclick={() => onApply("card")}>{card ? "重新套版" : "转为信息卡"}</button>
    {/if}
  </div>
  {#if card}
    <div class="grid grid-cols-5 gap-1" role="group" aria-label="信息卡图标">
      {#each marks as icon}
        <button type="button" class="tool-button" title={icons[icon]} aria-label={icons[icon]}
          aria-pressed={card.icon === icon} class:active={card.icon === icon}
          onclick={() => onCard({ ...card, icon })}>
          {#if icon === "none"}无{:else}
            <svg viewBox="0 0 24 24" class="h-4 w-4" aria-hidden="true"><path fill="currentColor" d={cardIcons[icon]}/></svg>
          {/if}
        </button>
      {/each}
    </div>
    {#key selected.id}
      <input type="text" class="panel-input" aria-label="信息卡说明" placeholder="说明（选填，最多 14 字）"
        value={card.detail}
        onchange={(event) => {
          const field = event.currentTarget;
          field.value = [...field.value.trim().replace(/[\u2028\u2029]/g, " ")].slice(0, 14).join("");
          onCard({ ...card, detail: field.value });
        }} />
    {/key}
    <p class="text-[11px] text-fg-muted">双击画面改标题。套用普通文字角色会移除说明和图标。</p>
  {/if}
  <details class="text-xs" ontoggle={() => { library = loadGraphics(); }}>
    <summary class="cursor-pointer py-1 text-fg-secondary">我的版式（{library.length}）</summary>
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
</section>
