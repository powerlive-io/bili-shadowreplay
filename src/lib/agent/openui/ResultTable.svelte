<script module lang="ts">
  import { z } from "zod/v4";

  export const schema = z.object({
    columns: z.array(z.string()),
    rows: z.array(z.array(z.string())),
  });
</script>

<script lang="ts">
  import type { ComponentRenderProps } from "@openuidev/svelte-lang";
  let { props }: ComponentRenderProps<typeof schema> = $props();
</script>

<div class="overflow-x-auto border-y border-line">
  <table class="w-full border-collapse text-left text-[13px] tabular-nums">
    <thead class="bg-sunken text-xs text-fg-muted">
      <tr>
        {#each props.columns as column}
          <th scope="col" class="whitespace-nowrap px-3 py-1.5 font-medium">{column}</th>
        {/each}
      </tr>
    </thead>
    <tbody>
      {#each props.rows as row}
        <tr class="border-t border-line even:bg-control/50">
          {#each row as cell}
            <td class="break-words px-3 py-2 align-top">{cell}</td>
          {/each}
        </tr>
      {/each}
    </tbody>
  </table>
</div>
