<script lang="ts">
  import type { HumanMessage } from "../agent/messages";
  import AgentAttachmentList from "./AgentAttachmentList.svelte";
  import ChatMessageFooter from "./ChatMessageFooter.svelte";
  let { message, formatTime }: { message: HumanMessage; formatTime: (date: Date) => string } = $props();
</script>

<article aria-label="你的消息" class="chat-message ml-auto w-fit max-w-[90%]">
  <div class="rounded-[12px_3px_12px_12px] bg-[rgb(var(--c-chat-bubble))] px-4 py-2.5 text-sm leading-relaxed text-fg">
    {#if message.content}<div class="whitespace-pre-wrap break-words">{message.content}</div>{/if}
    <AgentAttachmentList attachments={message.attachments} />
  </div>
  <ChatMessageFooter timestamp={message.timestamp} {formatTime} content={message.content} alignEnd />
</article>
