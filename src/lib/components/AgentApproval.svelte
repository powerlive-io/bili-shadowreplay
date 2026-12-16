<script lang="ts">
  import { ChevronRight, CircleHelp, Trash2 } from "lucide-svelte";
  import type { ToolCall } from "../agent/messages";
  import { toolLabel } from "../agent/tool-label";

  let { call, disabled, onConfirm, onReject }: {
    call: ToolCall; disabled: boolean;
    onConfirm?: (call: ToolCall) => void; onReject?: (call: ToolCall) => void;
  } = $props();

  const fieldNames = new Map(Object.entries({
    id: "编号", video_id: "素材编号", video_ids: "素材编号", platform: "平台",
    material_id: "素材编号", timestamp: "素材时间（秒）", design_id: "封面设计编号",
    room_id: "房间", live_id: "录播编号", live_ids: "录播编号", uid: "账户",
    path: "文件夹", title: "标题", output_title: "输出标题", tid: "投稿分区",
    timestamps: "时间点（秒）", max_frames: "最多帧数",
  }));
  let label = $derived(toolLabel(call.name));
  let known = $derived(label !== call.name);
  let destructive = $derived(known && /^(delete|remove)_/.test(call.name));
  let materialTarget = $derived(call.name === "delete_video" && Number.isSafeInteger(call.args.id));
  let heading = $derived(materialTarget ? `${label} #${call.args.id}` : known ? label : "执行此操作");
  let confirmLabel = $derived(destructive ? (call.name.startsWith("remove_") ? "确认移除" : "确认删除") : known ? label : "确认执行");

  // Summarize identifiers from the actual call, never from assistant prose.
  // The disclosure below always keeps the original payload, including nested options.
  let fields = $derived.by(() => {
    const source = call.name === "clip_range" && call.args.clip_range_params && typeof call.args.clip_range_params === "object"
      ? call.args.clip_range_params : call.args;
    return Object.entries(source).flatMap(([key, value]) => {
      const name = fieldNames.get(key);
      if (!name || value == null || (materialTarget && key === "id")) return [];
      if (typeof value === "string" || typeof value === "number") return [[name, String(value)]];
      if (Array.isArray(value) && value.every(v => typeof v === "number" || typeof v === "string")) {
        return [[name, value.join("、")]];
      }
      return [];
    });
  });
  let showFullInitially = $derived(!known || (!materialTarget && !fields.length && Object.keys(call.args).length > 0));
</script>

<aside class="approval" aria-label="待确认操作">
  <div class="question">
    {#if destructive}<Trash2 size={15} class="text-danger-fg" aria-hidden="true" />
    {:else}<CircleHelp size={15} aria-hidden="true" />{/if}
    <strong>{heading}？</strong>
  </div>
  {#if fields.length}
    <dl>
      {#each fields as [name, value]}
        <div><dt>{name}</dt><dd>{value}</dd></div>
      {/each}
    </dl>
  {/if}
  {#if call.name === "design_upload_cover_ai"}
    <p>将从整段素材抽取候选帧，和封面标题一起发送给已配置的视觉模型，可能包括切片未保留的画面。请确认允许发送。</p>
  {:else if call.name === "apply_upload_cover"}
    <p>将替换草稿的两张封面和可编辑的封面工程，不会发布。</p>
  {/if}
  {#if call.name === "delete_video"}
    <p>这不只是删除记录：工程中引用它的片段也会移除，并会尝试删除本地素材文件、封面和附属文件。</p>
  {/if}
  <details open={showFullInitially}>
    <summary><ChevronRight size={13} aria-hidden="true" />完整参数</summary>
    <div class="payload">
      <code>{call.name}</code>
      <pre>{JSON.stringify(call.args, null, 2)}</pre>
    </div>
  </details>
  <div class="actions">
    <button type="button" class="ui-btn ui-btn-sm" {disabled} onclick={() => onReject?.(call)}>拒绝</button>
    <button type="button" class="ui-btn ui-btn-sm" class:ui-btn-danger={destructive} class:ui-btn-primary={!destructive}
      {disabled} onclick={() => onConfirm?.(call)}>{confirmLabel}</button>
  </div>
</aside>

<style>
  .approval {display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:start;gap:5px 12px;min-width:0;border-top:1px solid rgb(var(--c-line-strong));padding-block:11px 3px;color:rgb(var(--c-fg))}
  .question,dl,p {grid-column:1/-1;min-width:0;overflow-wrap:anywhere}
  .question {display:flex;align-items:center;gap:7px;font-size:14px;line-height:1.5}
  strong {font-weight:650}
  p,dl {font-size:13px;line-height:1.6;color:rgb(var(--c-fg-secondary))}
  dl {display:flex;flex-wrap:wrap;gap:2px 16px}
  dt,dd {display:inline} dt {margin-right:6px;color:rgb(var(--c-fg-muted))}
  details, .actions {margin-top:3px}
  summary {display:inline-flex;align-items:center;gap:3px;min-height:28px;border-radius:4px;color:rgb(var(--c-fg-secondary));font-size:12px;cursor:pointer;list-style:none}
  summary::-webkit-details-marker {display:none}
  summary:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:2px}
  details[open] {grid-column:1/-1}
  details[open] summary :global(svg) {transform:rotate(90deg)}
  .payload {padding:8px 12px;border-radius:5px;background:rgb(var(--c-sunken));color:rgb(var(--c-fg-secondary));overflow-wrap:anywhere;font-size:12px}
  pre {margin-top:4px;max-height:12rem;overflow:auto;white-space:pre-wrap}
  .actions {grid-column:2;display:flex;align-items:center;gap:8px}
  .actions button {min-height:28px;padding-inline:11px}
</style>
