<script lang="ts">
  import { AlertTriangle } from "lucide-svelte";
  import {
    messageContentToDisplayParts, messageContentToMarkdown,
    type AssistantMessage, type MessageDisplayPart, type ToolCall, type ToolMessage,
  } from "../agent/messages";
  import { renderAssistantMarkdown, type AssistantMarkdownPart } from "../safe-markdown";
  import ChatMessageFooter from "./ChatMessageFooter.svelte";
  import AgentToolTrace from "./AgentToolTrace.svelte";
  import AgentExport from "./AgentExport.svelte";
  import AgentApproval from "./AgentApproval.svelte";

  let { message, formatTime, streaming = false, runningIds = [], onToolCallConfirm,
    onToolCallReject, onOfflineSubtitles, getToolCallState, confirmationDisabled = false }: {
    message: AssistantMessage;
    formatTime: (date: Date) => string;
    streaming?: boolean;
    runningIds?: string[];
    onToolCallConfirm?: (call: ToolCall) => void;
    onToolCallReject?: (call: ToolCall) => void;
    onOfflineSubtitles?: (call: ToolCall) => void;
    getToolCallState?: (id: string) => "none" | ToolMessage["resolution"];
    confirmationDisabled?: boolean;
  } = $props();

  let { pending, traces } = $derived.by(() => {
    const pending: ToolCall[] = [], traces: ToolCall[] = [];
    for (const call of message.toolCalls) {
      if (!call.executed && (getToolCallState?.(call.id) ?? "none") === "none") pending.push(call);
      else traces.push(call);
    }
    return { pending, traces };
  });

  let parts = $derived(messageContentToDisplayParts(message.content).flatMap(
    (part): (MessageDisplayPart | AssistantMarkdownPart)[] =>
      part.kind === "text" && part.format === "markdown"
        ? renderAssistantMarkdown(part.text, !message.isError, streaming) : [part],
  ));
</script>

<article aria-label="小轴的回复" class="answer chat-message">
  {#if message.isError}
    <span class="error"><AlertTriangle size={14} /> 回复失败</span>
  {:else if streaming}
    <span role="status" class="status">{runningIds.length ? "正在处理" : message.content ? "正在生成" : "等待模型"}</span>
  {/if}
  <AgentToolTrace calls={traces} {runningIds} resolution={getToolCallState} />
  {#if traces.some(c => c.name === "export_project")}
    <AgentExport calls={traces} />
  {/if}
  {#each parts as part}
    {#if part.kind === "image"}
      <img src={part.src} alt={part.alt} loading="lazy" class="max-h-96 max-w-full rounded-md object-contain" />
    {:else if part.kind === "text"}
      <pre class="overflow-auto whitespace-pre-wrap break-words bg-sunken p-3 text-xs">{part.text}</pre>
    {:else if part.kind === "openui"}
      {#await import("../agent/openui/AgentReport.svelte")}
        <span class="text-xs text-fg-muted">正在打开报告…</span>
      {:then { default: AgentReport }}
        <AgentReport program={part.program} {streaming} />
      {:catch}
        <pre class="whitespace-pre-wrap break-words text-xs">{part.program}</pre>
      {/await}
    {:else}
      <div class="prose prose-sm reply-text">{@html part.html}</div>
    {/if}
  {/each}
  {#if streaming}<div class="cursor" aria-hidden="true"></div>{/if}
  {#each pending as call (call.id)}
    <AgentApproval {call} disabled={confirmationDisabled || streaming}
      onConfirm={onToolCallConfirm} onReject={onToolCallReject} {onOfflineSubtitles} />
  {/each}
  <ChatMessageFooter timestamp={message.timestamp} {formatTime}
    content={streaming ? undefined : () => messageContentToMarkdown(message.content)} />
</article>

<style>
  .answer {display:grid;gap:9px;min-width:0;color:rgb(var(--c-fg))}
  .status {font-size:11px;color:rgb(var(--c-accent-fg))}
  .cursor {width:14px;height:3px;background:rgb(var(--c-accent));border-radius:2px}
  .error {display:flex;align-items:center;gap:6px;font-size:12px;color:rgb(var(--c-danger-fg))}
  .reply-text {min-width:0;max-width:100%;font-size:14px;line-height:1.75;overflow-wrap:anywhere}
  .reply-text :global(pre) {overflow:auto;background:rgb(var(--c-sunken));border-radius:6px;padding:10px;font-size:12px}
  .reply-text :global(a) {color:rgb(var(--c-accent-fg));text-decoration:underline}
  /* Treat model-generated thematic breaks as breathing room, not rules.
     Ignore leading/trailing breaks so they don't add gaps around OpenUI. */
  .reply-text :global(hr) {display:none}
  .reply-text > :global(:not(hr) ~ :not(hr)) {margin-top:.65em}
  .reply-text > :global(:not(hr) ~ hr + :not(hr)),
  .reply-text > :global(:not(hr) ~ :is(h1,h2,h3,h4,h5,h6)) {margin-top:1.3em}
  .reply-text :global(:is(h1,h2,h3,h4,h5,h6)) {font-weight:650;line-height:1.45}
  .reply-text :global(:is(h1,h2,h3)) {font-size:16px}
  .reply-text :global(ul), .reply-text :global(ol) {padding-inline-start:1.5em;list-style:revert}
  .reply-text :global(li > :is(ul,ol)) {margin-top:.2em}
</style>
