<script lang="ts">
  import { ChevronDown, X } from "lucide-svelte";
  import { MAX_TRACKING, textEmphasisIndex, type ElementChanges, type TextElement } from "../../cover-elements";

  let { text, onUpdate }: { text: TextElement; onUpdate: (changes: ElementChanges) => void } = $props();
  let root: HTMLDivElement;
  let open = $state(false);
  let phrase = $derived(text.emphasis?.phrase ?? "");
  let color = $derived(text.emphasis?.color ?? "#FFE14D");
  const multiline = $derived(/[\r\n\u2028\u2029]/.test(text.content));
  const matched = $derived(textEmphasisIndex(text.content, { phrase, color }) >= 0);

  function emphasize() {
    if (matched) onUpdate({ emphasis: { phrase, color } });
    else if (!phrase && text.emphasis) onUpdate({ emphasis: undefined });
  }

  function close() {
    open = false;
    phrase = text.emphasis?.phrase ?? "";
    color = text.emphasis?.color ?? "#FFE14D";
  }
</script>

<svelte:window
  onpointerdown={(event) => {
    if (open && !root.contains(event.target as Node)) close();
  }}
  onkeydowncapture={(event) => {
    if (open && event.key === "Escape" && !event.isComposing) {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  }}
/>

<div class="relative" bind:this={root}>
  <button type="button" title="字距和局部着色" aria-expanded={open}
    class="ui-btn ui-btn-sm ui-btn-ghost {open || text.tracking || text.emphasis ? 'ui-btn-active' : ''}"
    onclick={() => open ? close() : (open = true)}>
    排版 <ChevronDown size={12} />
  </button>
  {#if open}
    <div class="ui-menu absolute right-0 top-full z-30 mt-1.5 w-[232px] space-y-2.5 p-3 text-xs text-fg-secondary">
      <label class="flex items-center gap-2">
        字距
        <input type="range" class="min-w-0 flex-1" aria-label="字距" min="0" max={MAX_TRACKING} step="0.01"
          value={text.tracking ?? 0}
          oninput={(event) => onUpdate({ tracking: event.currentTarget.valueAsNumber || undefined })} />
        <span class="tabular-nums">{text.tracking ?? 0} em</span>
      </label>
      <div class="space-y-1.5 border-t border-line pt-2.5">
        <div class="flex items-center justify-between">
          局部着色
          {#if phrase || text.emphasis}
            <button type="button" class="flex items-center gap-1 text-[11px] text-fg-muted hover:text-fg"
              onclick={() => { phrase = ""; emphasize(); }}>
              <X size={12} /> 清除
            </button>
          {/if}
        </div>
        {#if !multiline}
          <div class="flex items-center gap-2">
            <input type="text" class="ui-input h-7 min-w-0 flex-1" aria-label="强调文字" placeholder="输入原文中的短语"
              value={phrase} aria-invalid={!!phrase && !matched}
              oninput={(event) => {
                phrase = event.currentTarget.value;
                if (!(event instanceof InputEvent && event.isComposing)) emphasize();
              }}
              oncompositionend={emphasize} />
            <input type="color" class="h-7 w-7 cursor-pointer" aria-label="强调颜色" value={color}
              oninput={(event) => { color = event.currentTarget.value.toUpperCase(); emphasize(); }} />
          </div>
        {/if}
        <p class="text-[11px] text-fg-muted" aria-live="polite">
          {multiline ? "仅单行文字支持局部着色" : phrase && !matched ? "未匹配原文，未应用" : "只为首次匹配的文字着色"}
        </p>
      </div>
    </div>
  {/if}
</div>
