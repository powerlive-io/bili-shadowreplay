<script lang="ts">
  import { Renderer, type ParseResult } from "@openuidev/svelte-lang";
  import { library } from "./library";

  let { program, streaming = false }: { program: string; streaming?: boolean } = $props();
  let failedProgram = $state<string | null>(null);

  function checkReport(result: ParseResult | null) {
    if (streaming) return;
    if (!result || result.root?.typeName !== library.root || result.meta.incomplete ||
        result.meta.unresolved.length || result.meta.errors.length ||
        result.queryStatements.length || result.mutationStatements.length) {
      failedProgram = program;
    }
  }
</script>

{#if !streaming && failedProgram === program}
  <p class="mb-1 text-[12px] text-fg-muted">无法显示分析结果，以下是原始回复。</p>
  <pre class="overflow-x-auto whitespace-pre-wrap break-words text-[12px] text-fg-secondary">{program}</pre>
{:else}
  <!-- Model-authored reports have no tool provider, action handler, or HTML sink. -->
  <Renderer response={program} {library} isStreaming={streaming} onParseResult={checkReport}
    onError={(errors) => { if (!streaming && errors.length) failedProgram = program; }} />
{/if}
