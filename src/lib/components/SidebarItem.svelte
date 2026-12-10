<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    active: boolean;
    label: string;
    /** Icon only; the label is clipped and shown as a tooltip. */
    collapsed: boolean;
    dot?: boolean;
    icon: Snippet;
    trailing?: Snippet;
    onclick: () => void;
  }

  let { active, label, collapsed, dot = false, icon, trailing, onclick }: Props = $props();
</script>

<!-- The icon keeps its position in both widths; collapsing only clips the label. -->
<div
  class="flex h-8 items-center rounded-[8px] text-[13px] transition-colors {active
    ? 'bg-accent-soft font-medium text-accent-fg'
    : 'text-fg-secondary hover:bg-control-hover hover:text-fg'}"
>
  <button
    type="button"
    {onclick}
    title={collapsed ? label : undefined}
    aria-current={active ? "page" : undefined}
    class="relative flex h-full min-w-0 flex-1 items-center gap-2.5 overflow-hidden whitespace-nowrap rounded-[8px] px-2.5 text-left focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
  >
    {@render icon()}
    <span>{label}</span>
    {#if dot}
      <span
        class="h-1.5 w-1.5 shrink-0 rounded-full bg-danger {collapsed
          ? 'absolute left-[23px] top-[7px]'
          : 'ml-auto'}"
      ></span>
    {/if}
  </button>
  {@render trailing?.()}
</div>
