<script lang="ts">
  import { ListTree, ChevronRight, LoaderCircle, Check, CircleAlert } from "lucide-svelte";
  import type { ToolCall, ToolMessage } from "../agent/messages";
  import { subtitleImportLabel, toolLabel } from "../agent/tool-label";

  let { calls, runningIds = [], resolution = () => "none" }: {
    calls: ToolCall[];
    runningIds?: string[];
    resolution?: (id: string) => "none" | ToolMessage["resolution"];
  } = $props();
  let running = $derived(calls.find(c => c.progress && runningIds.includes(c.id)) ?? calls.find(c => runningIds.includes(c.id)));
  let failed = $derived(calls.filter(c => c.error).length);
</script>

{#if calls.length}
  <details class="trace">
    <summary>
      {#if running}<LoaderCircle size={14} class="motion-safe:animate-spin" />{:else}<ListTree size={14} />{/if}
      <span>{running ? toolLabel(running.name) + (running.progress ? ` · ${running.progress}` : "中…") : "工具记录"}</span>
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
              <small>{call.error ? "失败" : runningIds.includes(call.id) ? call.progress || "运行中" :
                call.writeReceipt?.status === "unknown" ? "结果待核实" :
                call.writeReceipt?.status === "pending" || call.writeReceipt?.status === "processing" ? "已提交后台" :
                call.executed ? "完成" : resolution(call.id) === "rejected" ? "已拒绝" :
                resolution(call.id) === "offline" ? "仅用离线识别" : "已确认"}</small>
            </summary>
            <code>{call.name} · {call.id}</code>
            {#if typeof call.writeReceipt?.task_id === "string"}
              <p class="break-all text-fg-muted">任务：{call.writeReceipt.task_id}</p>
            {/if}
            {#if call.name === "import_project_subtitles" && typeof call.writeReceipt?.imported_cues === "number"}
              <p class="text-fg-secondary">{subtitleImportLabel(call.writeReceipt)}</p>
            {/if}
            {#if call.name === "prepare_rough_subtitles" && typeof call.writeReceipt?.visible_cues === "number"}
              <p class="text-fg-secondary">切片字幕：{call.writeReceipt.visible_cues} 条可见
                {#if typeof call.writeReceipt.replaced_local_cues === "number" && call.writeReceipt.replaced_local_cues > 0}
                  · 替换 {call.writeReceipt.replaced_local_cues} 条未修改的离线草稿
                {/if}
                {#if typeof call.writeReceipt.local_cues === "number" && call.writeReceipt.local_cues > 0}
                  · 本地识别 {call.writeReceipt.local_cues} 条，需校对
                {/if}
              </p>
              {#if Array.isArray(call.writeReceipt.missing_material_ids) && call.writeReceipt.missing_material_ids.length}
                <p class="text-warning-fg">有片段缺少字幕的素材：{call.writeReceipt.missing_material_ids.join("、")}</p>
              {/if}
            {/if}
            {#if call.inspection}
              <p class="text-fg-secondary">
                {call.inspection.page != null ? `自动抽查 ${call.inspection.page + 1}/${call.inspection.totalPages} 页` : "指定画面"} · {call.inspection.frames.length} 帧，不含声音
              </p>
              {#if call.inspection.artworkFlagFrames?.length}
                <p class="text-warning-fg">建议核对图层位置（工程帧）：{call.inspection.artworkFlagFrames.join("、")}</p>
              {/if}
              {#if call.inspection.darkCenterFrames?.length}
                <p class="text-fg-muted">原画面中心近黑（抽样帧）：{call.inspection.darkCenterFrames.join("、")}</p>
              {/if}
            {/if}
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
