<script module lang="ts">
  import { z } from "zod/v4";
  export const schema = z.object({ roomId: z.string(), liveId: z.string() });
</script>
<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  import CatalogRow from "./CatalogRow.svelte";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<CatalogRow featured reference={{ kind: "archive", roomId: props.roomId, liveId: props.liveId }} />
