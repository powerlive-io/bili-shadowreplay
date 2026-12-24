<script lang="ts">
  import { SHAPES, shapeSize, stickerSize, validShape, type StickerElement } from "../../cover-elements";

  let { selected, onAdd, onUpdate }: {
    selected: StickerElement | null;
    onAdd: (preset: typeof SHAPES[number]) => void;
    onUpdate: (changes: Partial<StickerElement>) => void;
  } = $props();

  function setFill(fill: string) {
    onUpdate({ shape: { ...selected.shape, fill: fill.toUpperCase() } });
  }
</script>

{#snippet field(label: string, value: number, min: number, max: number, change: (value: number) => void)}
  <label class="flex min-w-0 items-center gap-1">
    {label}
    <input type="number" class="ui-input min-w-0 flex-1 px-1.5 py-1 text-[11px] tabular-nums"
      {min} {max} step="any" value={+value.toFixed(3)}
      onkeydown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
      onchange={(event) => {
        const input = event.currentTarget;
        if (input.value && input.validity.valid) change(input.valueAsNumber);
        else input.value = String(+value.toFixed(3));
      }} />
  </label>
{/snippet}

<div class="mb-2 shrink-0 space-y-2">
  <div class="grid grid-cols-3 gap-1">
    {#each SHAPES as preset}
      <button type="button" class="tool-button" title="添加{preset.label}" onclick={() => onAdd(preset)}>
        <span class="inline-block w-3.5 bg-current" class:rounded-full={preset.src !== "shape:rect"}
          style:height={preset.src === "shape:line" ? "2px" : "10px"}></span>
        {preset.label}
      </button>
    {/each}
  </div>
  {#if selected && validShape(selected)}
    {@const size = stickerSize(selected)}
    <div class="grid grid-cols-2 gap-2 border-b border-line pb-3 text-[11px] text-fg-muted">
      {@render field("宽", size.width, 2, 1600, w => onUpdate(shapeSize(w, size.height)))}
      {@render field("高", size.height, 2, 1600, h => onUpdate(shapeSize(size.width, h)))}
      <div class="flex items-center gap-1">
        <input type="color" aria-label="图形填色" class="h-6 w-6 shrink-0 cursor-pointer" value={selected.shape.fill}
          oninput={(event) => setFill(event.currentTarget.value)} />
        <input aria-label="图形色值" class="ui-input min-w-0 flex-1 px-1 py-1 font-mono text-[11px]"
          maxlength="7" value={selected.shape.fill}
          onkeydown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
          onchange={(event) => {
            const input = event.currentTarget;
            if (/^#[0-9a-f]{6}$/i.test(input.value)) setFill(input.value);
            else input.value = selected.shape.fill;
          }} />
      </div>
      {#if selected.src !== "shape:ellipse"}
        {@render field("圆角", selected.shape.radius ?? 0, 0, 800, radius => onUpdate({ shape: { ...selected.shape, radius } }))}
      {/if}
    </div>
  {/if}
</div>
