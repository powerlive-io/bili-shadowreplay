<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import { setContext } from "svelte";
  import CatalogShelf from "./CatalogShelf.svelte";
  import { reportIndexHeading, reportSections, sharedIndexHeading } from "./report-sections";
  let { props, renderNode }: ComponentRenderProps<{
    title: string;
    summary: string;
    sections: unknown[];
  }> = $props();
  let sections = $derived(reportSections(props.sections));
  let namedIndex = $derived(sharedIndexHeading(sections, props.title));
  setContext(reportIndexHeading, () => namedIndex?.label);
</script>

<section class="report">
  <header>
    <div class="heading"><h3>{props.title}</h3>{#if namedIndex}<span>{namedIndex.count}</span>{/if}</div>
    {#if props.summary}<p>{props.summary}</p>{/if}
  </header>
  {#each sections as section}
    {#if section.kind === "content"}
      {@render renderNode(section.node)}
    {:else if section.tabs.length === 1}
      {@render renderNode(section.tabs[0].node)}
    {:else}
      <CatalogShelf tabs={section.tabs} {renderNode} />
    {/if}
  {/each}
</section>

<style>
  .report {container-type:inline-size;display:grid;min-width:0;gap:12px;padding-block:4px;color:inherit;font-size:14px;line-height:1.65}
  .heading {display:flex;align-items:baseline;flex-wrap:wrap;gap:8px}
  h3 {font-size:16px;font-weight:650;line-height:1.45;overflow-wrap:anywhere}
  .heading span {font-size:12px;color:rgb(var(--c-fg-muted));font-variant-numeric:tabular-nums}
  p {max-width:72ch;margin-top:2px;font-size:13px;color:rgb(var(--c-fg-secondary));overflow-wrap:anywhere}
</style>
