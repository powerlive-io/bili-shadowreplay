<script lang="ts">
  import { themes } from "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json";
  import { MOTIONS, validMotion, type StickerElement } from "../../cover-elements";
  import GroupEditor from "./GroupEditor.svelte";
  import { newMotionGroup } from "./group-editor";
  import type { MotionSpec } from "./motion";

  let { selected, onAdd, onUpdate }: {
    selected: StickerElement | null;
    onAdd: (preset: typeof MOTIONS[number], group?: MotionSpec["group"]) => void;
    onUpdate: (changes: Partial<StickerElement>) => void;
  } = $props();

  function update(change: Partial<MotionSpec>) {
    const motion = { ...selected.motion, ...change };
    if (motion.panel === undefined) delete motion.panel;
    if (!validMotion({ ...selected, motion })) return false;
    onUpdate({ motion });
    return true;
  }
</script>

{#snippet field(label: string, value: number, min: number, max: number, change: (n: number) => void, step = "any")}
  <label class="flex min-w-0 items-center gap-1">
    {label}
    <input type="number" class="ui-input min-w-0 flex-1 px-1.5 py-1 text-[11px] tabular-nums"
      {min} {max} {step} value={+value.toFixed(6)}
      onkeydown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
      onchange={(event) => {
        const input = event.currentTarget;
        if (input.value && input.validity.valid) change(input.valueAsNumber);
        else input.value = String(+value.toFixed(6));
      }} />
  </label>
{/snippet}

<div class="mb-2 shrink-0 space-y-2 border-b border-line pb-2 text-[11px] text-fg-muted">
  <div>动态贴纸</div>
  <div class="grid grid-cols-5 gap-1">
    {#each MOTIONS as entry}
      <button type="button" class="tool-button !px-0" title="添加{entry.label}"
        onclick={() => onAdd(entry, entry.preset === "group" ? newMotionGroup() : undefined)}>
        {entry.label}
      </button>
    {/each}
  </div>
  {#if selected && validMotion(selected)}
    {@const motion = selected.motion}
    <div class="grid grid-cols-2 gap-2">
      <label class="flex min-w-0 items-center gap-1">
        主题
        <select class="ui-input min-w-0 flex-1 px-1 py-1 text-[11px]" value={motion.theme}
          onchange={(event) => update({ theme: event.currentTarget.value as MotionSpec["theme"] })}>
          {#each Object.entries(themes) as [key, theme]}
            <option value={key}>{theme.label}</option>
          {/each}
        </select>
      </label>
      {@render field("尺寸", selected.size, 64, 1600, size => onUpdate({ size }))}
      {@render field("时长 (秒)", motion.seconds, 0.1, 60, seconds => update({ seconds }))}
      {@render field("延迟 (秒)", motion.delay, -86400, 60, delay => update({ delay }))}
      {#if selected.src === "motion:counter"}
        {@render field("起值", motion.from ?? 0, -99999, 99999, from => update({ from }))}
        {@render field("终值", motion.to, -99999, 99999, to => update({ to }))}
        {@render field("小数位", motion.decimals ?? 0, 0, 2, decimals => update({ decimals }), "1")}
        <label class="flex min-w-0 items-center gap-1">
          后缀
          <input class="ui-input min-w-0 flex-1 px-1.5 py-1 text-[11px]" value={motion.suffix ?? ""} placeholder="最多4字"
            onkeydown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
            onchange={(event) => {
              const input = event.currentTarget;
              if (!update({ suffix: input.value })) input.value = motion.suffix ?? "";
            }} />
        </label>
      {/if}
    </div>
    <label class="flex items-center gap-1">
      对比底板
      <select class="ui-input min-w-0 flex-1 px-1 py-1 text-[11px]" value={motion.panel ?? ""}
        onchange={(event) => update({ panel: (event.currentTarget.value || undefined) as MotionSpec["panel"] })}>
        <option value="">透明（无底板）</option>
        <option value="soft">半透明</option>
        <option value="solid">不透明</option>
      </select>
    </label>
    <p>负延迟跳过开头，动效结束后保持最后一帧。</p>
    {#if motion.group}
      {#key selected.id}
        <GroupEditor group={motion.group} onChange={group => update({ group })} />
      {/key}
    {/if}
  {/if}
</div>
