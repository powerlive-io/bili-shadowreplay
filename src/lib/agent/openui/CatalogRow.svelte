<script lang="ts">
  import { getOpenUIContext } from "@openuidev/svelte-lang";
  import { Clapperboard, ExternalLink, Film, Play, Radio, SquarePlay } from "lucide-svelte";
  import { labels, resolveCatalogEntry, type CatalogEntry, type CatalogRef } from "./catalog";

  let { reference, featured = false, frame = false }: { reference: CatalogRef; featured?: boolean; frame?: boolean } = $props();
  const ui = getOpenUIContext();
  const icons = { archive: Film, material: SquarePlay, project: Clapperboard, room: Radio };
  let Icon = $derived(icons[reference.kind]);
  let entry = $state.raw<CatalogEntry | null>(null);
  let nearby = $state(false);
  let notice = $state("");
  let brokenCover = $state("");
  let opening = $state(false);

  function whenNear(node: HTMLElement) {
    if (typeof IntersectionObserver === "undefined") { nearby = true; return; }
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) { nearby = true; observer.disconnect(); }
    }, { rootMargin: "240px" });
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

  $effect(() => {
    const ref = reference;
    entry = null; notice = ""; brokenCover = ""; opening = false;
    if (ui.isStreaming || !nearby) return;
    let current = true;
    let blob: string | undefined;
    resolveCatalogEntry(ref).then(result => {
      // Native room-cover lookups can return an owned object URL.
      if (result.cover.startsWith("blob:")) {
        if (!current) { URL.revokeObjectURL(result.cover); return; }
        blob = result.cover;
      }
      if (current) entry = result;
    }).catch(() => {
      if (current) notice = `无法读取${labels[ref.kind]}，请确认记录仍然存在。`;
    });
    return () => { current = false; if (blob) URL.revokeObjectURL(blob); };
  });

  async function openEntry() {
    const target = entry;
    if (!target?.action || opening) return;
    opening = true;
    try { await target.action.open(); }
    catch { if (target === entry) notice = "未能打开，请重试。"; }
    finally { if (target === entry) opening = false; }
  }
</script>

