<script lang="ts">
  import { onMount } from "svelte";
  import { ArrowDown, Clapperboard, ListVideo, Search, Trash2 } from "lucide-svelte";
  import { registerCommands } from "../lib/stores/commands";
  import { agentChat } from "../lib/agent/agent";
  import { loadConversation, saveConversation } from "../lib/agent/conversation-store";
  import { invokeToolByName } from "../lib/agent/tools";
  import { invoke } from "../lib/invoker";
  import type { LlmConfig } from "../lib/interface";
  import { llmConnectionArgs, llmConnectionReady } from "../lib/llm";
  import type { ChatMessage, AssistantMessage, ToolMessage, ToolCall, MessageAttachment } from "../lib/agent/messages";
  import AgentComposer from "../lib/components/AgentComposer.svelte";
  import HumanMessage from "../lib/components/HumanMessage.svelte";
  import AIMessage from "../lib/components/AIMessage.svelte";
  import ToolResult from "../lib/components/ToolMessage.svelte";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";
  import AgentSettingsMenu from "../lib/components/AgentSettingsMenu.svelte";

  let { onNavigateSettings }: { onNavigateSettings?: () => void } = $props();
  let composerKey = $state(0);
  let messages = $state<ChatMessage[]>([]);
  let draft = $state.raw<AssistantMessage | null>(null);
  let runningIds = $state<string[]>([]);
  let busy = $state(false);
  let switchingModel = $state(false);
  let loaded = $state(false);
  let restoring = $state(false);
  let storageError = $state("");
  let settings = $state<LlmConfig | null>(null);
  let configured = $derived(Boolean(settings?.model.trim() && llmConnectionReady(settings)));
  let starting = $derived(loaded && !messages.length);
  let viewport: HTMLDivElement;
  let transcript: HTMLDivElement;
  let following = $state(true);
  let disposed = false;
  let results = $derived(new Map(messages.filter((m): m is ToolMessage => m.kind === "tool").map(m => [m.toolCallId, m])));
  let pending = $derived(messages.some(m => m.kind === "assistant" && m.toolCalls.some(c => !c.executed && !results.has(c.id))));
  let enabled = $derived(loaded && configured && !busy && !pending && !switchingModel);
  let canClear = $derived(loaded && !busy && !switchingModel && messages.length > 0);
  const prompts = [
    { icon: ListVideo, title: "浏览最近录播", text: "列出最近三场录播，给我录播预览和时长。" },
    { icon: Search, title: "寻找高光片段", text: "根据最近一场录播的弹幕和字幕整理高光时间线，附上录播预览。" },
    { icon: Clapperboard, title: "剪一条高光切片", text: "从最近一场录播里挑一个精彩片段，剪成约 45 秒的高光。新建可编辑的切片工程，精剪后给我打开入口，不用导出或投稿。" },
  ];
  async function restore() {
    if (restoring) return;
    restoring = true;
    try { messages = await loadConversation(); loaded = true; storageError = ""; }
    catch { storageError = "无法读取历史对话。"; }
    finally { restoring = false; }
  }
  async function persist() {
    try { await saveConversation($state.snapshot(messages)); storageError = ""; }
    catch { storageError = "对话尚未保存，请重试。"; }
  }
  function clear() {
    if (!canClear) return;
    messages = []; composerKey++; following = true; void persist();
  }
  async function loadSettings() {
    try { settings = await invoke<LlmConfig>("get_llm_config"); }
    catch { settings = null; }
  }

  async function changeModel(model: string) {
    if (busy || switchingModel) throw new Error("助手正在处理请求");
    switchingModel = true;
    try {
      const current = await invoke<LlmConfig>("get_llm_config");
      await invoke("update_llm_config", { ...llmConnectionArgs(current), model });
      settings = { ...current, model };
      window.dispatchEvent(new CustomEvent("llm-config-updated", { detail: { model } }));
    } finally {
      switchingModel = false;
    }
  }

  // Deltas are transient. Batch DOM work to a paint and only persist the server's final response.
  async function respond() {
    const timestamp = new Date().toISOString();
    const calls = new Map<string, ToolCall>();
    const running = new Set<string>();
    let content = "", paint = 0;
    draft = { kind: "assistant", timestamp, content, toolCalls: [] };
    function publish() {
      paint = 0;
      if (disposed) return;
      draft = { kind: "assistant", timestamp, content, toolCalls: [...calls.values()] };
      runningIds = [...running];
    }
    try {
      const response = await agentChat(messages, event => {
        if (disposed) return;
        if (event.type === "text") content += event.delta;
        else if (event.type === "nextTurn") content = "";
        else if (event.type === "tool") {
          calls.set(event.call.id, event.call);
          if (event.running) running.add(event.call.id); else running.delete(event.call.id);
        }
        if (!paint) paint = requestAnimationFrame(publish);
      });
      if (!disposed) messages = [...messages, response];
    } catch (e) {
      if (!disposed) messages = [...messages, {
        kind: "assistant", isError: true, timestamp, content: `未能完成回复：${String(e)}`,
        // An interrupted draft must never surface a new actionable confirmation.
        toolCalls: [...calls.values()].filter(c => c.executed && !running.has(c.id)),
      }];
    } finally {
      cancelAnimationFrame(paint);
      draft = null; runningIds = [];
      if (!disposed) void persist();
    }
  }
  async function send(content: string, attachments: MessageAttachment[] = []) {
    if (!enabled || (!content.trim() && !attachments.length)) return;
    busy = true; following = true;
    messages = [...messages, { kind: "human", content, attachments, timestamp: new Date().toISOString() }];
    void persist();
    try { await respond(); } finally { busy = false; }
  }
  async function resolveCall(call: ToolCall, accept: boolean) {
    if (!loaded || busy || switchingModel || call.executed || !call.id || results.has(call.id)) return;
    busy = true; following = true;
    const result: ToolMessage = { kind: "tool", name: call.name, toolCallId: call.id,
      timestamp: new Date().toISOString(), resolution: accept ? "confirmed" : "rejected",
      status: accept ? "success" : "error", content: "" };
    try {
      if (accept) {
        try {
          const value = await invokeToolByName(call.name, call.args);
          result.content = typeof value === "string" ? value : JSON.stringify(value) ?? "";
        } catch (e) {
          result.status = "error";
          result.content = JSON.stringify({ error: true, message: String(e), tool: call.name, args: call.args });
        }
      } else result.content = JSON.stringify({ rejected: true, tool: call.name, args: call.args });
      messages = [...messages, result]; void persist();
      if (!pending && configured) await respond();
    } finally { busy = false; }
  }
  onMount(() => {
    void restore(); void loadSettings();
    window.addEventListener("llm-config-updated", loadSettings);
    const unregister = registerCommands([{ id: "ai:clear", group: "action", title: "清空助手对话",
      detail: "助手", icon: Trash2, keywords: ["clear conversation"], page: "助手",
      available: () => canClear, run: clear }]);
    const resize = new ResizeObserver(() => { if (following) viewport.scrollTop = viewport.scrollHeight; });
    resize.observe(transcript);
    return () => { disposed = true; resize.disconnect(); unregister(); window.removeEventListener("llm-config-updated", loadSettings); };
  });
