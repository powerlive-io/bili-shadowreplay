<script lang="ts">
  import { Camera, Trash2, X } from "lucide-svelte";
  import { onMount } from "svelte";
  import { trapFocus } from "../focus-trap";
  import { get_static_url, invoke } from "../invoker";
  import { screenshotLabel } from "../recording-screenshot";

  let { onclose, onpick }: { onclose: () => void; onpick?: (url: string) => void } = $props();
  let dialog: HTMLDialogElement;
  type Shot = { name: string; url: string };
  let shots = $state<Shot[]>([]);
  let selected = $state<Shot | null>(null);
  let loading = $state(true);
  let error = $state("");
  let confirming = $state(false);
  let deleting = $state(false);
  let deleteError = $state("");

  async function load() {
    loading = true;
    error = "";
    try {
      const names = await invoke<string[]>("list_recording_screenshots");
      shots = await Promise.all(names.map(async name => ({
        name, url: await get_static_url("output", `screenshots/${name}`),
      })));
      selected = shots[0] ?? null;
    } catch (cause) {
      error = `无法读取截图：${cause}`;
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    dialog.showModal();
    void load();
  });

  async function removeSelected() {
    if (!selected || onpick || deleting) return;
    deleteError = "";
    if (!confirming) {
      confirming = true;
      return;
    }
    const name = selected.name;
    const index = shots.findIndex(shot => shot.name === name);
    deleting = true;
    try {
      await invoke("delete_recording_screenshot", { name });
      shots = shots.filter(shot => shot.name !== name);
      selected = shots[Math.min(index, shots.length - 1)] ?? null;
    } catch (cause) {
      deleteError = `删除失败：${cause}`;
    } finally {
      confirming = false;
      deleting = false;
    }
  }
</script>

<dialog bind:this={dialog} use:trapFocus aria-label={onpick ? "选择截图素材" : "截图管理"}
  class="ui-modal m-auto h-[min(660px,85vh)] w-[min(960px,94vw)] p-0 backdrop:bg-black/50"
  onkeydown={(event) => event.stopPropagation()}
  oncancel={(event) => {
    event.preventDefault();
    if (deleting) return;
    if (confirming) confirming = false;
    else onclose();
  }}>
  <header class="ui-modal-header">
    <h2>{onpick ? "选择截图素材" : "截图管理"}</h2>
    <button class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label="关闭截图库" disabled={deleting} onclick={onclose}><X size={16} /></button>
  </header>
  {#if loading || error || !selected}
    <div class="flex flex-1 flex-col items-center justify-center gap-3 p-5 text-sm text-fg-muted">
      {#if loading}
        <p role="status">正在读取截图…</p>
      {:else if error}
        <p role="alert">{error}</p>
        <button class="ui-btn" onclick={load}>重试</button>
      {:else}
        <Camera size={24} />
        <p>还没有截图素材</p>
        <p class="text-xs">在录播预览的相机菜单开启「快速保存」，截图就会出现在这里。</p>
      {/if}
    </div>
  {:else}
    <div class="flex min-h-0 flex-1 flex-col sm:flex-row">
      <div class="grid max-h-[25%] shrink-0 grid-cols-3 content-start gap-2 overflow-y-auto p-3 sm:max-h-full sm:w-[32%] sm:grid-cols-2"
        aria-label="截图列表" role="group" inert={deleting}>
        {#each shots as shot (shot.name)}
          <button class="min-w-0 rounded-md border p-1 text-left {shot.name === selected.name ? 'border-accent bg-accent-soft' : 'border-transparent hover:bg-control-hover'}"
            title={shot.name} aria-label={shot.name} aria-pressed={shot.name === selected.name} onclick={() => {
              selected = shot;
              confirming = false;
              deleteError = "";
            }}>
            <img class="aspect-video w-full rounded-sm bg-sunken object-contain" src={shot.url} alt="" loading="lazy" />
            <span class="block truncate pt-1 text-[11px] tabular-nums">{screenshotLabel(shot.name)}</span>
          </button>
        {/each}
      </div>
      <figure class="flex min-h-0 min-w-0 flex-1 flex-col bg-sunken p-3">
        <img class="min-h-0 w-full flex-1 object-contain" src={selected.url} alt={`截图预览：${selected.name}`} />
        <figcaption class="break-all pt-2 text-center text-xs text-fg-muted">{selected.name}</figcaption>
      </figure>
    </div>
    <footer class="ui-modal-footer">
      {#if onpick}
        <button class="ui-btn ui-btn-primary" onclick={() => onpick?.(selected.url)}>使用这张截图</button>
      {:else}
        {#if deleteError}<span role="alert" class="text-xs text-danger-fg">{deleteError}</span>{/if}
        <button class="ui-btn ui-btn-danger" disabled={deleting} aria-busy={deleting} onclick={removeSelected}>
          <Trash2 size={14} />{deleting ? "删除中…" : confirming ? "确认删除" : "删除截图"}
        </button>
      {/if}
    </footer>
  {/if}
</dialog>
