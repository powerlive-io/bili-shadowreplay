<script lang="ts">
  import {
    AlertCircle,
    CheckCircle2,
    ChevronDown,
    CircleUserRound,
    Clapperboard,
    ExternalLink,
    FilePlus2,
    FileVideo,
    Film,
    Image as Picture,
    ListChecks,
    ListPlus,
    Loader2,
    Megaphone,
    Pen,
    SlidersHorizontal,
    Sparkles,
    Upload,
    X,
  } from "lucide-svelte";
  import { tick, untrack } from "svelte";
  import { mountToViewport } from "../../actions/mountToViewport";
  import { pageVisibility } from "../../page-visibility";
  import BilibiliIcon from "../BilibiliIcon.svelte";
  import { trapFocus } from "../../focus-trap";
  import { get_static_url, invoke } from "../../invoker";
  import {
    generateEventId,
    type OverlayImage,
    type ProjectItem,
    type UploadItem,
  } from "../../interface";
  import { defaultRenderSettings, frameRateQuery, parseTimeline } from "../../project-timeline";
  import { activeTasks, announceTask, openTaskCenter, settleTask } from "../../stores/tasks";
  import {
    createUploadStatusLabel,
    isUploadActive,
    isUploadEditable,
    parseProfile,
    projectSubtitleAss,
    saveRoomTemplate,
    sourceDescription,
    sourceLabels,
    targetBlocker,
  } from "../../uploads";
  import type { AccountOption } from "../../account-options";
  import type { CoverProject } from "../../cover-elements";
  import CoverEditor from "../cover/CoverEditor.svelte";
  import { stickerRefUrl } from "../cover/custom-stickers";
  import { renderOverlayImages, StickerLoadError } from "../project/overlay-render";
  import TypeSelect from "../TypeSelect.svelte";
  import TagInput from "../TagInput.svelte";
  import RenderSettingsFields from "../RenderSettingsFields.svelte";
  import UploadDestination from "./UploadDestination.svelte";

  interface Props {
    upload: UploadItem;
    accounts: AccountOption[];
    /** Reload `upload` from the backend. */
    onChanged: () => Promise<void>;
    onClose: () => void;
  }

  let { upload, accounts, onChanged, onClose }: Props = $props();
  const pageVisible = pageVisibility();

  // An id of zero is a source preview, never a persisted draft.
  let base = $state.raw(untrack(() => upload));
  let profile = $state(untrack(() => parseProfile(base.profile)));
  let fallbackTid: number | undefined = $state();
  let uid = $state(untrack(() => base.uid));
  let danmu = $state(untrack(() => base.danmu));
  let renderSettings = $state(untrack(() => ({ ...(base.render_settings ?? defaultRenderSettings()) })));
  type Covers = { cover: string; project: CoverProject };
  let covers: Covers | null = $state.raw(null);
  let saving = $state(false);
  let confirmClose = $state(false);
  let saveError = $state("");
  let posting = $state(false);
  let generatingCover = $state(false);
  let editorProject: CoverProject | null = $state.raw(null);
  let openingCover = $state(false);
  let showCoverEditor = $state(false);
  let coverUrl = $state("");
  let coverFailed = $state(false);
  let videoUrl = $state("");
  let titleInput: HTMLInputElement | undefined = $state();
  let closeButton: HTMLButtonElement | undefined = $state();

  let editable = $derived(isUploadEditable(upload));
  let busy = $derived(saving || posting || openingCover);
  let originalProfile = $derived(parseProfile(base.profile));
  let originalSettings = $derived(base.render_settings ?? defaultRenderSettings());
  let settingsChanged = $derived(JSON.stringify(renderSettings) !== JSON.stringify(originalSettings));
  let dirty = $derived(uid !== base.uid || JSON.stringify(profile) !== JSON.stringify(originalProfile)
    || danmu !== base.danmu || settingsChanged || covers !== null);
  // Turning it off stays possible even when there is nothing to burn.
  let canToggleDanmu = $derived(
    editable && !busy && (upload.danmu_available || danmu),
  );
  let active = $derived(isUploadActive(upload));
  let uploadStatusLabel = $derived(createUploadStatusLabel($activeTasks));
  let append = $derived(profile.target?.kind === "append");
  let seasonReady = $state(false);
  let destination = $derived.by(() => {
    const target = profile.target;
    if (target?.kind === "append" && target.archive) return `追加至「${target.archive.title}」`;
    if (target?.kind === "season" && target.season && target.section) {
      return `加入「${target.season.title}」 / ${target.section.title || "默认分组"}`;
    }
    return "";
  });
  let blocker = $derived(
    upload.source_state === "missing"
      ? "来源已不存在"
      : !profile.title.trim()
        ? "请填写标题"
        : !uid
          ? "请选择投稿账号"
          : targetBlocker(profile.target) ||
            (profile.target?.kind === "season" && !seasonReady ? "请确认合集和分组" : ""),
  );
  let SourceIcon = $derived(
    upload.source === "material" ? Film : upload.source === "project" ? Clapperboard : FileVideo,
  );
  let description = $derived(sourceDescription({
    ...upload, danmu,
    source_state: upload.source === "material" && upload.source_state !== "missing"
      ? (danmu && upload.danmu_available ? "render" : "material") : upload.source_state,
  }));

  $effect(() => {
    const cover = covers?.cover ?? base.display_cover;
    coverFailed = false;
    if (!cover || cover.startsWith("data:image/jpeg;base64,")) {
      coverUrl = cover || "";
      return;
    }
    let current = true;
    void get_static_url("output", cover).then((url) => { if (current) coverUrl = url; });
    return () => { current = false; };
  });

  $effect(() => {
    const video = upload.video;
    if (!video) {
      videoUrl = "";
      return;
    }
    void get_static_url(video.base, video.path).then((url) => (videoUrl = url));
  });

  // Refresh clean editors, never replace an uncommitted edit (including a cover).
  $effect(() => {
    const remote = upload;
    untrack(() => {
      if (remote.id && !dirty && !busy && !showCoverEditor && !generatingCover) adopt(remote);
    });
  });

  function adopt(item: UploadItem) {
    base = item;
    uid = item.uid;
    profile = parseProfile(item.profile);
    danmu = item.danmu;
    renderSettings = { ...(item.render_settings ?? defaultRenderSettings()) };
    covers = null;
  }

  function draftSource() {
    return { source: base.source, sourceId: base.source_id, file: base.file };
  }

  async function persist() {
    const snapshot = $state.snapshot(profile);
    snapshot.tid = fallbackTid ?? snapshot.tid;
    const stored = await invoke<UploadItem>("save_upload_draft", { edit: {
      id: base.id, source: base.id ? null : draftSource(), expectedAt: base.updated_at,
      uid, profile: snapshot,
      danmu: danmu !== base.danmu ? { base: base.danmu, value: danmu } : null,
      renderSettings: settingsChanged ? { base: originalSettings, value: $state.snapshot(renderSettings) } : null,
      coverProject: covers?.project ?? null,
      covers: !covers && !base.id && base.display_cover?.startsWith("data:image/jpeg;base64,")
        ? { cover: base.display_cover } : null,
    } });
    adopt(stored);
    try {
      saveRoomTemplate(stored.room_id, snapshot);
    } catch (error) {
      console.warn("草稿已保存，但无法缓存房间投稿模板：", error);
    }
    return stored.id;
  }

  function setTags(tags: string[]) {
    profile.tag = tags.join(",");
  }

  function changeAccount(next: string) {
    if (uid === next) return;
    uid = next;
    if (profile.target) profile.target = { kind: profile.target.kind };
  }

  async function saveDraft() {
    if (!editable || busy || generatingCover) return;
    saving = true;
    confirmClose = false;
    saveError = "";
    try {
      await persist();
      onClose();
      void onChanged().catch(console.error);
    } catch (error) {
      saveError = String(error).replace(/^.*?Failed to invoke save_upload_draft:\s*(?:Error:\s*)?/s, "");
    } finally {
      saving = false;
    }
  }

  async function saveCover(images: Covers) {
    covers = images;
  }

  async function openCover() {
    if (busy || generatingCover) return;
    openingCover = true;
    try {
      editorProject = covers?.project ?? null;
      if (!editorProject && base.cover_project) {
        const response = await fetch(await get_static_url("output", base.cover_project));
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        editorProject = await response.json();
        if (editorProject?.version !== 1) throw new Error("不支持的封面工程版本");
      }
      showCoverEditor = true;
    } catch (error) {
      alert(`无法打开封面工程：${error}`);
    } finally {
      openingCover = false;
    }
  }

  /** AI 挑一帧画面并排上标题，生成即替换当前封面；不满意可再手动编辑。 */
  async function generateCover() {
    const title = profile.title.trim();
    if (!editable || busy || generatingCover || !title) return;
    generatingCover = true;
    try {
      const design = await invoke<Covers & { warning: string | null }>("design_upload_cover", {
        id: base.id, source: base.id ? null : draftSource(), profile: $state.snapshot(profile),
      });
      covers = design;
      if (design.warning) {
        alert(`已用默认画面生成封面：${design.warning}`);
      }
    } catch (error) {
      alert("生成封面失败：" + (error instanceof Error ? error.message : error));
    } finally {
      generatingCover = false;
    }
  }

  async function post() {
    // Not while a cover generation runs: it saves its cover after the
    // upload is claimed, which is refused, so the old cover would publish.
    if (!editable || blocker || busy || generatingCover)
      return;
    posting = true;
    const eventId = generateEventId();
    try {
      const id = await persist();
      // A project's video is rendered when posting, with its subtitles and
      // its texts and stickers as its editor draws them.
      let subtitleAss: string | null = null;
      let overlays: OverlayImage[] | null = null;
      if (upload.source === "project") {
        const project = await invoke<ProjectItem>("get_project", { id: upload.source_id });
        const timeline = parseTimeline(project.timeline);
        // Its subtitles on the frames the render has, as its editor puts them.
        const fps = timeline.clips.length
          ? await invoke<number>("get_project_frame_rate", frameRateQuery(timeline))
          : 0;
        subtitleAss = projectSubtitleAss(project, fps);
        try {
          overlays = await renderOverlayImages(timeline, stickerRefUrl);
        } catch (error) {
          throw error instanceof StickerLoadError
            ? new Error("切片中有贴纸没有加载出来，请在切片编辑窗口中删除后再投稿")
            : error;
        }
      }
      announceTask({
        id: eventId,
        task_type: "upload",
        metadata: JSON.stringify({ upload_id: id, title: profile.title }),
      });
      await invoke("post_upload", { eventId, id, subtitleAss, overlays });
      openTaskCenter(eventId);
      onClose();
      void onChanged().catch(console.error);
    } catch (error) {
      alert("投稿失败：" + (error instanceof Error ? error.message : error));
    } finally {
      posting = false;
      settleTask(eventId);
    }
  }

  function close() {
    if (busy || generatingCover) return;
    if (dirty) confirmClose = true;
    else onClose();
  }

  async function continueEditing() {
    confirmClose = false;
    await tick();
    closeButton?.focus();
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (pageVisible() && event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !showCoverEditor) {
      event.preventDefault();
      if (confirmClose) void continueEditing();
      else {
        // Commit the tag input's pending text before checking for edits.
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        close();
      }
    }
  }}
