<script lang="ts" generics="T extends string">
  import { Check, Plug } from "lucide-svelte";
  import { tick } from "svelte";

  type Option = { value: T; name: string; logo?: string; icon?: typeof Plug; detail?: string; disabled?: boolean };
  let { setting, title, hint, selected, presets, other = [], disabled = false, onchoose }: {
    setting: string;
    title: string;
    hint: string;
    selected: string;
    presets: Option[];
    other?: Option[];
    disabled?: boolean;
    onchoose: (value: T) => void | Promise<void>;
  } = $props();
  const id = $props.id();

  async function choose(input: HTMLInputElement, value: T) {
    const group = input.closest("fieldset");
    const focused = document.activeElement === input;
    await onchoose(value);
    // A disabled fieldset drops keyboard focus while the service is changing.
    // Respect a move to another control, and follow the checked radio on rollback.
    await tick();
    if (focused && group?.isConnected && (document.activeElement === document.body || document.activeElement === input)) {
      group.querySelector<HTMLInputElement>("input:checked:enabled")?.focus({ preventScroll: true });
    }
  }
</script>

{#snippet choice(option: Option, compact: boolean)}
  <label class="relative block min-w-0">
    <input class="peer sr-only" type="radio" name="{id}-provider" value={option.value}
      disabled={option.disabled} checked={selected === option.value} onchange={(event) => choose(event.currentTarget, option.value)} />
    <span class="relative flex h-full min-w-0 cursor-pointer rounded-[8px] border border-line bg-surface text-fg hover:border-line-strong hover:bg-control peer-checked:border-accent peer-checked:bg-accent-soft peer-focus-visible:outline peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent peer-disabled:cursor-default peer-disabled:opacity-60 {compact
      ? 'items-center gap-2 py-1.5 pl-2.5 pr-7'
      : 'min-h-[76px] flex-col items-start justify-center gap-1.5 px-2 py-2'}">
      {#if option.logo}
        <span class="inline-flex shrink-0 items-center justify-center rounded-[7px] border border-slate-200 bg-white {compact ? 'h-6 w-6' : 'h-8 w-8'}">
          <img src="{import.meta.env.BASE_URL}{option.logo}" alt="" width={compact ? 15 : 21} height={compact ? 15 : 21} class="block" />
        </span>
      {:else}
        {@const Icon = option.icon ?? Plug}
        <span class="inline-flex shrink-0 items-center justify-center text-fg-muted {compact ? 'h-6 w-6' : 'h-8 w-8 rounded-[7px] border border-line bg-control'}">
          <Icon size={compact ? 16 : 20} aria-hidden="true" />
        </span>
      {/if}
      <span class="text-xs font-semibold">{option.name}</span>
      {#if option.detail}<span class="text-[11px] text-fg-muted">{option.detail}</span>{/if}
      {#if selected === option.value}
        <span class="absolute right-2 grid h-4 w-4 place-items-center rounded-full bg-accent-fg text-surface {compact ? '' : 'top-2'}" aria-hidden="true">
          <Check size={11} strokeWidth={3} />
        </span>
      {/if}
    </span>
  </label>
{/snippet}

<fieldset class="min-w-0 px-4 py-3" data-setting={setting} {disabled} aria-describedby="{id}-hint">
  <legend class="sr-only">{title}</legend>
  <h3 class="ui-label">{title}</h3>
  <p class="ui-hint mt-0.5" id="{id}-hint">{hint}</p>
  <div class="presets mt-3 grid max-w-[45rem] gap-2">
    {#each presets as option (option.value)}{@render choice(option, false)}{/each}
  </div>
  {#if other.length}
    <div class="mt-2 flex flex-wrap gap-2">
      {#each other as option (option.value)}{@render choice(option, true)}{/each}
    </div>
  {/if}
</fieldset>

<style>
  fieldset {
    container-type: inline-size;
  }

  .presets {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 6rem), 1fr));
  }

  /* Keep five providers on one row or wrap to 3 + 2, never 4 + 1. */
  @container (min-width: 19rem) and (width < 32rem) {
    .presets {
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }
  }
</style>
