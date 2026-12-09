<script module lang="ts">
  import { z } from "zod/v4";
  import { schema as archiveRef } from "./ArchivePreview.svelte";
  // These are data objects, not references to the registered ArchivePreview component.
  export const schema = z.object({ archives: z.array(z.object(archiveRef.shape)) });
</script>
<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import CatalogRow from "./CatalogRow.svelte";
  import PagedIndex from "./PagedIndex.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<PagedIndex label="录播列表" items={props.archives}>
  {#snippet row(item)}
    <CatalogRow featured={props.archives?.length === 1} reference={{ kind: "archive", roomId: item?.roomId, liveId: item?.liveId }} />
  {/snippet}
</PagedIndex>
