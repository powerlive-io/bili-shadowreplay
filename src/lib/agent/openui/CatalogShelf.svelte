<script lang="ts">
  import { setContext, type Snippet } from "svelte";
  import { Clapperboard, Film, Images, Radio } from "lucide-svelte";
  import { shelfContext, type CatalogCategory, type ShelfTab } from "./report-sections";

  let { tabs, renderNode }: { tabs: ShelfTab[]; renderNode: Snippet<[unknown]> } = $props();
  const id = $props.id();
  const icons = { ArchiveList: Film, MaterialList: Images, ProjectList: Clapperboard, RoomList: Radio };
  setContext(shelfContext, true);
  let selected = $state<CatalogCategory>();
  let visited = $state<CatalogCategory[]>([]);
  let active = $derived(tabs.find(t => t.kind === selected) ?? tabs[0]);

  function choose(tab: ShelfTab) {
    if (!visited.includes(active.kind)) visited = [...visited, active.kind];
    selected = tab.kind;
  }
  function keydown(e: KeyboardEvent, index: number) {
    const next = e.key === "ArrowRight" ? (index + 1) % tabs.length
      : e.key === "ArrowLeft" ? (index + tabs.length - 1) % tabs.length
      : e.key === "Home" ? 0 : e.key === "End" ? tabs.length - 1 : -1;
    if (next < 0) return;
    e.preventDefault();
    choose(tabs[next]);
    document.getElementById(`${id}-${tabs[next].kind}`)?.focus();
  }
</script>

<div class="shelf">
  <div role="tablist" aria-label="媒体类型" class="tabs">
    {#each tabs as tab, i (tab.kind)}
      {@const Icon = icons[tab.kind]}
      <button type="button" role="tab" id="{id}-{tab.kind}" aria-controls="{id}-panel-{tab.kind}" aria-label="{tab.label}，{tab.count} 项"
        aria-selected={tab.kind === active.kind} tabindex={tab.kind === active.kind ? 0 : -1}
        onclick={() => choose(tab)} onkeydown={e => keydown(e, i)}>
        <Icon size={15} aria-hidden="true" />{tab.label}<span>{tab.count}</span>
      </button>
    {/each}
  </div>
  {#each tabs as tab (tab.kind)}
    <div role="tabpanel" id="{id}-panel-{tab.kind}" aria-labelledby="{id}-{tab.kind}" tabindex="0" hidden={tab.kind !== active.kind}>
      {#if tab.kind === active.kind || visited.includes(tab.kind)}
        {@render renderNode(tab.node)}
      {/if}
    </div>
  {/each}
</div>

<style>
  .shelf {min-width:0}
  .tabs {display:flex;gap:clamp(8px,2vw,24px);border-bottom:1px solid rgb(var(--c-line));margin-bottom:14px;overflow-x:auto;scrollbar-width:thin}
  button {display:inline-flex;align-items:center;gap:6px;white-space:nowrap;min-height:38px;padding:0 2px;border-bottom:2px solid transparent;color:rgb(var(--c-fg-secondary));font-size:13px}
  button[aria-selected=true] {color:rgb(var(--c-accent-fg));border-color:currentColor;font-weight:650}
  button:hover {color:rgb(var(--c-fg))}
  button:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:-3px}
  [role="tabpanel"]:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:2px;border-radius:4px}
  button span {font-size:11px;font-variant-numeric:tabular-nums}
  @container (max-width:24rem) { .tabs {gap:12px} button {gap:4px;font-size:12px} button :global(svg) {display:none} }
</style>
