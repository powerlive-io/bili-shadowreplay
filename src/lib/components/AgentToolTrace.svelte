<script lang="ts">
  import { ListTree, ChevronRight, LoaderCircle, Check, CircleAlert } from "lucide-svelte";
  import type { ToolCall } from "../agent/messages";
  import { toolLabel } from "../agent/tool-label";

  let { calls, runningIds = [], resolution = () => "none" }: {
    calls: ToolCall[];
    runningIds?: string[];
    resolution?: (id: string) => "none" | "confirmed" | "rejected";
  } = $props();
  let running = $derived(calls.find(c => runningIds.includes(c.id)));
  let failed = $derived(calls.filter(c => c.error).length);
</script>

{#if calls.length}
  <details class="trace">
    <summary>
      {#if running}<LoaderCircle size={14} class="motion-safe:animate-spin" />{:else}<ListTree size={14} />{/if}
      <span>{running ? toolLabel(running.name) + "中…" : "工具记录"}</span>
      <span class="count">{calls.length}</span>
      {#if failed}<span class="text-danger-fg">{failed} 项失败</span>{/if}
      <ChevronRight size={13} class="chevron" />
    </summary>
    <ol>
      {#each calls as call (call.id)}
        <li>
          <details>
            <summary>
              {#if call.error}<CircleAlert size={13} class="text-danger-fg" />
              {:else if runningIds.includes(call.id)}<LoaderCircle size={13} class="motion-safe:animate-spin" />
              {:else}<Check size={13} />{/if}
              <span>{toolLabel(call.name)}</span>
              <small>{call.error ? "失败" : runningIds.includes(call.id) ? "运行中" : call.executed ? "完成" : resolution(call.id) === "rejected" ? "已拒绝" : "已确认"}</small>
            </summary>
            <code>{call.name} · {call.id}</code>
            <pre>{JSON.stringify(call.args, null, 2)}</pre>
            {#if call.error}<p class="text-danger-fg">{call.error}</p>{/if}
          </details>
        </li>
      {/each}
    </ol>
  </details>
{/if}

<style>
  .trace { color: rgb(var(--c-fg-secondary)); font-size: 12px; }
  summary { display:flex; align-items:center; gap:8px; }
  summary { cursor:pointer; width:fit-content; list-style:none; min-height:28px; }
  summary::-webkit-details-marker {display:none}
  .trace[open] > summary :global(.chevron) {transform:rotate(90deg)}
  .count { font-variant-numeric:tabular-nums; background:rgb(var(--c-control)); padding:0 6px; border-radius:4px }
  ol {margin:4px 0 8px 6px; border-left:1px solid rgb(var(--c-line)); padding-left:13px}
  small, code { color:rgb(var(--c-fg-muted)); font-size:11px }
  code { overflow-wrap:anywhere }
  pre {font-size:12px; white-space:pre-wrap; overflow-wrap:anywhere; background:rgb(var(--c-sunken)); padding:8px 12px; margin:6px 0; border-radius:5px; max-height:16rem; overflow:auto}
</style>
