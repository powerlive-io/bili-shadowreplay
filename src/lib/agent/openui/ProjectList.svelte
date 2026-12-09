<script module lang="ts">
  import { z } from "zod/v4";
  export const schema = z.object({ projectIds: z.array(z.number().int().positive()) });
</script>
<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import CatalogRow from "./CatalogRow.svelte";
  import PagedIndex from "./PagedIndex.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<PagedIndex label="切片列表" items={props.projectIds}>
  {#snippet row(id)}<CatalogRow reference={{ kind: "project", id }} />{/snippet}
</PagedIndex>
