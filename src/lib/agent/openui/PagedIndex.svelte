<script lang="ts" generics="T">
  import { getContext, type Snippet } from "svelte";
  import { ChevronDown, ChevronLeft, ChevronRight, ListVideo } from "lucide-svelte";
  import { reportIndexHeading, shelfContext } from "./report-sections";

  let { label, items = [], pageSize = 3, frames = false, rangeLabel, row }: {
    label: string;
    items: T[];
    pageSize?: number;
    frames?: boolean;
    rangeLabel?: (first: T, last: T) => string;
    row: Snippet<[T]>;
  } = $props();
  const inShelf = getContext<boolean>(shelfContext) === true;
  const parentHeading = getContext<(() => string | undefined) | undefined>(reportIndexHeading);
  let hasHeading = $derived(!inShelf && parentHeading?.() !== label);
  let selected = $state(0);
  // An incomplete model statement may not have an array yet.
  let entries = $derived(Array.isArray(items) ? items : []);
  let pages = $derived(Math.ceil(entries.length / pageSize));
  let page = $derived(Math.min(selected, Math.max(0, pages - 1)));
  let start = $derived(page * pageSize);
  let visible = $derived(entries.slice(start, start + pageSize));
  let list: HTMLOListElement;

  function go(to: number) {
    selected = to;
    list.scrollTop = 0;
  }
</script>

{#snippet pager()}
  <nav aria-label="{label}分页">
    {#if rangeLabel}
      <label class="range">
        <select aria-label="跳转到时间段" value={page} onchange={e => go(Number(e.currentTarget.value))}>
          {#each Array(pages) as _, p}
            <option value={p}>{rangeLabel(entries[p * pageSize], entries[Math.min(entries.length, (p + 1) * pageSize) - 1])}</option>
          {/each}
        </select>
        <ChevronDown size={12} aria-hidden="true" />
      </label>
    {:else}
        <span aria-live="polite">{start + 1}–{start + visible.length} / {entries.length}</span>
    {/if}
    <button aria-label="{label}上一页" disabled={page === 0} onclick={() => go(page - 1)}><ChevronLeft size={15} /></button>
    <button aria-label="{label}下一页" disabled={page + 1 >= pages} onclick={() => go(page + 1)}><ChevronRight size={15} /></button>
  </nav>
{/snippet}

<div class="index" class:cues={!!rangeLabel}>
  {#if hasHeading}
    <div class="index-head">
      <div class="name">
        {#if rangeLabel}<ListVideo size={17} aria-hidden="true" />{/if}
        <strong>{label}</strong><span>{entries.length} {rangeLabel ? "个时间点" : "项"}</span>
      </div>
      {#if pages > 1}{@render pager()}{/if}
    </div>
  {/if}
  <ol bind:this={list} aria-label={label} class:frames={frames && entries.length > 1}>
    {#each visible as item}
      <li>{@render row(item)}</li>
    {/each}
  </ol>
  {#if !entries.length}<small>没有找到{label.replace(/列表$/, "")}。</small>{/if}
  {#if !hasHeading && pages > 1}<div class="foot">{@render pager()}</div>{/if}
</div>

<style>
  .index {min-width:0;container-type:inline-size}
  .index-head,.name,nav,.range,.foot {display:flex;align-items:center}
  .index-head {justify-content:space-between;gap:5px 12px;flex-wrap:wrap;margin-bottom:10px}
  .name {gap:8px} .name strong {color:rgb(var(--c-fg));font-size:14px;font-weight:650}
  .name span,nav,.index small {color:rgb(var(--c-fg-muted));font-size:12px;font-variant-numeric:tabular-nums}
  nav {gap:2px;margin-left:auto} nav > span {margin-right:6px}
  .foot {justify-content:flex-end;margin-top:6px}
  .range {position:relative}
  select {appearance:none;width:auto;padding:4px 21px 4px 7px;border:0;border-radius:4px;background:rgb(var(--c-control));color:rgb(var(--c-fg-secondary));font:inherit;cursor:pointer}
  .range :global(svg) {pointer-events:none;position:absolute;right:5px}
  button {display:grid;place-items:center;width:28px;height:28px;border-radius:4px;color:rgb(var(--c-fg-secondary))}
  button:hover:not(:disabled) {background:rgb(var(--c-control-hover))}
  button:focus-visible,select:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:-2px}
  button:disabled {opacity:.4}
  ol {max-height:min(21rem,50vh);overflow:auto;scrollbar-width:thin;list-style:none}
  li {min-width:0}
  li + li {border-top:1px solid rgb(var(--c-line))}
  .cues ol {max-height:min(13rem,35vh)}
  .cues li + li {border:0}
  @container (min-width:28rem) {
    ol.frames {display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px}
    .frames li + li {border:0}
  }
  @container (max-width:22rem) {
    .cues .name {gap:5px}
    .cues .name :global(svg) {display:none}
    .range select {font-size:11px}
  }
  small {display:block;padding:.6rem 0;color:rgb(var(--c-fg-muted))}
</style>