<div class="entry" class:featured class:frame data-kind={reference.kind} use:whenNear>
  <div class="still">
    {#if entry?.cover && brokenCover !== entry.cover}
      <img src={entry.cover} alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer"
        onerror={e => brokenCover = e.currentTarget.getAttribute("src") ?? ""} />
    {:else}<Icon size={22} strokeWidth={1.5} aria-hidden="true" />{/if}
    {#if entry?.duration}<span class="timecode" aria-label="时长 {entry.duration}">{entry.duration}</span>{/if}
  </div>
  {#if featured && entry?.action}
    <button type="button" class="playback-frame" aria-label="{entry.action.label}：{entry.title}"
      title={entry.action.label} disabled={opening} onclick={openEntry}>
      <span class="play-mark"><Play size={15} fill="currentColor" strokeWidth={1} aria-hidden="true" /></span>
      <span class="sr-only">{entry.action.label}</span>
    </button>
  {/if}
  <div class="info">
    {#if entry?.status}
      <span class="status" class:recording={entry.status.recording}>{entry.status.text}</span>
    {/if}
    <h4 title={entry?.title}>{entry?.title || (notice ? `${labels[reference.kind]}不可用` : `正在读取${labels[reference.kind]}…`)}</h4>
    {#if entry}
      <dl>
        {#each entry.details as [label, value, selfDescribing]}
          {#if value}<div><dt class:sr-only={featured || selfDescribing}>{label}</dt><dd>{value}</dd></div>{/if}
        {/each}
      </dl>
    {/if}
    {#if notice || entry?.unavailable}<small role="status">{notice || entry?.unavailable}</small>{/if}
  </div>
  {#if !featured && entry?.action}
    <button type="button" class="open" aria-label="{entry.action.label}：{entry.title}" disabled={opening} onclick={openEntry}>
      {#if reference.kind === "project"}<Clapperboard size={14} />{:else if reference.kind === "room"}<ExternalLink size={14} />
      {:else}<Play size={13} fill="currentColor" strokeWidth={1} />{/if}<span>{entry.action.label}</span>
    </button>
  {/if}
</div>

<style>
  .entry {
    position:relative; display:grid; grid-template:"still info open" auto / clamp(70px,17%,108px) minmax(0,1fr) auto;
    align-items:center; gap:12px; padding:9px 0;
  }
  .info {grid-area:info;min-width:0}
  h4 {font-size:14px;font-weight:630;line-height:1.4;overflow-wrap:anywhere}
  dl {display:flex;flex-wrap:wrap;gap:2px 12px;margin-top:5px;font-size:12px;line-height:1.5}
  dl div {display:inline-flex;align-items:baseline;gap:4px;min-width:0}
  dt,small {color:rgb(var(--c-fg-muted))}
  dd {color:rgb(var(--c-fg-secondary));overflow-wrap:anywhere;font-variant-numeric:tabular-nums}
  small {display:block;font-size:12px}
  .still {grid-area:still;position:relative;display:grid;place-items:center;aspect-ratio:16/9;width:100%;overflow:hidden;border-radius:5px;color:rgb(var(--c-fg-muted));background:rgb(var(--c-sunken))}
  .still img {position:absolute;inset:0;width:100%;height:100%;object-fit:cover}
  .timecode {position:absolute;bottom:5px;left:5px;padding:1px 4px;border-radius:3px;background:rgb(15 19 26 / .84);color:#fff;font:11px/1.4 ui-monospace,monospace}
  .open {grid-area:open;display:inline-flex;align-items:center;justify-content:center;gap:6px;justify-self:start;min-height:32px;border:1px solid rgb(var(--c-line-strong));border-radius:6px;padding:4px 9px;background:rgb(var(--c-surface));color:rgb(var(--c-fg));font-size:12px;white-space:nowrap}
  .open:hover {background:rgb(var(--c-control-hover))}
  .open:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:2px}
  .entry[data-kind="project"] .still {outline:1px solid rgb(var(--c-line));outline-offset:2px;border-radius:2px;width:calc(100% - 4px);margin:2px}
  .entry[data-kind="room"] {grid-template-columns:56px minmax(0,1fr) auto}
  .entry[data-kind="room"] .still {aspect-ratio:1;border-radius:50%}
  .status {display:inline-flex;align-items:center;gap:5px;font-size:11px;color:rgb(var(--c-fg-muted))}
  .status::before {content:"";width:6px;height:6px;border-radius:50%;background:currentColor}
  .recording {color:rgb(var(--c-success-fg))}
  /* One playable still and its caption; keep the conversation surface visible. */
  .featured {
    grid-template:"still info" auto / clamp(108px,28%,184px) minmax(0,1fr);
    gap:16px;padding:0;
  }
  .featured .still {border-radius:7px}
  .featured .timecode {right:5px;left:auto}
  .featured h4 {font-size:16px;font-weight:650}
  .featured dl {gap:2px 12px}
  .playback-frame {
    grid-area:still;position:relative;display:grid;place-items:center;width:100%;align-self:center;
    aspect-ratio:16/9;border-radius:7px;color:#fff;cursor:pointer;
  }
  .play-mark {
    display:grid;place-items:center;width:34px;height:34px;border-radius:50%;
    background:rgb(15 19 26 / .84);
  }
  .playback-frame:hover:not(:disabled) .play-mark {background:rgb(15 19 26 / .97)}
  .playback-frame:focus-visible {outline:2px solid rgb(var(--c-accent));outline-offset:2px}
  .playback-frame:disabled {cursor:wait}
  @container (min-width:28rem) {
    .frame {grid-template:"still" auto "info" auto / minmax(0,1fr);align-content:start;gap:9px;padding:0}
    .frame .open {grid-area:still;align-self:end;justify-self:end;z-index:1;margin:6px;width:30px;height:30px;min-height:0;padding:0;border:0;border-radius:50%;background:#fff;color:#171c26}
    .frame .open::after {content:"";position:absolute;inset:0 0 auto;aspect-ratio:16/9;border-radius:5px}
    .frame .open:focus-visible::after {outline:3px solid rgb(var(--c-accent));outline-offset:-3px}
    .frame .open span {position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}
    .frame dl {gap:1px 9px;margin-top:3px}
  }
  @container (max-width:25rem) {
    .entry:not(.featured) {grid-template:"still info" auto "still open" auto / 72px minmax(0,1fr);gap:3px 10px}
    .entry:not(.featured) .open {padding:0;border:0;background:transparent;color:rgb(var(--c-accent-fg));min-height:26px}
    .entry[data-kind="room"]:not(.featured) {grid-template-columns:48px minmax(0,1fr)}
    .featured {gap:12px}
    .featured h4 {font-size:14px}
    .play-mark {width:28px;height:28px}
  }
</style>
