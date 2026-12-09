<script module lang="ts">
  import { z } from "zod/v4";

  export const schema = z.object({
    moments: z.array(z.object({ time: z.string(), note: z.string() })),
  });
</script>

<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import PagedIndex from "./PagedIndex.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<PagedIndex label="录播时间线" items={props.moments} pageSize={4}
  rangeLabel={(first, last) => first?.time === last?.time ? first?.time ?? "…" : `${first?.time ?? "…"} – ${last?.time ?? "…"}`}>
  {#snippet row(moment)}
    <div class="moment">
      <span class="time">{moment?.time}</span>
      <span>{moment?.note}</span>
    </div>
  {/snippet}
</PagedIndex>
<style>
  .moment {display:grid;grid-template-columns:clamp(4.4rem,14%,6.3rem) minmax(0,1fr);position:relative;align-items:baseline;gap:16px;padding:5px 0 5px 15px;font-size:13px;line-height:1.55;overflow-wrap:anywhere}
  .moment::before {content:"";position:absolute;top:0;bottom:0;left:3px;border-left:1px solid rgb(var(--c-line-strong))}
  .moment::after {content:"";position:absolute;left:0;top:12px;width:7px;height:7px;border:1.5px solid rgb(var(--c-accent-fg));border-radius:50%;background:rgb(var(--c-surface))}
  .time {color:rgb(var(--c-fg-secondary));font:12px/1.5 ui-monospace,monospace}
</style>
