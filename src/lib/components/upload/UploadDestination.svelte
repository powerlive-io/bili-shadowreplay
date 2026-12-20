<script lang="ts">
  import { AlertCircle, CheckCircle2, ChevronRight, Layers, Loader2, Search, Video } from "lucide-svelte";
  import type { NamedId, UploadArchive, UploadTarget } from "../../interface";
  import { invoke } from "../../invoker";

  interface Props {
    uid: string;
    editable: boolean;
    target?: UploadTarget;
    seasonReady: boolean;
  }
  interface Season {
    season: NamedId;
    sections: NamedId[];
  }
  interface ArchivePage {
    archives: UploadArchive[];
    more: boolean;
  }

  let { uid, editable, target = $bindable(), seasonReady = $bindable() }: Props = $props();
  let kind = $derived(target?.kind);
  let selected = $derived(target?.kind === "append" ? target.archive : undefined);
  let keyword = $state("");
  let page = $state(1);
  let results = $state.raw<ArchivePage>();
  let seasons = $state.raw<Season[]>([]);
  let seasonId = $derived(target?.kind === "season" ? target.season?.id : undefined);
  let sectionId = $derived(target?.kind === "season" ? target.section?.id : undefined);
  let sections = $derived(seasons.find((s) => s.season.id === seasonId)?.sections ?? []);
  let loading = $state(false);
  let error = $state("");
  let retry = $state(0);

  // A saved selection may have been deleted since the draft was last opened.
  $effect(() => {
    seasonReady = sections.some((s) => s.id === sectionId);
  });

  $effect(() => {
    if (!editable || !uid || !kind || selected) return;
    const account = uid;
    const append = kind === "append";
    const query = append ? { uid: account, page, keyword } : null;
    retry;
    loading = true;
    error = "";
    results = undefined;
    seasons = [];
    // Discard late responses after a different account, mode, or search.
    let current = true;
    const timer = setTimeout(async () => {
      try {
        if (query) {
          const data = await invoke<ArchivePage>("get_upload_archives", query);
          if (current) results = data;
        } else {
          const data = await invoke<Season[]>("get_upload_seasons", { uid: account });
          if (current) seasons = data;
        }
      } catch (e) {
        if (current) error = String(e).replace(/^.*?Failed to invoke \w+:\s*(?:Error:\s*)?/s, "");
      } finally {
        if (current) loading = false;
      }
    }, query?.keyword ? 300 : 0);
    return () => { current = false; clearTimeout(timer); };
  });

  function chooseSeason(id: number) {
    const entry = seasons.find((s) => s.season.id === id);
    target = {
      kind: "season",
      season: entry?.season,
      section: entry?.sections.length === 1 ? entry.sections[0] : undefined,
    };
  }

  function chooseSection(id: number) {
    if (target?.kind === "season") {
      target = { ...target, section: sections.find((s) => s.id === id) };
    }
  }
</script>

