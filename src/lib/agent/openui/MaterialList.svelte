<script module lang="ts">
  import { z } from "zod/v4";
  export const schema = z.object({ materialIds: z.array(z.number().int().positive()) });
</script>
<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import CatalogRow from "./CatalogRow.svelte";
  import PagedIndex from "./PagedIndex.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<PagedIndex label="素材列表" items={props.materialIds} frames>
  {#snippet row(id)}<CatalogRow frame={(props.materialIds?.length ?? 0) > 1} reference={{ kind: "material", id }} />{/snippet}
</PagedIndex>
