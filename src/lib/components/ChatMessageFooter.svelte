<script lang="ts">
  import CopyMarkdownButton from "./CopyMarkdownButton.svelte";

  let { timestamp, formatTime, content, alignEnd = false }: {
    timestamp: string;
    formatTime: (date: Date) => string;
    content?: string | (() => string);
    alignEnd?: boolean;
  } = $props();
</script>

<footer class="select-none" class:align-end={alignEnd}>
  <time datetime={timestamp}>{formatTime(new Date(timestamp))}</time>
  {#if content}<span class="copy"><CopyMarkdownButton {content} /></span>{/if}
</footer>

<style>
  footer {display:flex;align-items:center;gap:5px;min-height:24px;font-size:11px;font-variant-numeric:tabular-nums;color:rgb(var(--c-fg-muted))}
  .align-end {justify-content:flex-end}
  time {opacity:0}
  .copy {display:inline-flex}
  @media (hover:hover) {
    .copy {opacity:0;pointer-events:none}
    :global(.chat-message:hover) time,
    :global(.chat-message:hover) .copy,
    .copy:focus-within {opacity:1}
    :global(.chat-message:hover) .copy,
    .copy:focus-within {pointer-events:auto}
  }
</style>