/>

<!-- Above full-window editors such as the clip editor (z-1000). -->
<div use:mountToViewport hidden={!pageVisible()} inert={!pageVisible()}>
<div class="ui-modal-backdrop z-[1100] p-2 sm:px-5 sm:py-3">
  <div
    use:trapFocus={{ active: pageVisible(), initial: () => (editable ? titleInput : closeButton) }}
    class="ui-modal upload-sheet"
    role="dialog"
    aria-modal="true"
    aria-labelledby="upload-editor-title"
  >
    <div class="sheet-head" inert={confirmClose}>
      <h3 id="upload-editor-title">
        <BilibiliIcon class="h-6 w-6 text-accent-fg" />
        {editable ? "视频投稿" : "投稿详情"}
      </h3>
      {#if editable && dirty}<span class="draft-marker" title="未保存"><span>未保存</span></span>{/if}
      <label class="account-block">
        <CircleUserRound size={15} />
        <select aria-label="投稿账号" value={uid} onchange={(event) => changeAccount(event.currentTarget.value)}
          title={accounts.find((account) => account.uid === uid)?.name || "投稿账号"}
          disabled={!editable || busy || accounts.length === 0} class="ui-input">
          <option value="">{accounts.length ? "选择投稿账号" : "未登录"}</option>
          {#each accounts as account (account.uid)}
            <option value={account.uid}>{account.name}</option>
          {/each}
          {#if uid && !accounts.some(account => account.uid === uid)}
            <option value={uid}>{uid}</option>
          {/if}
        </select>
      </label>
      <button
        type="button"
        class="ui-btn ui-btn-icon ui-btn-ghost"
        aria-label="关闭"
        disabled={busy || generatingCover}
        bind:this={closeButton}
        onclick={close}
      >
        <X class="h-4 w-4" />
      </button>
    </div>

    <div class="min-h-0 overflow-y-auto custom-scrollbar-light" inert={confirmClose}>
      {#if upload.status === "posted"}
        <div class="flex items-center gap-2.5 rounded-[10px] border border-success/40 bg-success-soft px-3.5 py-2.5 text-[12px] text-success-fg">
          <CheckCircle2 class="h-4 w-4 shrink-0" />
          <span class="min-w-0 flex-1">{append ? "已追加分 P" : "已投稿"}，B 站稿件审核通过后即可观看。</span>
          <a
            href={`https://www.bilibili.com/video/${upload.bvid}`}
            target="_blank"
            rel="noopener noreferrer"
            class="inline-flex items-center gap-1 font-medium hover:underline"
          >
            {upload.bvid}
            <ExternalLink class="h-3 w-3" />
          </a>
        </div>
        {#if upload.message}
          <p class="bg-warning-soft px-3.5 py-2 text-xs text-warning-fg">{upload.message}</p>
        {/if}
      {:else if active}
        <div class="flex items-center gap-2.5 rounded-[10px] border border-accent/40 bg-accent-soft px-3.5 py-2.5 text-[12px] text-accent-fg">
          <Loader2 class="h-4 w-4 shrink-0 animate-spin" />
          <span class="min-w-0 flex-1">
            {uploadStatusLabel(upload)}。关闭此窗口不会中断投稿。
          </span>
          <button type="button" class="ui-btn ui-btn-sm" onclick={() => openTaskCenter()}>
            <ListChecks class="h-3.5 w-3.5" />
            查看进度
          </button>
        </div>
      {:else if upload.status === "unconfirmed"}
        <div class="flex items-start gap-2.5 rounded-[10px] border border-warning/40 bg-warning-soft px-3.5 py-2.5 text-[12px] text-warning-fg">
          <AlertCircle class="mt-px h-4 w-4 shrink-0" />
          <span class="min-w-0 flex-1">投稿结果待确认，B 站可能已收到稿件。请先到创作中心核实，切勿重复投稿。</span>
        </div>
      {:else if upload.status === "failed" && upload.message}
        <div class="flex items-start gap-2.5 rounded-[10px] border border-danger/40 bg-danger-soft px-3.5 py-2.5 text-[12px] text-danger-fg">
          <AlertCircle class="mt-px h-4 w-4 shrink-0" />
          <span class="min-w-0 flex-1 break-words">上次投稿失败：{upload.message}</span>
        </div>
      {/if}

      <div class="sheet-columns">
        <aside class="media-column" aria-label="视频来源与封面">
          <section>
            <h4 class="field-label">{append ? "分 P 预览" : "视频封面"}</h4>
            <div class="cover-frame">
              {#if coverUrl && !coverFailed}
                <img src={coverUrl} alt="视频封面" onerror={() => (coverFailed = true)} />
              {:else}
                <div class="empty-frame">
                  <Picture size={28} strokeWidth={1.3} />
                  <span>{append ? "暂无预览" : "尚未设置封面"}</span>
                </div>
              {/if}
            </div>
            {#if append}
              <p class="ui-hint mt-2">新分 P 排在末尾，原封面和稿件信息不变。</p>
            {:else if editable}
              <div class="cover-tools">
                <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost"
                  disabled={busy || generatingCover} onclick={openCover}>
                  <Pen size={13} /> 编辑封面
                </button>
                <button type="button" class="ui-btn ui-btn-sm ui-btn-ghost"
                  disabled={busy || generatingCover || !profile.title.trim()}
                  title={profile.title.trim() ? "AI 挑选画面并排上标题" : "先填写标题再生成封面"}
                  onclick={generateCover}>
                  {#if generatingCover}
                    <Loader2 class="h-3 w-3 animate-spin" />
                  {:else}
                    <Sparkles class="h-3 w-3" />
                  {/if}
                  {generatingCover ? "生成中…" : "AI 生成封面"}
                </button>
              </div>
              {#if upload.danmu_embedded}
                <p class="ui-hint mt-1">想用无弹幕封面？在录播预览中保存截图，再到「编辑封面 → 上传图片」选用。</p>
              {/if}
            {/if}
          </section>

          <section class="source-block">
            <h4 class="field-label"><SourceIcon size={15} />{sourceLabels[upload.source]}来源</h4>
            <p class="break-words text-sm font-semibold" title={upload.source_title}>
              {upload.source_title || "已删除"}
            </p>
            {#if upload.source === "file" && upload.file !== upload.source_title}
              <p class="break-all font-mono text-[11px] text-fg-muted">{upload.file}</p>
            {/if}
            <p class="text-[11px] leading-relaxed {upload.source_state === 'missing' ? 'text-danger-fg' : 'text-fg-muted'}">
              {description}
            </p>
              {#if upload.source !== "file" && upload.source_state !== "missing" && !upload.danmu_embedded}
                <label
                  class="flex items-start justify-between gap-3 border-t border-line pt-2.5 {canToggleDanmu
                    ? 'cursor-pointer'
                    : ''}"
                >
                  <span class="min-w-0">
                    <span class="block text-[12px] font-medium text-fg">压制弹幕</span>
                    <span class="ui-hint block">
                      {!upload.danmu_available
                        ? upload.source === "project"
                          ? "切片使用的素材都没有保存弹幕"
                          : "这个素材没有保存弹幕"
                        : upload.source === "project"
                          ? "与切片导出设置中的弹幕选项同步"
                          : "开启后投稿压制了弹幕的视频"}
                    </span>
                  </span>
                  <span class="ui-switch mt-0.5">
                    <input
                      type="checkbox"
                      bind:checked={danmu}
                      disabled={!canToggleDanmu}
                    />
                    <span></span>
                  </span>
                </label>
              {/if}
          </section>
          {#if (upload.source === "project" || (upload.source === "material" && danmu && upload.danmu_available)) && upload.source_state !== "missing"}
            <details class="media-options">
              <summary><SlidersHorizontal size={14} />压制设置 <ChevronDown class="disclosure-arrow" size={14} /></summary>
              <div class="mt-3 space-y-2">
                <RenderSettingsFields
                  bind:value={renderSettings}
                  disabled={!editable || busy}
                  layout="rows"
                />
                <p class="ui-hint">{upload.source === "project" ? "与此切片的导出设置同步。" : "投稿压制弹幕时使用这些设置。"}</p>
              </div>
            </details>
          {/if}
        </aside>

        <fieldset
          class="copy-column"
          disabled={!editable || busy}
        >
          {#if editable}
            <div class="ui-tabs mode-switch" role="radiogroup" aria-label="投稿方式">
              <label>
                <input class="sr-only" type="radio" name="destination" checked={!append} onchange={() => profile.target = undefined} />
                <span class="ui-tab" class:active={!append}><FilePlus2 size={16} />新稿件</span>
              </label>
              <label>
                <input class="sr-only" type="radio" name="destination" checked={append} onchange={() => profile.target = { kind: "append" }} />
                <span class="ui-tab" class:active={append}><ListPlus size={17} />追加分 P</span>
              </label>
            </div>
          {/if}
          <label class="title-field">
            <span class="field-label">{append ? "分 P 标题" : "视频标题"} <span class="char-count" aria-hidden="true">{profile.title.length} / 80</span></span>
            <input
              type="text"
              bind:this={titleInput}
              bind:value={profile.title}
              placeholder={append ? "输入新分 P 的标题" : "输入视频标题"}
              maxlength="80"
              class="headline-input"
            />
          </label>
          {#if !append}
            <div class="form-row">
              <span class="field-label">视频分区</span>
              <div class="min-w-0">
                <TypeSelect bind:value={profile.tid} bind:fallback={fallbackTid} disabled={!editable || busy} />
              </div>
            </div>
            <label class="form-row">
              <span class="field-label">视频简介</span>
              <textarea bind:value={profile.desc} placeholder="介绍这段视频…" rows="3" class="ui-input block w-full resize-y"></textarea>
            </label>
            <div class="form-row">
              <span class="field-label">标签</span>
              <div class="min-w-0">
                <TagInput
                  value={[...new Set(profile.tag.split(",").map((tag) => tag.trim()).filter(Boolean))]}
                  onChange={setTags}
                  hint=""
                  disabled={!editable || busy}
                />
              </div>
            </div>
          {/if}
          {#key uid}
            <UploadDestination {uid} {editable} bind:target={profile.target} bind:seasonReady />
          {/key}
          {#if !append}
            <details class="dynamic-options" open={!!base.id && !!originalProfile.dynamic}>
              <summary><Megaphone size={15} />投稿动态<ChevronDown class="disclosure-arrow" size={15} /></summary>
              <textarea aria-label="投稿动态" bind:value={profile.dynamic} placeholder="输入动态内容" rows="2" class="ui-input mt-2 w-full resize-y"></textarea>
            </details>
          {/if}
        </fieldset>
      </div>
    </div>

    {#if confirmClose}
      <div class="decision-bar" role="alertdialog" aria-modal="true" aria-labelledby="draft-close-title" aria-describedby="draft-close-detail" use:trapFocus>
        <div>
          <h4 id="draft-close-title">保存为草稿再离开？</h4>
          <p id="draft-close-detail">不保存，本次修改将丢失。</p>
        </div>
        <div class="decision-actions">
          <button type="button" class="ui-btn ui-btn-ghost" onclick={continueEditing}>继续编辑</button>
          <button type="button" class="ui-btn" onclick={onClose}>不保存</button>
          <button type="button" class="ui-btn ui-btn-primary" disabled={!editable} onclick={saveDraft}>保存草稿</button>
        </div>
      </div>
    {:else if editable}
      {#if saveError}<p role="alert" class="save-error"><AlertCircle size={15} />草稿未保存：{saveError}</p>{/if}
      <div class="publish-bar">
        <p class="min-w-0 truncate text-xs text-fg-muted" title={blocker || destination} role="status">
          {accounts.length === 0 ? "可先存草稿，投稿前请在「账号」页登录。" : blocker || destination}
        </p>
        <div class="publish-actions">
          <button type="button" class="ui-btn" disabled={busy || generatingCover} onclick={saveDraft}>{saving ? "保存中…" : "保存草稿"}</button>
          <button
            type="button"
            class="ui-btn ui-btn-primary"
            disabled={Boolean(blocker) || busy || generatingCover}
            title={blocker || undefined}
            onclick={post}
          >
            {#if posting}
              <Loader2 class="h-3.5 w-3.5 animate-spin" />
            {:else if append}
              <ListPlus size={16} />
            {:else}
              <Upload class="h-3.5 w-3.5" />
            {/if}
            {append ? "追加分 P" : upload.status === "failed" ? "重新投稿" : "投稿"}
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>

{#if showCoverEditor}
  <CoverEditor
    bind:show={showCoverEditor}
    project={editorProject}
    video={videoUrl ? { file: videoUrl } : null}
    image={coverUrl}
    title={profile.title}
    onSave={saveCover}
  />
{/if}
</div>

<style>
  .upload-sheet {
    width: min(884px, 100%);
    max-height: min(100%, 820px);
  }
  .sheet-head, .publish-bar, .decision-bar {
    display: flex;
    flex: none;
    align-items: center;
    gap: 12px;
    padding: 10px 20px;
  }
  .sheet-head { border-bottom: 1px solid rgb(var(--c-line)); }
  .sheet-head h3, .field-label, summary {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .sheet-head h3 { flex: none; font-size: 16px; font-weight: 650; }
  .draft-marker, .char-count, .decision-bar p {
    font-size: 12px;
    color: rgb(var(--c-fg-muted));
  }
  .draft-marker { flex: none; }
  .sheet-columns { display: grid; grid-template-columns: minmax(0, 36%) minmax(0, 1fr); }
  .media-column, .copy-column { min-width: 0; padding: 18px 20px; }
  .media-column { background: rgb(var(--c-canvas)); border-right: 1px solid rgb(var(--c-line)); }
  .copy-column { display: grid; grid-template-columns: minmax(0, 1fr); align-content: start; gap: 14px; }
  .mode-switch { display: grid; grid-template-columns: 1fr 1fr; }
  .mode-switch .ui-tab { width: 100%; height: 32px; cursor: pointer; font-size: 13px; font-weight: 550; }
  .mode-switch .active { color: rgb(var(--c-accent-fg)); font-weight: 650; }
  .mode-switch input:focus-visible + span { outline: 2px solid rgb(var(--c-accent)); outline-offset: 1px; }
  .form-row { display: grid; grid-template-columns: 56px minmax(0, 1fr); gap: 14px; align-items: start; }
  .form-row .field-label { margin: 0; min-height: 32px; }
  .copy-column :global(.ui-input), .account-block select { font-size: 13px; }
  .copy-column :global(select.ui-input) { height: 32px; }
  .field-label { margin-bottom: 8px; font-size: 13px; font-weight: 600; }
  .cover-frame {
    aspect-ratio: 16 / 9;
    overflow: hidden;
    border-radius: 8px;
    background: #273343;
    color: #dce4ef;
  }
  .cover-frame img { width: 100%; height: 100%; object-fit: cover; }
  .empty-frame {
    display: grid;
    align-content: center;
    justify-items: center;
    gap: 8px;
    height: 100%;
    font-size: 12px;
    background-image: linear-gradient(to right, transparent calc(100% - 1px), #ffffff12 0),
      linear-gradient(to bottom, transparent calc(100% - 1px), #ffffff12 0);
    background-size: 33.333% 33.333%;
  }
  .cover-tools { display: flex; justify-content: space-between; gap: 4px; padding-top: 6px; }
  .source-block, .media-options { border-top: 1px solid rgb(var(--c-line-strong)); padding-top: 16px; margin-top: 16px; }
  .source-block > p + p, .source-block label { margin-top: 5px; }
  summary { width: 100%; cursor: pointer; font-size: 13px; font-weight: 600; list-style: none; }
  summary::-webkit-details-marker { display: none; }
  summary:focus-visible { outline: 2px solid rgb(var(--c-accent)); outline-offset: 3px; }
  summary :global(.disclosure-arrow) { margin-left: auto; color: rgb(var(--c-fg-muted)); }
  details[open] > summary :global(.disclosure-arrow) { transform: rotate(180deg); }
  .char-count { margin-left: auto; font-variant-numeric: tabular-nums; font-weight: normal; }
  .headline-input {
    width: 100%; min-width: 0; padding: 0 0 9px;
    border: 0; border-bottom: 1px solid rgb(var(--c-line-strong)); border-radius: 0;
    background: transparent; color: rgb(var(--c-fg));
    font: 600 20px/1.35 system-ui, sans-serif;
  }
  .headline-input:focus { border-color: rgb(var(--c-accent-fg)); box-shadow: 0 1px rgb(var(--c-accent-fg)); outline: none; }
  .headline-input::placeholder { color: rgb(var(--c-fg-muted)); font-weight: 400; }
  .dynamic-options { border-top: 1px solid rgb(var(--c-line)); padding-top: 13px; }
  .dynamic-options summary :global(svg) { color: rgb(var(--c-fg-muted)); }
  .publish-bar, .decision-bar { justify-content: space-between; border-top: 1px solid rgb(var(--c-line)); }
  .account-block { position: relative; margin-left: auto; min-width: 0; max-width: 230px; }
  .account-block :global(svg) { position: absolute; left: 10px; top: 50%; transform: translateY(-50%); color: rgb(var(--c-fg-muted)); pointer-events: none; }
  .account-block select { padding-left: 32px; max-width: 100%; text-overflow: ellipsis; }
  .decision-bar p { margin-top: 3px; line-height: 1.5; }
  .publish-actions, .decision-actions { display: flex; flex-wrap: wrap; gap: 8px; }
  .publish-actions { flex-shrink: 0; }
  .publish-actions .ui-btn, .decision-actions .ui-btn { min-height: 36px; padding-inline: 15px; }
  .upload-sheet .ui-btn-primary { background-color: #0066d6; }
  .upload-sheet .ui-btn-primary:hover:not(:disabled) { background-color: #0056b5; }
  .decision-bar { background: rgb(var(--c-accent-soft)); }
  .decision-bar h4 { font-size: 16px; font-weight: 600; }
  .save-error { display: flex; align-items: baseline; gap: 7px; padding: 9px 24px; color: rgb(var(--c-danger-fg)); background: rgb(var(--c-danger-soft)); font-size: 13px; overflow-wrap: anywhere; }

  @media (max-width: 680px) {
    .sheet-columns { grid-template-columns: minmax(0,1fr); }
    .sheet-head, .publish-bar, .decision-bar { padding-inline: 16px; }
    .media-column, .copy-column { padding: 14px 16px; }
    .form-row { grid-template-columns: minmax(0, 1fr); gap: 4px; }
    .form-row .field-label { min-height: 0; }
    .media-column {
      display: grid; grid-template-columns: minmax(0, 44%) minmax(0,1fr);
      gap: 10px 16px; align-items: start;
      border-right: 0; border-bottom: 1px solid rgb(var(--c-line));
    }
    .source-block { border: 0; padding: 0; margin: 0; }
    .media-options { grid-column: 1 / -1; margin: 0; padding-top: 10px; }
    .cover-tools { flex-wrap: wrap; justify-content: flex-start; gap: 0; }
    .cover-tools .ui-btn { padding-inline: 3px; }
    .publish-bar, .decision-bar { align-items: start; flex-wrap: wrap; }
    .publish-actions, .decision-actions { margin-left: auto; }
    .publish-bar p { max-width: 100%; }
    .publish-bar p:empty { display: none; }
    .sheet-head { gap: 6px; padding-inline: 12px; }
    .sheet-head h3 { gap: 5px; font-size: 14px; }
    .account-block select { font-size: 12px; }
  }
  @media (max-width: 440px) {
    .draft-marker { width: 6px; height: 6px; border-radius: 50%; background: rgb(var(--c-accent)); }
    .draft-marker span { position: absolute; clip-path: inset(50%); }
  }
</style>
