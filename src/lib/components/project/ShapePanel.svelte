<script lang="ts">
  import { SHAPES, shapeSize, stickerSize, validShape, type StickerElement } from "../../cover-elements";

  type Props =
    | { onAdd: (preset: typeof SHAPES[number]) => void; selected?: never; onUpdate?: never }
    | { selected: StickerElement; onUpdate: (changes: Partial<StickerElement>) => void; onAdd?: never };

  let { selected, onAdd, onUpdate }: Props = $props();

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

{#if onAdd}
  <details class="preset-section" open>
    <summary>基础图形</summary>
    <div class="preset-grid grid-cols-3">
      {#each SHAPES as preset}
        <button type="button" class="preset-tile" title="添加{preset.label}" onclick={() => onAdd(preset)}>
          <svg viewBox="0 0 56 28" class="h-7 w-full" fill="#85e3ff" aria-hidden="true">
            {#if preset.src === "shape:ellipse"}
              <circle cx="28" cy="14" r="11" />
            {:else if preset.src === "shape:line"}
              <path d="M10 22L46 6" stroke="#85e3ff" stroke-width="3" stroke-linecap="round" />
            {:else}
              <rect x="12" y="5" width="32" height="18" />
            {/if}
          </svg>
          {preset.label}
        </button>
      {/each}
    </div>
  </details>
{:else if selected && validShape(selected)}
  {@const size = stickerSize(selected)}
  <div class="mb-2">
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
  </div>
{/if}
