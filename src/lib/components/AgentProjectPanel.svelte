<script lang="ts">
  import { Check, CircleAlert, Clapperboard, Crosshair, ExternalLink, LoaderCircle, X } from "lucide-svelte";
  import { onMount } from "svelte";
  import type { ProjectActivity } from "../agent/project-activity";
  import type { ProjectItem } from "../interface";
  import { invoke } from "../invoker";
  import { parseTimeline } from "../project-timeline";
  import { formatTimecode } from "../time-format";
  import { createStateRefresh, watchStateChanges } from "../state-refresh";
  import ProjectEditor from "./project/ProjectEditor.svelte";

  let { activity, progress, onClose }: { activity: ProjectActivity; progress?: string; onClose: () => void } = $props();
  let project = $state.raw<ProjectItem | null>(null);
  let loadError = $state("");
  let openError = $state("");
  let syncedCall = $state("");
  let comparing = $state(false);
  let requested = $state.raw<{ id: string; manual: true } | { seconds: number; manual: true } | null>(null);

  // The parent keys the panel by project. A completion frame triggers a read
  // even if the project notification arrived before the subscription was ready.
  const refresh = createStateRefresh(async () => {
    const { projectId, callId, phase } = activity;
    if (!projectId) return;
    const view = await invoke<ProjectItem>("get_project", { id: projectId });
    project = view;
    loadError = "";
    if (phase === "saved" || phase === "inspected") syncedCall = callId;
  }, 200, () => { loadError = "无法读取切片，请检查工程是否仍然存在。"; });

  onMount(() => {
    if (activity.projectId) return watchStateChanges(refresh, ["projects-changed"]);
  });

  $effect(() => {
    comparing = false;
    requested = null;
    if (activity.phase === "saved" || activity.phase === "inspected") void refresh.run();
  });

  let syncing = $derived(activity.phase === "saved" && syncedCall !== activity.callId && !loadError);
  let source = $derived((!comparing && activity.preview) || project?.timeline || "");
  let timeline = $derived(parseTimeline(source));
  let focus = $derived.by(() => {
    if (comparing || syncing) return;
    if (requested) return requested;
    const id = activity.changes.find(change => change.target)?.target;
    return id ? { id, manual: false } : undefined;
  });

  async function openEditor() {
    openError = "";
    try { await invoke("open_project", { projectId: activity.projectId }); }
    catch { openError = "无法打开完整编辑器，请重试。"; }
  }
</script>

