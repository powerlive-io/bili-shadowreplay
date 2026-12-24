<script lang="ts">
  import { onMount } from "svelte";
  import { ArrowDown, Clapperboard, ListVideo, PanelRightOpen, Search, Trash2, X } from "lucide-svelte";
  import { registerCommands } from "../lib/stores/commands";
  import { agentChat, type AgentControl } from "../lib/agent/agent";
  import { loadClipPreference, saveClipPreference } from "../lib/agent/clip-style";
  import { loadConversation, saveConversation } from "../lib/agent/conversation-store";
  import { projectActivity, projectTaskResult, type ProjectActivity } from "../lib/agent/project-activity";
  import type { ProjectPreview } from "../lib/agent/stream";
  import { invokeToolByName } from "../lib/agent/tools";
  import type { TaskRow } from "../lib/db";
  import { invoke } from "../lib/invoker";
  import type { LlmConfig } from "../lib/interface";
  import { pageVisibility } from "../lib/page-visibility";
  import { createStateRefresh, watchStateChanges } from "../lib/state-refresh";
  import { llmConnectionArgs, llmConnectionReady } from "../lib/llm";
  import type { ChatMessage, AssistantMessage, ToolMessage, ToolCall, MessageAttachment } from "../lib/agent/messages";
  import AgentComposer from "../lib/components/AgentComposer.svelte";
  import HumanMessage from "../lib/components/HumanMessage.svelte";
  import AIMessage from "../lib/components/AIMessage.svelte";
  import ToolResult from "../lib/components/ToolMessage.svelte";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";
  import AgentSettingsMenu from "../lib/components/AgentSettingsMenu.svelte";

  type Submission = { content: string; attachments?: MessageAttachment[]; clearDraft?: () => void };
  type Interruption = { action: "stop" } | { action: "steer"; input: Submission };
  type Turn = { control?: AgentControl; request?: Interruption };

  let { onNavigateSettings }: { onNavigateSettings?: () => void } = $props();
  let composerKey = $state(0);
  let messages = $state<ChatMessage[]>([]);
  let draft = $state.raw<AssistantMessage | null>(null);
  let runningIds = $state<string[]>([]);
  let active = $state<Turn | null>(null);
  let resolving = $state(false);
  let busy = $derived(!!active || resolving);
  let controlNotice = $state("");
  let controlStatus = $derived(controlNotice || (active?.request?.action === "steer"
    ? "正在结束当前步骤，随后发送新指令…"
    : active?.request ? "正在停止，已执行的操作不会撤销。" : ""));
  let switchingModel = $state(false);
  let loaded = $state(false);
  let restoring = $state(false);
  let storageError = $state("");
  let settings = $state<LlmConfig | null>(null);
  let preference = $state.raw(loadClipPreference());
  let configured = $derived(Boolean(settings?.model.trim() && llmConnectionReady(settings)));
  let starting = $derived(loaded && !messages.length);
  let viewport: HTMLDivElement;
  let transcript: HTMLDivElement;
  let following = $state(true);
  let disposed = false;
  const visible = pageVisibility();
  let activity = $state.raw<ProjectActivity | null>(null);
  let followingEdit = false;
  let editorProgress = $derived(draft?.toolCalls.find(c =>
    c.id === activity?.callId || (activity?.taskId && c.name === "get_task" && c.args.id === activity.taskId)
  )?.progress);
  let editorOpen = $state(false);
  let dismissed = false;
  let results = $derived(new Map(messages.filter((m): m is ToolMessage => m.kind === "tool").map(m => [m.toolCallId, m])));
  let pending = $derived(messages.some(m => m.kind === "assistant" && m.toolCalls.some(c => !c.executed && !results.has(c.id))));
  let enabled = $derived(loaded && configured && !resolving && !active?.request && !pending && !switchingModel);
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
    activity = null;
    controlNotice = "";
    messages = []; composerKey++; following = true; void persist();
  }

  function followProject(call: ToolCall, running: boolean, preview?: ProjectPreview) {
    if (call.name === "delete_project" && call.executed && !running && !call.error && call.args.id === activity?.projectId) {
      activity = null;
      return;
    }
    const next = projectActivity(call, running, preview, followingEdit ? activity : null);
    if (!next) return;
    followingEdit = true;
    activity = next;
    if (!dismissed) editorOpen = true;
  }

  // Longer cuts return a task ID first. Never switch an editor back to an
  // older task if another edit takes over while its snapshot is in flight.
  $effect(() => {
    const pending = activity;
    if (!pending?.taskId || pending.phase !== "running" || editorProgress || !editorOpen || !visible()) return;
    const refresh = createStateRefresh(async () => {
      const rows = await invoke<TaskRow[]>("get_tasks");
      const task = rows.find(row => row.id === pending.taskId);
      if (task && activity === pending && !disposed) {
        const result = projectTaskResult(pending, task);
        if (result) activity = result;
      }
    });
    return watchStateChanges(refresh, ["tasks-changed"]);
  });

  function closeEditor() {
    editorOpen = false;
    dismissed = true;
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

  // The request and the server's control handle can arrive in either order.
  // An acknowledgement never starts a second run: only the final frame can.
  function interrupt(request: Interruption) {
    if (!active || active.request) return;
    controlNotice = "";
    active.request = request;
    void dispatchControl(active);
  }

  async function dispatchControl(turn: Turn) {
    if (!turn.control || !turn.request) return;
    const action = disposed ? "stop" : turn.request.action;
    try {
      if (await turn.control(action)) return;
      if (active === turn && !disposed) controlNotice = "本轮回复已结束，正在接收结果…";
    } catch {
      if (active !== turn || disposed) return;
      turn.request = undefined;
      controlNotice = action === "stop" ? "未能停止生成，请重试。" : "未能调整方向，请重试。";
    }
  }

  // Deltas are transient. Batch DOM work to a paint and only persist the server's final response.
  async function respond() {
    active = {};
    const turn = active;
    controlNotice = "";
    dismissed = false;
    const timestamp = new Date().toISOString();
    const calls = new Map<string, ToolCall>();
    const running = new Set<string>();
    let response: AssistantMessage | undefined;
    let content = "", paint = 0;
    draft = { kind: "assistant", timestamp, content, toolCalls: [] };
    function publish() {
      paint = 0;
      if (disposed || active !== turn) return;
      draft = { kind: "assistant", timestamp, content, toolCalls: [...calls.values()] };
      runningIds = [...running];
    }
    try {
      response = await agentChat(messages, event => {
        if (disposed || active !== turn) return;
        if (event.type === "text") content += event.delta;
        else if (event.type === "nextTurn") content = "";
        else if (event.type === "tool") {
          calls.set(event.call.id, event.progress ? { ...event.call, progress: event.progress } : event.call);
          if (event.running) running.add(event.call.id); else running.delete(event.call.id);
          // A heartbeat is not a new edit. Do not reopen a dismissed panel or
          // let an older job take focus away from a more recent operation.
          if (!event.progress) followProject(event.call, event.running, event.preview);
        }
        if (!paint) paint = requestAnimationFrame(publish);
      }, preference, control => {
        if (active !== turn || turn.control) return;
        turn.control = control;
        void dispatchControl(turn);
      });
      if (!disposed) {
        // The desktop command may finish before the last channel frame.
        for (const call of response.toolCalls) {
          if (!calls.has(call.id) || running.has(call.id)) followProject(call, false);
        }
        messages = [...messages, response];
      }
    } catch (e) {
      if (!disposed) messages = [...messages, {
        kind: "assistant", isError: true, timestamp, content: `未能完成回复：${String(e)}`,
        // An interrupted draft must never surface a new actionable confirmation.
        toolCalls: [...calls.values()]
          .filter(c => c.executed && (!running.has(c.id) || c.writeReceipt?.task_id))
          .map(({ progress, ...call }) => call),
      }];
    } finally {
      cancelAnimationFrame(paint);
      if (activity?.phase === "running" && !activity.taskId) {
        const submitted = calls.get(activity.callId);
        const taskId = submitted?.writeReceipt?.task_id;
        activity = typeof taskId === "string" ? { ...activity, taskId } : { ...activity, phase: "interrupted" };
      }
      active = null; draft = null; runningIds = []; controlNotice = "";
      if (!disposed) void persist();
    }

    if (disposed || turn.request?.action !== "steer") return;
    if (response?.interrupted === "steer" && !response.isError && enabled) {
      send(turn.request.input, true);
    } else {
      controlNotice = "新指令尚未发送，已保留在输入框。";
    }
  }

  function submit(content: string, attachments: MessageAttachment[], clearDraft: () => void) {
    if (!enabled || disposed) return;
    const input = { content, attachments, clearDraft };
    if (active) interrupt({ action: "steer", input });
    else send(input);
  }

  function send({ content, attachments = [], clearDraft }: Submission, steering = false) {
    if (busy || !enabled || disposed || (!content.trim() && !attachments.length)) return;
    clearDraft?.();
    if (!steering) followingEdit = false;
    following = true;
    messages = [...messages, { kind: "human", content, attachments, timestamp: new Date().toISOString() }];
    void persist();
    void respond();
  }

  async function resolveCall(call: ToolCall, resolution: ToolMessage["resolution"]) {
    if (disposed || !loaded || busy || switchingModel || call.executed || !call.id || results.has(call.id)) return;
    if (resolution === "offline" && call.name !== "transcribe_project_materials") return;
    resolving = true; following = true;
    const result: ToolMessage = { kind: "tool", name: call.name, toolCallId: call.id,
      timestamp: new Date().toISOString(), resolution,
      status: resolution === "rejected" ? "error" : "success", content: "" };
    // Keep the server's pending call intact. Only this button can select the
    // fixed local operation; never take a replacement tool or args from history.
    const offline = resolution === "offline" ? {
      offline_only: true, cloud_declined: true, tool: "prepare_rough_subtitles", args: { id: call.args.id },
    } : null;
    try {
      if (resolution === "rejected") {
        result.content = JSON.stringify({ rejected: true, tool: call.name, args: call.args });
      } else if (offline) {
        const value = await invokeToolByName(offline.tool, offline.args);
        result.content = JSON.stringify({ ...offline, result: value });
        if (value && typeof value === "object") {
          followProject({ id: call.id, name: offline.tool, args: offline.args,
            executed: true, writeReceipt: value as Record<string, unknown> }, false);
        }
      } else if (resolution === "confirmed") {
        const value = await invokeToolByName(call.name, call.args);
        result.content = typeof value === "string" ? value : JSON.stringify(value) ?? "";
        if (call.name === "generate_materials" && value && typeof value === "object") {
          const job = value as { task_id?: string; result?: { project_id?: number } };
          followProject({ ...call, executed: true, writeReceipt: {
            task_id: job.task_id, project_id: job.result?.project_id,
          } }, false);
        }
      }
    } catch (e) {
      result.status = "error";
      result.content = JSON.stringify({ error: true, message: String(e), ...(offline ?? { tool: call.name, args: call.args }) });
    } finally { resolving = false; }
    messages = [...messages, result]; void persist();
    if (!disposed && !pending && configured) void respond();
  }
  onMount(() => {
    void restore(); void loadSettings();
    window.addEventListener("llm-config-updated", loadSettings);
    const unregister = registerCommands([{ id: "ai:clear", group: "action", title: "清空助手对话",
      detail: "助手", icon: Trash2, keywords: ["clear conversation"], page: "助手",
      available: () => canClear, run: clear }]);
    const resize = new ResizeObserver(() => { if (following) viewport.scrollTop = viewport.scrollHeight; });
    resize.observe(transcript);
    return () => {
      disposed = true;
      interrupt({ action: "stop" });
      resize.disconnect(); unregister(); window.removeEventListener("llm-config-updated", loadSettings);
    };
  });
</script>

<PageTitlebar title="助手">
  {#if activity && !editorOpen}
    <button class="ui-btn ui-btn-sm ui-btn-ghost" onclick={() => { dismissed = false; editorOpen = true; }}>
      <PanelRightOpen size={15} />切片编辑器
    </button>
  {/if}
  <AgentSettingsMenu {settings} busy={busy || switchingModel || pending} {canClear}
    {preference} onStyleChange={value => { saveClipPreference(value); preference = value; }}
    onModelChange={changeModel} onClear={clear} onConfigure={onNavigateSettings} />
</PageTitlebar>

<div class="workspace">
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
            <p class="mt-2 text-xs text-fg-muted">可以直接调整已有切片，按需用本地识别补字幕。字幕和画面可发给所选模型；云端转写、整场转写和录播总结会先请你确认。</p>
          {/if}
          {#if !configured}<button class="ui-btn ui-btn-primary mt-4" onclick={onNavigateSettings}>配置模型</button>{/if}
        </div>
      {/if}
      {#each messages as message}
        {#if message.kind === "human"}<HumanMessage {message} formatTime={clock} />
        {:else if message.kind === "tool"}<ToolResult {message} />
        {:else}
          <AIMessage {message} formatTime={clock} getToolCallState={id => results.get(id)?.resolution ?? "none"}
            confirmationDisabled={busy || switchingModel || !loaded}
            onToolCallConfirm={c => resolveCall(c, "confirmed")} onToolCallReject={c => resolveCall(c, "rejected")}
            onOfflineSubtitles={c => resolveCall(c, "offline")} />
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
      {#if controlStatus}<p role="status" class="pb-2 text-xs text-fg-secondary">{controlStatus}</p>{/if}
      {#key composerKey}
      <AgentComposer {enabled} onSend={submit} onStop={active ? () => interrupt({ action: "stop" }) : undefined}
        interrupting={!!active?.request}
        placeholder={!configured ? "请先配置模型" : pending ? "请先确认或拒绝待执行操作"
          : active ? "补充或修改要求，按 Enter 调整方向…" : "问小轴，或拖入图片、字幕和文本…"} />
      {/key}
    {/if}
    {#if starting && configured}
      <div class="starters">{#each prompts as item}
        <button disabled={!enabled} onclick={() => send({ content: item.text })}><item.icon size={16} />{item.title}</button>
      {/each}</div>
    {/if}
  </footer>
</div>
{#if activity && editorOpen && visible()}
  <aside class="dark bg-surface text-fg" aria-label="切片编辑器">
    {#await import("../lib/components/AgentProjectPanel.svelte")}
      <p role="status" class="p-4 text-xs text-fg-muted">正在打开切片编辑器…</p>
    {:then { default: AgentProjectPanel }}
      {#key activity.projectId}
        <AgentProjectPanel {activity} progress={editorProgress} onClose={closeEditor} />
      {/key}
    {:catch}
      <div class="flex items-center justify-between p-3 text-xs" role="alert">
        无法加载切片编辑器，请关闭后重试。
        <button class="ui-btn ui-btn-icon ui-btn-ghost" onclick={closeEditor} aria-label="关闭切片编辑器"><X size={16} /></button>
      </div>
    {/await}
  </aside>
{/if}
</div>

<script module lang="ts">
  const formatter = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit" });
  const clock = (date: Date) => formatter.format(date);
</script>

<style>
  .workspace {display:flex;height:100%;min-height:0;container-type:inline-size}
  .desk {flex:1;min-width:0;min-height:0;display:grid;grid-template-columns:minmax(0,1fr);grid-template-rows:minmax(0,1fr) auto;background:rgb(var(--c-chat-canvas));color:rgb(var(--c-fg))}
  aside {display:flex;flex-direction:column;width:58%;min-width:0;min-height:0;overflow:hidden}
  .desk:has(+ aside) :is(.transcript, footer) {padding-inline:16px}
  @container (max-width:760px) {
    .desk:has(+ aside) {display:none}
    aside {width:100%}
  }
  .viewport {overflow:auto;overscroll-behavior:contain;scrollbar-width:thin}
  .transcript, footer {max-width:800px;width:100%;margin-inline:auto;padding-inline:clamp(14px,4vw,34px)}
  .transcript {display:grid;grid-template-columns:minmax(0,1fr);align-content:start;gap:22px;padding-block:24px}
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