{#snippet lookupStatus()}
  {#if !uid}
    <p class="ui-hint">请先在顶部选择投稿账号，以查看该账号的{kind === "append" ? "稿件" : "合集"}。</p>
  {:else if loading}
    <p class="flex items-center gap-2 text-xs text-fg-muted" role="status">
      <Loader2 class="h-3.5 w-3.5 animate-spin" />正在读取{kind === "append" ? "稿件" : "合集"}…
    </p>
  {:else if error}
    <div class="flex items-center gap-2 text-xs text-danger-fg" role="alert">
      <AlertCircle size={15} class="shrink-0" />
      <span class="min-w-0 flex-1 break-words">{error}</span>
      <button type="button" class="ui-btn ui-btn-sm" onclick={() => retry++}>重试</button>
    </div>
  {/if}
{/snippet}

{#if kind === "append"}
  <section class="min-w-0 space-y-2.5 text-[13px]" aria-label="目标稿件">
    <h4 class="font-semibold">{selected ? "追加至" : "选择已有稿件"}</h4>
    {#if selected}
      <div class="flex items-center gap-3 rounded-lg border border-accent/30 bg-accent-soft px-3 py-2.5">
        <CheckCircle2 size={17} class="shrink-0 text-accent-fg" />
        <div class="min-w-0 flex-1">
          <p class="break-words font-medium">{selected.title}</p>
          <p class="mt-0.5 select-text text-xs text-fg-secondary">{selected.bvid}</p>
        </div>
        {#if editable}
          <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost text-accent-fg"
            onclick={() => target = { kind: "append" }}>更换稿件</button>
        {/if}
      </div>
    {:else if editable}
      {#if !uid}
        {@render lookupStatus()}
      {:else}
        <div class="relative">
          <Search size={15} class="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-fg-muted" />
          <input type="search" class="ui-input h-8 w-full pl-8" aria-label="搜索已有稿件" placeholder="按稿件标题搜索"
            bind:value={keyword} oninput={() => page = 1} />
        </div>
        <!-- Reserve the results area so typing and paging don't move the dialog. -->
        <div class="flex h-[15.25rem] flex-col overflow-hidden rounded-lg border border-line" aria-busy={loading}>
          {#if loading || error}
            <div class="flex flex-1 items-center justify-center p-3">{@render lookupStatus()}</div>
          {:else if results}
            <div class="custom-scrollbar-light min-h-0 flex-1 divide-y divide-line overflow-y-auto">
              {#each results.archives as archive (archive.aid)}
                <button type="button" class="group flex w-full items-center gap-2.5 px-3 py-2 text-left hover:bg-control focus-visible:bg-accent-soft focus-visible:outline-none"
                  onclick={() => target = { kind: "append", archive }}>
                  <Video size={16} class="shrink-0 text-fg-muted group-hover:text-accent-fg" />
                  <span class="min-w-0 flex-1">
                    <span class="block truncate font-medium" title={archive.title}>{archive.title}</span>
                    <span class="block text-[11px] text-fg-muted">{archive.bvid}</span>
                  </span>
                  <ChevronRight size={15} class="shrink-0 text-fg-faint group-hover:text-accent-fg" />
                </button>
              {:else}
                <p class="grid h-full place-items-center px-3 text-center text-xs text-fg-muted">{keyword ? "未找到匹配的稿件，试试其他关键词" : "该账号暂无稿件"}</p>
              {/each}
            </div>
            {#if page > 1 || results.more}
              <div class="flex shrink-0 items-center justify-between border-t border-line bg-control p-1 text-xs text-fg-muted">
                <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost" disabled={page === 1} onclick={() => page--}>上一页</button>
                第 {page} 页
                <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost" disabled={!results.more} onclick={() => page++}>下一页</button>
              </div>
            {/if}
          {/if}
        </div>
      {/if}
    {/if}
  </section>
{:else if editable || target?.kind === "season"}
  <section class="min-w-0 space-y-3 border-t border-line pt-3 text-[13px]">
    {#if editable}
      <label class="flex cursor-pointer items-center gap-2 font-semibold">
        <Layers size={15} class={kind === "season" ? "text-accent-fg" : "text-fg-muted"} />
        加入合集
        <span class="ui-switch ml-auto">
          <input type="checkbox" checked={kind === "season"}
            onchange={(e) => target = e.currentTarget.checked ? { kind: "season" } : undefined} />
          <span></span>
        </span>
      </label>
    {/if}
    {#if target?.kind === "season"}
      {#if !editable}
        <p class="break-words"><span class="mr-3 font-semibold">合集</span>{target.season?.title} / {target.section?.title || "默认分组"}</p>
      {:else if !uid || loading || error}
        {@render lookupStatus()}
      {:else if seasons.length}
        <div class="grid grid-cols-2 gap-2">
          <label class="grid min-w-0 gap-1 text-xs text-fg-muted">合集
            <select class="ui-input block w-full truncate" aria-label="合集" value={seasonId ?? ""}
              onchange={(e) => chooseSeason(Number(e.currentTarget.value))}>
              <option value="">选择合集</option>
              {#each seasons as { season } (season.id)}
                <option value={season.id}>{season.title}</option>
              {/each}
            </select>
          </label>
          <label class="grid min-w-0 gap-1 text-xs text-fg-muted">分组
            <select class="ui-input block w-full truncate" aria-label="合集分组" value={sectionId ?? ""}
              disabled={!sections.length} onchange={(e) => chooseSection(Number(e.currentTarget.value))}>
              <option value="">选择分组</option>
              {#each sections as section (section.id)}
                <option value={section.id}>{section.title || "默认分组"}</option>
              {/each}
            </select>
          </label>
        </div>
        {#if seasonId && (!sections.length || (sectionId && !seasonReady))}
          <p class="ui-hint">所选合集或分组不可用，请重新选择。</p>
        {/if}
      {:else}
        <p class="ui-hint">该账号暂无合集，请先在 B 站创作中心创建。</p>
      {/if}
    {/if}
  </section>
{/if}
