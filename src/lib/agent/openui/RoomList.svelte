<script module lang="ts">
  import { z } from "zod/v4";
  export const schema = z.object({ rooms: z.array(z.object({ platform: z.string(), roomId: z.string() })) });
</script>
<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import CatalogRow from "./CatalogRow.svelte";
  import PagedIndex from "./PagedIndex.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<PagedIndex label="直播间列表" items={props.rooms}>
  {#snippet row(item)}
    <CatalogRow reference={{ kind: "room", platform: item?.platform, roomId: item?.roomId }} />
  {/snippet}
</PagedIndex>
