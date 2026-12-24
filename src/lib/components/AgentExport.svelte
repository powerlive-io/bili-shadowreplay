<script lang="ts">
  import { Download, Film, TriangleAlert } from "lucide-svelte";
  import { get_static_url } from "../invoker";
  import type { ToolCall } from "../agent/messages";
  import { formatTimecode } from "../time-format";

  let { calls }: { calls: ToolCall[] } = $props();

  // Only server receipts, never model-written paths, Markdown or tool arguments,
  // determine the media URL. The export is a snapshot, not the live timeline.
  let exports = $derived(calls.flatMap(call => {
    if (call.name !== "export_project" || !call.executed || call.error) return [];
    const receipt = call.writeReceipt;
    const task = receipt?.task_id, id = receipt?.id;
    if (receipt?.status !== "success" || typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0 ||
      typeof task !== "string" || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(task)) return [];
    const mix = calls.find(c => c.executed && !c.error && c.name === "review_export_audio" &&
      c.args.task_id === task && c.mix)?.mix;
    return [{ task, id, mix }];
  }));
  let selected = $state("");
  let src = $state("");
  let failed = $state(false);
  let player: HTMLVideoElement | undefined = $state();
  let seekTo = 0;

  async function show(task: string, id: number, at = 0) {
    // Leave enough lead-in to hear the event in context.
    seekTo = Math.max(0, at - 1.5);
    if (selected === task && player && !failed) {
      if (player.readyState > 0) player.currentTime = seekTo;
      player.focus();
      return;
    }
    failed = false;
    selected = task;
    src = "";
    try {
      const url = await get_static_url("cache", `exports/${id}/${task}.mp4`);
      if (selected === task) src = url;
    } catch {
      if (selected === task) failed = true;
    }
  }
</script>

{#each exports as { id, task, mix }}
  <section aria-label={`工程 ${id} 成片`} class="export">
    <div class="row">
      <button class="watch" aria-expanded={selected === task}
        onclick={() => { if (selected === task) selected = ""; else void show(task, id); }}>
        <Film size={15} />{selected === task ? "收起成片" : "查看成片"} · 工程 {id}
      </button>
      {#if selected === task && src}
        <a href={src} download={`切片-${id}.mp4`} target="_blank" rel="noopener noreferrer"><Download size={14} />下载 MP4</a>
      {/if}
    </div>
    {#if selected === task}
      {#if failed}
        <span role="status">无法播放。缓存可能已失效，或播放器不支持当前编码。可尝试下载或从工程重新导出。</span>
      {:else if src}
        <!-- svelte-ignore a11y_media_has_caption (exported subtitles are burned in) -->
        <video controls playsinline preload="metadata" {src} bind:this={player}
          onloadedmetadata={e => e.currentTarget.currentTime = seekTo} onerror={() => failed = true}></video>
      {:else}
        <span role="status">正在打开成片…</span>
      {/if}
    {/if}
    {#if mix}
      <span>已测量{mix.complete ? "全片" : "前"} {formatTimecode(mix.analyzedSeconds, 2)} · 采样峰值 {mix.peakDbfs == null ? "−∞" : mix.peakDbfs.toFixed(1)} dBFS</span>
      {#each [{ label: "峰值较高", times: mix.peaks }, { label: `近静音 ${mix.quietCount} 处`, times: mix.quiet }] as group}
        {#if group.times.length}
          <div class="row">
            <span class="warn"><TriangleAlert size={13} />{group.label}</span>
            {#each group.times as time}
              <button title="定位至前 1.5 秒，按播放试听" onclick={() => show(task, id, time)}>{formatTimecode(time, 2)}</button>
            {/each}
          </div>
        {/if}
      {/each}
    {/if}
  </section>
{/each}

<style>
  .export { display:grid; gap:6px; min-width:0; border-block:1px solid rgb(var(--c-line)); padding:10px 0; color:rgb(var(--c-fg-secondary)); font-size:12px; font-variant-numeric:tabular-nums }
  .row, .warn, a, button { display:flex; flex-wrap:wrap; align-items:center; gap:6px }
  .warn { color:rgb(var(--c-warning-fg)) }
  button, a { min-height:24px; color:rgb(var(--c-accent-fg)); cursor:pointer }
  .watch { margin-right:auto; font-weight:600; font-size:13px }
  button:hover, a:hover { text-decoration:underline }
  video { width:100%; max-height:48vh; background:black; border-radius:6px }
</style>