</script>

<PageTitlebar title="助手">
  <AgentSettingsMenu {settings} busy={busy || switchingModel} {canClear}
    onModelChange={changeModel} onClear={clear} onConfigure={onNavigateSettings} />
</PageTitlebar>

<div class="desk" class:starting role="region" aria-label="AI 助手">
  <div class="viewport" bind:this={viewport} onscroll={() => following = viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop < 64}>
    <div class="transcript select-text" bind:this={transcript}>
      {#if !loaded && !storageError}
        <p role="status" class="text-xs text-fg-muted">正在读取对话…</p>
      {:else if !messages.length}
        <div class="welcome">
          <h2>从哪场录播开始？</h2>
          <p>{configured ? "输入直播间、录播标题，或一句你记得的弹幕。也可以直接让我剪一条高光。" : "连接 OpenAI 兼容模型或 Ollama，再查找和回看录播。"}</p>
          {#if configured}
            <p class="mt-2 text-xs text-fg-muted">所选模型可直接读取字幕、画面等资料，并按你的要求执行编辑，不会逐项弹窗。</p>
          {/if}
          {#if !configured}<button class="ui-btn ui-btn-primary mt-4" onclick={onNavigateSettings}>配置模型</button>{/if}
        </div>
      {/if}
      {#each messages as message}
        {#if message.kind === "human"}<HumanMessage {message} formatTime={clock} />
        {:else if message.kind === "tool"}<ToolResult {message} />
        {:else}
          <AIMessage {message} formatTime={clock} getToolCallState={id => results.get(id)?.resolution ?? "none"}
            confirmationDisabled={busy || switchingModel || !loaded} onToolCallConfirm={c => resolveCall(c, true)} onToolCallReject={c => resolveCall(c, false)} />
        {/if}
      {/each}
      {#if draft}<AIMessage message={draft} formatTime={clock} streaming {runningIds} />
      {:else if busy}<p role="status" class="text-xs text-fg-muted">正在处理工具操作…</p>{/if}
    </div>
  </div>
  <footer>
    {#if !following && messages.length}
      <div class="mb-1 text-center"><button class="ui-btn ui-btn-sm ui-btn-ghost" onclick={() => {
        following = true; viewport.scrollTop = viewport.scrollHeight;
      }}><ArrowDown size={12} />回到最新回复</button></div>
    {/if}
    {#if storageError}<p role="alert" class="pb-2 text-xs text-danger-fg">{storageError} <button class="underline" onclick={() => loaded ? persist() : restore()}>重试</button></p>{/if}
    {#if !starting || configured}
      {#key composerKey}
      <AgentComposer {enabled} onSend={send} placeholder={!configured ? "请先配置模型" : pending ? "请先确认或拒绝待执行操作" : "问小轴，或拖入图片、字幕和文本…"} />
      {/key}
    {/if}
    {#if starting && configured}
      <div class="starters">{#each prompts as item}
        <button disabled={!enabled} onclick={() => send(item.text)}><item.icon size={16} />{item.title}</button>
      {/each}</div>
    {/if}
  </footer>
</div>

<script module lang="ts">
  const formatter = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit" });
  const clock = (date: Date) => formatter.format(date);
</script>

<style>
  .desk {height:100%;min-height:0;display:grid;grid-template-rows:minmax(0,1fr) auto;background:rgb(var(--c-chat-canvas));color:rgb(var(--c-fg))}
  .viewport {overflow:auto;overscroll-behavior:contain;scrollbar-width:thin}
  .transcript, footer {max-width:800px;width:100%;margin-inline:auto;padding-inline:clamp(14px,4vw,34px)}
  .transcript {display:grid;align-content:start;gap:22px;padding-block:24px}
  footer {padding-block:8px 16px}
  .desk.starting {grid-template-rows:auto auto;align-content:start;overflow-y:auto}
  .starting .viewport {overflow:visible}
  .starting .transcript {padding-block:clamp(28px,16vh,150px) 0}
  .starting footer {padding-block:18px 24px}
  h2 {font-weight:660;font-size:clamp(24px,3.4vw,34px);letter-spacing:-.035em;margin:0 0 6px}
  .welcome p {font-size:14px;color:rgb(var(--c-fg-secondary))}
  .starters {display:flex;gap:4px 14px;flex-wrap:wrap;margin-top:10px}
  .starters button {display:flex;align-items:center;gap:6px;padding:6px 4px;border-radius:4px;color:rgb(var(--c-fg-secondary));font-size:12px}
  .starters button:hover:not(:disabled) {background:rgb(var(--c-control-hover));color:rgb(var(--c-fg))}
  .starters button:focus-visible {outline:2px solid rgb(var(--c-accent))}
</style>
