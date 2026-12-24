<script lang="ts">
  import { ChevronRight, CircleHelp, Trash2 } from "lucide-svelte";
  import type { ToolCall } from "../agent/messages";
  import { toolLabel } from "../agent/tool-label";

  let { call, disabled, onConfirm, onReject, onOfflineSubtitles }: {
    call: ToolCall; disabled: boolean;
    onConfirm?: (call: ToolCall) => void; onReject?: (call: ToolCall) => void;
    onOfflineSubtitles?: (call: ToolCall) => void;
  } = $props();

  const services = new Map([
    ["powerlive", "PowerLive"], ["moss", "MOSS Pro"],
    ["tencent", "腾讯云"], ["whisper_online", "在线 Whisper"],
  ]);
  const positiveInteger = (n: unknown) => typeof n === "number" && Number.isSafeInteger(n) && n > 0;
  const fieldNames = new Map(Object.entries({
    enabled: "启用", force: "清除已有结果并重新生成", name: "名称",
    parent_id: "场次编号", selected_live_ids: "录播分段", storage_backend_id: "录制存储",
    use_default: "使用默认存储", auto_subtitle: "自动生成字幕", encode_danmu: "压制弹幕",
    id: "编号", video_id: "素材编号", video_ids: "素材编号", platform: "平台",
    material_id: "素材编号", timestamp: "素材时间（秒）", design_id: "封面设计编号",
    room_id: "房间", live_id: "录播编号", live_ids: "录播编号", uid: "账户",
    path: "文件夹", title: "标题", output_title: "输出标题", tid: "投稿分区",
    timestamps: "时间点（秒）", max_frames: "最多帧数",
    material_ids: "素材编号", source_id: "来源编号", source: "来源类型",
    note: "备注", tag: "标签", danmu: "压制弹幕", merge: "合并选区", create_project: "同时新建切片",
  }));
  let label = $derived(toolLabel(call.name));
  let known = $derived(label !== call.name);
  let destructive = $derived(known && /^(delete|remove)_/.test(call.name));
  let transcription = $derived(call.name === "transcribe_project_materials");
  let materialTarget = $derived(call.name === "delete_video" && Number.isSafeInteger(call.args.id));
  let heading = $derived(materialTarget ? `${label} #${call.args.id}` : known ? label : "执行此操作");
  let confirmLabel = $derived(destructive ? (call.name.startsWith("remove_") ? "确认移除" : "确认删除") : known ? label : "确认执行");

  // Summarize identifiers from the actual call, never from assistant prose.
  // The disclosure below always keeps the original payload, including nested options.
  let fields = $derived.by(() => {
    if (transcription) {
      const { id, service, material_ids, duration_seconds, revision } = call.args;
      const provider = typeof service === "string" && services.get(service);
      if (!provider || !positiveInteger(id) || !positiveInteger(duration_seconds) ||
          !Array.isArray(material_ids) || !material_ids.length || !material_ids.every(positiveInteger) ||
          typeof revision !== "string" || !revision.trim()) return [];
      return [
        ["转写服务", provider], ["切片工程", `#${id}`],
        ["素材 ID", material_ids.join("、")], ["总时长", `${duration_seconds} 秒（合计向上取整）`],
      ];
    }
    const params = call.args.clip_range_params;
    const source = (call.name === "clip_range" || call.name === "generate_materials") && params && typeof params === "object"
      ? { ...params, merge: call.args.merge, create_project: call.args.create_project } : call.args;
    return Object.entries(source).flatMap(([key, value]) => {
      const name = fieldNames.get(key);
      if (!name || value == null || (materialTarget && key === "id")) return [];
      if (typeof value === "boolean") return [[name, value ? "是" : "否"]];
      if (typeof value === "string" || typeof value === "number") return [[name, String(value)]];
      if (Array.isArray(value) && value.every(v => typeof v === "number" || typeof v === "string")) {
        return [[name, value.join("、")]];
      }
      return [];
    });
  });
  let compositionEdit = $derived(call.name === "edit_project_composition");
  let showFullInitially = $derived(compositionEdit || !known || (!materialTarget && !fields.length && Object.keys(call.args).length > 0));
</script>

