<script lang="ts">
  import { onMount } from "svelte";
  import { ArrowUp, Paperclip, Square } from "lucide-svelte";
  import { TAURI_ENV } from "../web-endpoint";
  import { pageVisibility } from "../page-visibility";
  import { FILE_ACCEPT, loadAttachmentsFromFiles, loadAttachmentsFromPaths, mergeAttachments } from "../agent/attachments";
  import type { MessageAttachment } from "../agent/messages";
  import AgentAttachmentList from "./AgentAttachmentList.svelte";

  const visible = pageVisibility();
  let { enabled, placeholder, onSend, onStop, interrupting = false }: {
    enabled: boolean; placeholder: string;
    onSend: (text: string, attachments: MessageAttachment[], clearDraft: () => void) => void;
    onStop?: () => void;
    interrupting?: boolean;
  } = $props();
  let text = $state("");
  let attachments = $state<MessageAttachment[]>([]);
  let error = $state("");
  let dragging = $state(false);
  let loading = $state(0);
  let picker: HTMLInputElement;
  let canSend = $derived(enabled && !loading && Boolean(text.trim() || attachments.length));

  async function add(load: ReturnType<typeof loadAttachmentsFromFiles>) {
    loading++;
    try {
      const result = await load;
      const merged = mergeAttachments(attachments, result.attachments);
      attachments = merged.attachments;
      error = [...result.errors.map(e => `${e.name}：${e.message}`), ...(merged.skipped ? ["最多添加 8 个附件"] : [])].join("；");
    } catch (e) { error = String(e); }
    finally { loading--; }
  }
  function submit() {
    if (!canSend || !visible()) return;
    // Keep the draft in place until it actually becomes a user message.
    onSend(text.trim(), attachments, () => {
      text = ""; attachments = []; error = "";
    });
  }
  function paste(event: ClipboardEvent) {
    if (!visible() || !enabled) return;
    const files = Array.from(event.clipboardData?.files ?? []);
    if (!files.length) {
      for (const item of Array.from(event.clipboardData?.items ?? [])) {
        if (item.type.startsWith("image/")) { const file = item.getAsFile(); if (file) files.push(file); }
      }
    }
    if (files.length) { event.preventDefault(); void add(loadAttachmentsFromFiles(files)); }
  }
  function drag(event: DragEvent) {
    if (!visible() || !enabled || !event.dataTransfer?.types.includes("Files")) return;
    event.preventDefault();
    dragging = event.type === "dragover";
    if (event.type === "drop" && !TAURI_ENV) void add(loadAttachmentsFromFiles(Array.from(event.dataTransfer.files)));
  }
  onMount(() => {
    if (!TAURI_ENV) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    import("@tauri-apps/api/webview").then(({ getCurrentWebview }) => getCurrentWebview().onDragDropEvent(event => {
      if (!visible() || !enabled || disposed) return;
      dragging = event.payload.type === "enter" || event.payload.type === "over";
      if (event.payload.type === "drop") void add(loadAttachmentsFromPaths(event.payload.paths));
    })).then(off => { if (disposed) off(); else stop = off; }).catch(() => {});
    return () => { disposed = true; stop?.(); };
  });
</script>

<svelte:window onpaste={paste} ondragover={drag} ondrop={drag} ondragleave={() => dragging = false} />
<div class="composer" class:dragging>
  <AgentAttachmentList {attachments} removable={enabled} compact onRemove={i => attachments = attachments.filter((_, n) => i !== n)} />
  <textarea bind:value={text} rows="2" disabled={!enabled && !interrupting} readonly={interrupting} {placeholder} aria-label="给小轴的消息"
    onkeydown={e => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
        e.preventDefault();
        if (!e.repeat) submit();
      }
    }}></textarea>
  {#if error}<p role="alert" class="px-2 text-xs text-danger-fg">{error}</p>{/if}
  <div class="flex flex-wrap items-center justify-between gap-2">
    <input bind:this={picker} type="file" multiple accept={FILE_ACCEPT} hidden disabled={!enabled} onchange={() => {
      const files = Array.from(picker.files ?? []); picker.value = "";
      if (enabled && files.length) void add(loadAttachmentsFromFiles(files));
    }} />
    <button class="ui-btn ui-btn-sm ui-btn-ghost" disabled={!enabled} onclick={() => picker.click()}>
      <Paperclip size={14} /> {dragging ? "松开以添加附件" : loading ? "正在读取…" : "添加附件"}
    </button>
    <div class="ml-auto flex items-center gap-2">
      <span class="shortcut text-[11px] text-fg-muted">Shift + Enter 换行</span>
      {#if onStop}
        <button type="button" class="ui-btn" disabled={interrupting} onclick={onStop}
          aria-label="停止生成" title="停止生成，不撤销已执行的操作">
          <Square size={11} fill="currentColor" aria-hidden="true" />停止
        </button>
      {/if}
      <button type="button" class="ui-btn ui-btn-primary" disabled={!canSend} onclick={submit}
        aria-label={onStop ? "调整方向" : "发送"}>
        <ArrowUp size={15} aria-hidden="true" />{onStop ? "调整方向" : "发送"}
      </button>
    </div>
  </div>
</div>

<style>
  .composer {container-type:inline-size;padding:8px;border:1px solid rgb(var(--c-line-strong));border-radius:12px;background:rgb(var(--c-surface));color:rgb(var(--c-fg))}
  @container (max-width:390px) {
    .shortcut {display:none}
  }
  .composer:focus-within,.dragging {border-color:rgb(var(--c-accent))}
  textarea {display:block;width:100%;min-height:38px;max-height:10rem;resize:vertical;padding:6px 9px;font-size:14px;background:transparent;border:0;box-shadow:none;color:inherit}
  textarea:focus {outline:none;box-shadow:none}
</style>