<header>
  <Clapperboard size={16} class="shrink-0 text-fg-secondary" />
  <h2 class="min-w-0 flex-1 truncate text-sm font-medium" title={project?.title}>
    {project ? project.title || "未命名切片" : "切片编辑器"}
  </h2>
  {#if project}
    <button class="ui-btn ui-btn-sm ui-btn-ghost" onclick={openEditor} title="在新窗口中编辑已保存的工程">
      <ExternalLink size={14} />完整编辑器
    </button>
  {/if}
  <button class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" onclick={onClose} aria-label="关闭切片编辑器" title="关闭切片编辑器">
    <X size={16} />
  </button>
</header>

{#if openError}<p role="alert" class="px-3 py-2 text-xs text-danger-fg">{openError}</p>{/if}
{#if loadError}
  <div role="alert" class="flex flex-1 items-center justify-center gap-2 text-xs text-danger-fg">
    {loadError}
    <button class="underline" onclick={() => refresh.run()}>重试</button>
  </div>
{:else if project}
  <ProjectEditor projectId={project.id} preview={{ project, timeline, focus }} />
{:else}
  <div class="flex flex-1 items-center justify-center gap-2 bg-black text-sm text-fg-secondary" role="status">
    {#if activity.timedOut && activity.phase === "running"}
      <CircleAlert size={16} />等待超时，可在任务页查看进度
    {:else if activity.phase === "failed" || activity.phase === "interrupted"}
      <CircleAlert size={16} />未能打开切片
    {:else}
      <LoaderCircle size={16} class="motion-safe:animate-spin" />
      {activity.projectId ? "正在加载时间轴…" : "正在创建切片…"}
    {/if}
  </div>
{/if}

<section aria-label="本次编辑" class="text-xs">
  <div class="status" role="status">
    {#if activity.phase === "running" && activity.timedOut}
      <span class="select-text break-all">任务：{activity.taskId}</span>
    {:else if activity.phase === "running" || syncing}
      <LoaderCircle size={14} class="motion-safe:animate-spin" />
      {syncing ? "正在同步时间轴…" : progress || `正在${activity.operation}…`}
    {:else if activity.phase === "inspected"}
      <Check size={15} class="text-success-fg" />{activity.operation} · 已读取
    {:else if activity.phase === "preview"}
      <span class:text-warning-fg={!comparing}>{comparing ? "已保存版本" : "试排 · 未保存"}</span>
      {#if activity.preview}
        <button class="text-accent-fg hover:underline" onclick={() => comparing = !comparing}>
          {comparing ? "返回试排" : "对比已保存版本"}
        </button>
      {:else}
        <span>画面为已保存版本</span>
      {/if}
    {:else if activity.phase === "failed" || activity.phase === "interrupted"}
      <CircleAlert size={14} class="text-danger-fg" />
      <span class="text-danger-fg">{activity.phase === "failed" ? "编辑失败" : "连接中断，操作结果未知"}</span>
    {:else}
      <Check size={15} class="text-success-fg" />{activity.operation} · 已保存
    {/if}
    {#if activity.changes.length > 1}<span class="ml-auto">{activity.changes.length} 项操作</span>{/if}
  </div>
  {#if activity.review && (activity.phase === "inspected" || activity.phase === "saved")}
    {@const review = activity.review}
    <p class="px-3.5 pb-1 leading-relaxed text-fg-secondary">
      {review.cuts} 处切点
      {#if review.longestShotSeconds != null} · 最长连续镜头 {review.longestShotSeconds} 秒{/if}
      {#if review.visibleSubtitles != null} · {review.visibleSubtitles} 条可见字幕{/if}
      {#if review.localAsrCues}<span class="text-warning-fg"> · {review.localAsrCues} 条本地识别草稿，需核对原声</span>{/if}
      {#if review.clipsWithoutOriginalSound}<span class="text-warning-fg"> · {review.clipsWithoutOriginalSound} 段无原声或已静音</span>{/if}
      {#if review.clipsWithoutCues}<span class="text-warning-fg"> · {review.clipsWithoutCues} 段无字幕</span>{/if}
      {#if review.longestUncaptionedSeconds >= 12}<span class="text-warning-fg"> · 最长 {review.longestUncaptionedSeconds} 秒无字幕，不代表静音</span>{/if}
      {#if review.hardToReadCount}<span class="text-warning-fg"> · {review.hardToReadCount} 处文字可能难读</span>{/if}
      {#if review.earlyTextExamples}<span class="text-warning-fg"> · 有花字早于相关对白，请核对时机</span>{/if}
      {#if review.zoomCropCount} · {review.zoomCropCount} 处放大，请核对画面边缘{/if}
      {#if review.reviewPacing}<span class="text-warning-fg"> · 建议复核节奏</span>{/if}
      {#if review.truncatedSubtitles}<span class="text-warning-fg"> · {review.truncatedSubtitles} 条字幕被截</span>{/if}
      {#if review.framesPastMain}<span class="text-warning-fg"> · 超出主轨 {review.framesPastMain} 帧</span>{/if}
    </p>
  {/if}
  {#if activity.error}<p class="select-text break-words px-3 pb-1 text-danger-fg">{activity.error}</p>{/if}
  {#if activity.phase === "inspected" && activity.inspection?.fps && project && !loadError}
    {@const inspection = activity.inspection}
    {@const fps = activity.inspection.fps}
    {#each [ {label: "图层位置", frames: inspection.artworkFlagFrames}, {label: "中心近黑", frames: inspection.darkCenterFrames} ] as group}
      {#if group.frames?.length}
        <div class="flex flex-wrap items-center gap-1 px-3.5 pb-1 text-fg-secondary">
          <span>{group.label} · 核对</span>
          {#each [...new Set(group.frames)] as frame}
            <button class="text-accent-fg tabular-nums hover:underline"
              title={`定位到抽样帧 ${frame}`} onclick={() => requested = { seconds: frame / fps, manual: true }}>
              {formatTimecode(frame / fps)}
            </button>
          {/each}
        </div>
      {/if}
    {/each}
  {/if}
  <ol>
    {#each activity.changes as change}
      {@const id = change.target}
      <li>
        {#if id && project && !loadError}
          <button class="change" aria-pressed={!!focus && "id" in focus && id === focus.id}
            title="定位到此处" onclick={() => { comparing = false; requested = { id, manual: true }; }}>
            <Crosshair size={13} class="shrink-0" />{change.label}
          </button>
        {:else}
          <span class="change">{change.label}</span>
        {/if}
      </li>
    {/each}
  </ol>
</section>

<style>
  header, .status, .change { display:flex;align-items:center;gap:8px }
  header { padding:7px 10px 7px 14px;border-bottom:1px solid rgb(var(--c-line)) }
  section { flex:0 0 11rem;max-height:24%;overflow:auto;scrollbar-width:thin;overscroll-behavior:contain;border-top:1px solid rgb(var(--c-line));padding-bottom:6px }
  .status { position:sticky;top:0;background:rgb(var(--c-surface));color:rgb(var(--c-fg-secondary));padding:9px 14px 5px }
  .change { width:100%;text-align:left;padding:5px 14px;overflow-wrap:anywhere;line-height:1.5 }
  button.change:hover { background:rgb(var(--c-control-hover)) }
  button.change[aria-pressed="true"] { color:rgb(var(--c-accent-fg));background:rgb(var(--c-accent)/.1) }
  button:focus-visible { outline:2px solid rgb(var(--c-accent));outline-offset:-2px }
</style>