<aside class="approval" aria-label="待确认操作">
  <div class="question">
    {#if destructive}<Trash2 size={15} class="text-danger-fg" aria-hidden="true" />
    {:else}<CircleHelp size={15} aria-hidden="true" />{/if}
    <strong>{heading}？</strong>
  </div>
  {#if compositionEdit}
    <p>{call.args.dry_run === false
      ? "将保存以下时间轴修改。请先保存并关闭该切片的编辑窗口。"
      : "仅试排以下修改，不会保存到切片。"}</p>
  {/if}
  {#if fields.length}
    <dl>
      {#each fields as [name, value]}
        <div><dt>{name}</dt><dd>{value}</dd></div>
      {/each}
    </dl>
  {/if}
  {#if transcription}
    {#if fields.length}
      <p>同意后，会将上述每个短素材的整段音频发送给转写服务，消耗服务额度，可能产生费用。转写成功后，字幕会导入工程，替换未修改的离线草稿，不覆盖人工字幕。</p>
      <p>仅用离线识别不会上传音频，生成的字幕草稿需校对。</p>
    {:else}
      <p>无法核实转写范围或服务，请拒绝并重新发起。</p>
    {/if}
  {:else if call.name === "generate_archive_subtitle"}
    <p>将转写整场录播并替换已有字幕。使用云服务时会发送整场音频，可能产生费用。自动选段需要字幕。如果已知道具体时间，可以拒绝并指定范围，只转写短素材。</p>
  {:else if call.name === "generate_video_subtitle"}
    <p>将整段素材的音频发送给当前配置的转写服务，可能产生费用，并替换该素材的已有字幕。</p>
  {:else if call.name === "generate_archive_summary"}
    <p>将生成整场录播总结。音频和字幕可能发送给转写服务及模型，可能产生费用。</p>
  {:else if ["generate_materials", "clip_range", "generate_whole_clip"].includes(call.name)}
    <p>如果开启了自动字幕，生成素材时还会调用当前转写服务。云端转写会发送素材音频，可能产生费用。</p>
  {:else if call.name === "design_upload_cover_ai"}
    <p>将从整段素材抽取候选帧，和封面标题一起发送给已配置的视觉模型，可能包括切片未保留的画面。请确认允许发送。</p>
  {:else if call.name === "apply_upload_cover"}
    <p>将替换草稿的两张封面和可编辑的封面工程，不会发布。</p>
  {/if}
  {#if call.name === "delete_video"}
    <p>这不只是删除记录：工程中引用它的片段也会移除，并会尝试删除本地素材文件、封面和附属文件。</p>
  {:else if call.name === "set_project_clips"}
    <p>将替换整条主轨，未保留的片段及其关联的字幕、叠加内容和音频也会移除。请先关闭该切片的编辑窗口。</p>
  {:else if call.name === "create_upload_draft" || call.name === "update_upload_draft"}
    <p>仅保存草稿，不会发布。请在投稿页检查后自行发布。</p>
  {/if}
  <details open={showFullInitially}>
    <summary><ChevronRight size={13} aria-hidden="true" />完整参数</summary>
    <div class="payload">
      <code>{call.name}</code>
      <pre>{JSON.stringify(call.args, null, 2)}</pre>
    </div>
  </details>
  <div class="actions" class:transcription>
    <button type="button" class="ui-btn ui-btn-sm" {disabled} onclick={() => onReject?.(call)}>拒绝</button>
    {#if transcription}
      {#if fields.length}
        <button type="button" class="ui-btn ui-btn-sm" {disabled} onclick={() => onOfflineSubtitles?.(call)}>仅用离线识别</button>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-primary" {disabled} onclick={() => onConfirm?.(call)}>同意转写</button>
      {/if}
    {:else}
      <button type="button" class="ui-btn ui-btn-sm" class:ui-btn-danger={destructive} class:ui-btn-primary={!destructive}
        {disabled} onclick={() => onConfirm?.(call)}>{confirmLabel}</button>
    {/if}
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
  .actions.transcription {grid-column:1/-1;flex-wrap:wrap;justify-content:flex-end}
  .actions button {min-height:28px;padding-inline:11px}
</style>
