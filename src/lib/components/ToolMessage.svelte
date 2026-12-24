<script lang="ts">
  import { CornerDownRight } from "lucide-svelte";
  import { messageContentToDisplayParts, messageContentToMarkdown, type ToolMessage } from "../agent/messages";
  import { toolLabel } from "../agent/tool-label";
  import CopyMarkdownButton from "./CopyMarkdownButton.svelte";
  let { message }: { message: ToolMessage } = $props();
  let expanded = $state(false);
  let queued = $derived.by(() => {
    if (message.status !== "success" || typeof message.content !== "string") return false;
    try {
      const result = JSON.parse(message.content);
      return Boolean(result?.task_id && ["pending", "processing"].includes(result.status));
    } catch { return false; }
  });
</script>

<details class="rounded-md border-l-2 border-line pl-3 text-[12px] text-fg-secondary" bind:open={expanded}>
  <summary class="cursor-pointer py-1">
    <CornerDownRight class="inline" size={13} /> {message.resolution === "offline" ? "仅用离线识别（已拒绝云端转写）" : toolLabel(message.name)} ·
    <span class:text-danger-fg={message.status === "error" && message.resolution !== "rejected"}>
      {message.resolution === "rejected" ? "已拒绝" : queued ? "已提交后台任务" : message.status === "success" ? "执行成功" : "执行失败"}
    </span>
  </summary>
  {#if expanded}
    <div class="flex items-center gap-2 text-fg-muted"><code>{message.toolCallId}</code><CopyMarkdownButton content={() => messageContentToMarkdown(message.content)} /></div>
    {#each messageContentToDisplayParts(message.content) as part}
      {#if part.kind === "image"}<img src={part.src} alt={part.alt} loading="lazy" class="max-h-72 max-w-full" />
      {:else}<pre class="max-h-64 overflow-auto whitespace-pre-wrap break-words bg-sunken p-2">{part.text}</pre>{/if}
    {/each}
  {/if}
</details>
