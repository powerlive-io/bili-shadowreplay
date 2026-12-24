<script lang="ts">
  import type { ArtworkKeyframe } from "../../interface";
  import { insertArtworkKeyframe, removeArtworkKeyframe, motionFrame, previewFrames, type PlacedOverlay } from "../../project-timeline";

  let { keys, placed, fps, time, onChange, onSeek }: {
    keys: ArtworkKeyframe[];
    placed: PlacedOverlay;
    fps: number;
    time: number;
    onChange: (keys: ArtworkKeyframe[]) => void;
    onSeek: (time: number) => void;
  } = $props();

  let selected = $state(0);
  let index = $derived(Math.min(selected, keys.length - 1));
  let key = $derived(keys[index]);
  let origin = $derived(motionFrame(placed.start - placed.skip, fps));
  let frame = $derived(Math.floor(time * fps + 1e-6) - origin);
  let count = $derived(previewFrames(placed.item.duration, fps)?.count ?? 0);
  let canAdd = $derived(keys.length < 8 && time >= placed.start && time < placed.end
    && frame >= 0 && frame < count && !keys.some((k) => k.frame === frame));

  function select(i: number) {
    selected = i;
    onSeek(Math.max(placed.start, (origin + keys[i].frame) / fps));
  }

  function patch(change: Partial<ArtworkKeyframe>) {
    const next = keys.map((k, i) => i === index ? { ...k, ...change } : k);
    if (change.easing !== undefined) delete next[index].ease_range;
    onChange(next);
    onSeek(Math.max(placed.start, (origin + next[index].frame) / fps));
  }

  function add() {
    if (!canAdd) return;
    const next = insertArtworkKeyframe(keys, frame);
    selected = next.findIndex(k => k.frame === frame);
    onChange(next);
  }
</script>

{#snippet field(label: string, prop: "frame" | "dx" | "dy" | "scale" | "opacity", min: number, max: number, factor = 1)}
  {@const value = Math.round((key[prop] ?? (factor === 1 ? 0 : 1)) * factor)}
  <label class="flex min-w-0 items-center justify-between gap-1 whitespace-nowrap">
    {label}
    <input
      type="number" class="ui-input min-w-0 flex-1 px-1 py-1 text-right text-[11px]" {min} {max} {value}
      onchange={(event) => {
        const input = event.currentTarget;
        if (input.value && input.validity.valid) patch({ [prop]: input.valueAsNumber / factor });
        else input.value = String(value);
      }}
      onkeydown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
    />
  </label>
{/snippet}

<div class="grid grid-cols-2 items-center gap-2 border-t border-line pt-3 text-[11px] tabular-nums text-fg-muted">
  <select class="ui-input w-auto py-1 text-[11px]" aria-label="选择关键帧" value={index} onchange={(event) => select(+event.currentTarget.value)}>
    {#each keys as k, i}
      <option value={i}>关键帧 {i + 1} · +{k.frame}</option>
    {/each}
  </select>
  {@render field("帧", "frame", (keys[index - 1]?.frame ?? -1) + 1, (keys[index + 1]?.frame ?? count) - 1)}
  {@render field("X", "dx", -1920, 1920)}
  {@render field("Y", "dy", -1080, 1080)}
  {@render field("缩放 %", "scale", 25, 200, 100)}
  {@render field("不透明度 %", "opacity", 0, 100, 100)}
  <label class="col-span-2 flex items-center justify-between gap-2">
    到下一帧的插值
    <select class="ui-input w-auto py-1 text-[11px]" aria-label="到下一帧的插值" disabled={index === keys.length - 1}
      value={key.easing ?? "linear"} onchange={(event) => patch({ easing: event.currentTarget.value as ArtworkKeyframe["easing"] })}>
      <option value="linear">线性</option>
      <option value="ease">缓动</option>
    </select>
  </label>
  <button type="button" class="tool-button" disabled={!canAdd} onclick={add}>在播放头添加</button>
  <button type="button" class="tool-button" disabled={keys.length <= 2}
    onclick={() => onChange(removeArtworkKeyframe(keys, index))}>删除关键帧</button>
</div>
