<script lang="ts">
  import { Highlighter } from "lucide-svelte";
  import { onMount } from "svelte";
  import { trapFocus } from "../../focus-trap";
  import type { SubtitleEmphasis, TimelineSubtitle } from "../../interface";
  import { subtitleEmphasisIndex } from "../../project-timeline";

  let { cue, onSave, onClose }: {
    cue: TimelineSubtitle;
    onSave: (value: SubtitleEmphasis | null) => void;
    onClose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let phrase = $derived(cue.emphasis?.phrase ?? "");
  let color = $derived(cue.emphasis?.color ?? "#ffd54f");
  let index = $derived(subtitleEmphasisIndex(cue.text, { phrase, color }));

  onMount(() => dialog.showModal());
</script>

<dialog bind:this={dialog} use:trapFocus aria-labelledby="emphasis-title"
  class="ui-modal m-auto w-[min(420px,94vw)] p-0 backdrop:bg-black/50"
  onkeydown={(event) => event.stopPropagation()}
  oncancel={onClose}>
  <div class="ui-modal-header">
    <h3 class="flex items-center gap-2" id="emphasis-title">
      <Highlighter size={16} /> 高亮关键词
    </h3>
  </div>
  <form class="flex min-h-0 flex-col" onsubmit={(event) => {
    event.preventDefault();
    if (index >= 0) onSave({ phrase, color });
  }}>
    <div class="ui-modal-body space-y-3">
      <p class="max-h-32 overflow-y-auto whitespace-pre-wrap break-words rounded-lg bg-[#171c25] p-4 text-center text-white">
        {#if index >= 0}{cue.text.slice(0, index)}<span style:color>{phrase}</span>{cue.text.slice(index + phrase.length)}{:else}{cue.text}{/if}
      </p>
      <div class="flex items-center gap-2">
        <input class="ui-input min-w-0 flex-1" aria-label="高亮短语" placeholder="输入字幕中的原文短语"
          bind:value={phrase} aria-invalid={!!phrase && index < 0} />
        <input type="color" class="h-8 w-10 cursor-pointer" aria-label="高亮颜色" bind:value={color} />
      </div>
      <p class="ui-hint" role="status">
        {phrase && index < 0 ? "请输入同一行中连续的原文，不含格式标签。" : "仅高亮第一处完全匹配的短语，持续整句。"}
      </p>
    </div>
    <div class="ui-modal-footer">
      {#if cue.emphasis}
        <button type="button" class="ui-btn ui-btn-ghost mr-auto" onclick={() => onSave(null)}>清除高亮</button>
      {/if}
      <button type="button" class="ui-btn" onclick={onClose}>取消</button>
      <button type="submit" class="ui-btn ui-btn-primary" disabled={index < 0}>应用</button>
    </div>
  </form>
</dialog>
