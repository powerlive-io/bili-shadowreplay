<script lang="ts">
  import { onMount } from "svelte";
  import { RefreshCw } from "lucide-svelte";
  import { loadArchiveList } from "../lib/archives";
  import { createArchiveListRefresh } from "../lib/archive-list-refresh";
  import { archiveViewMode, type ArchiveViewMode } from "../lib/stores/archive-view";
  import { pageVisibility } from "../lib/page-visibility";
  import type { RecordItem } from "../lib/db";
  import type { RecorderInfo, RecorderList } from "../lib/interface";
  import { invoke } from "../lib/invoker";
  import { registerCommands } from "../lib/stores/commands";
  import ArchiveList from "../lib/components/ArchiveList.svelte";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";

  let archiveList = $state({ archives: [] as RecordItem[], loading: true, loadError: "" });
  let rooms: RecorderInfo[] = $state([]);
  const pageVisible = pageVisibility();

  async function fetchArchives(view: ArchiveViewMode, active: () => boolean) {
    await loadArchiveList(archiveList, view, active, null, async () => {
      const recorders = await invoke<RecorderList>("get_recorder_list");
      if (!active()) return;
      rooms = recorders.recorders;
      archiveList.loadError = "";
    });
  }

  const archiveRefresh = createArchiveListRefresh(fetchArchives, ["records-changed", "recorders-changed"]);
  const loadArchives = archiveRefresh.run;
  $effect(() => archiveRefresh.watch(pageVisible() ? $archiveViewMode : null));
  onMount(() => registerCommands([{
    id: "archive:refresh", group: "action", title: "刷新录播列表", detail: "录播",
    icon: RefreshCw, keywords: ["refresh archives", "reload"], page: "录播", run: loadArchives,
  }]));
</script>

<PageTitlebar title="录播档案">
  {#snippet subtitle()}
    <span class="truncate text-[12px] text-fg-muted">管理所有直播间的录播记录，可以查看、播放和管理历史直播内容。</span>
  {/snippet}
  <button class="titlebar-icon-button" title="刷新" aria-label="刷新" onclick={loadArchives} disabled={archiveList.loading}>
    <RefreshCw class={`h-4 w-4 ${archiveList.loading ? "animate-spin motion-reduce:animate-none" : ""}`} />
  </button>
</PageTitlebar>

<ArchiveList archives={archiveList.archives} {rooms} loading={archiveList.loading} error={archiveList.loadError} filterRooms onrefresh={loadArchives} />
