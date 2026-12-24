<script lang="ts">
  import {
    ArrowDown,
    ArrowUp,
    BrainCircuit,
    CircleHelp,
    Copy,
    Download,
    Eraser,
    Film,
    Highlighter,
    Loader2,
    MessageSquareText,
    Music,
    Pause,
    Play,
    Plus,
    Redo2,
    Repeat2,
    RotateCcw,
    Scissors,
    Settings,
    Smile,
    StepBack,
    StepForward,
    Trash2,
    Type,
    Undo2,
    Upload,
    Volume2,
    VolumeX,
    X,
  } from "lucide-svelte";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { trapFocus } from "../../focus-trap";
  import RenderSettingsFields from "../RenderSettingsFields.svelte";
  import { save } from "@tauri-apps/plugin-dialog";
  import type { CloseRequestedEvent } from "@tauri-apps/api/window";
  import { get_preview_audio_url, get_static_url, invoke, log, set_title, TAURI_ENV } from "../../invoker";
  import {
    clamp,
    ELEMENT_MIDDLE,
    ELEMENT_SPACE,
    isMotionSticker,
    isShapeSticker,
    MOTIONS,
    motionPreset,
    newSticker,
    newText,
    SHAPES,
    shapePreset,
    shapeSize,
    styleOf,
    TEXT_STYLES,
    type CoverElement,
    type TextStyle,
  } from "../../cover-elements";
  import {
    generateEventId,
    generateVideoSubtitle,
    type ArtworkAnimation,
    type ArtworkKeyframe,
    type BackdropEffect,
    type Config,
    type RecorderList,
    type AudioFile,
    type AudioItem,
    type ExportStarted,
    type GraphicRole,
    type GraphicTemplate,
    type GraphicTextRole,
    type OverlayImage,
    type OverlayItem,
    type ProjectItem,
    type ProjectTimeline,
    type RenderResolution,
    type SubtitleStyle,
    type TimelineClip,
    type UploadItem,
    type VideoItem,
    type VideoOverlay,
  } from "../../interface";
  import {
    addAudio,
    addOverlay,
    addSubtitle,
    audioFades,
    backdropEffect,
    canShiftOverlay,
    clipToOverlay,
    clipAt,
    defaultRenderSettings,
    dialogueSpans,
    duckEnvelope,
    RENDER_PRESETS,
    renderDimensions,
    duplicateOverlay,
    editAudio,
    editOverlay,
    findAudio,
    findOverlay,
    frameEffect,
    frameEffectLabel,
    frameRateQuery,
    holdAtPlayhead,
    idsAt,
    insertClips,
    isTransition,
    mainDuration,
    markPreview,
    mergeRemoteTimeline,
    mergeSavedEdits,
    moveVideoMotion,
    parseSrt,
    parseTimeline,
    placeAudio,
    placeClips,
    placeOverlays,
    previewFrames,
    projectCues,
    removeAudio,
    removeClip,
    removeOverlay,
    removeSubtitle,
    setClipSubtitles,
    settleTracks,
    shiftOverlay,
    slideKeyframes,
    snapClips,
    splitAudio,
    splitClip,
    splitOverlay,
    spotlightAperture,
    timelineDuration,
    updateSubtitleEmphasis,
    videoWindow,
    updateSubtitleText,
    visibleSubtitles,
    withOverlayFrom,
    MIN_OVERLAY_DURATION,
    MIN_SUBTITLE_DURATION,
    moveSubtitle,
    type AudioContent,
    type OverlayContent,
    type OverlayTarget,
    type PreviewMarks,
  } from "../../project-timeline";
  import { createProjectMaterialData } from "../../project-material-data";
  import { ProjectPlayer, type PlayerSegment } from "../../project-player";
  import { PreviewAudio, SAMPLE_RATE, type Voice } from "../../preview-audio";
  import { shownRows } from "../../virtual-list";
  import { buildSubtitleAss, loadSubtitleStyle } from "../../subtitle-ass";
  import { formatTimecode } from "../../time-format";
  import type { RecordItem, TaskRow } from "../../db";
  import { platformLabel } from "../../platform";
  import {
    buildSubtitleContext,
    clampSentenceLength,
    MAX_CONTEXT_CHARS,
    MAX_HOTWORDS,
    mergeHotwords,
    roomHotwords,
    SENTENCE_MAX_LENGTH,
    type HotwordRoom,
  } from "../../powerlive-subtitle";
  import { createStateRefresh, watchStateChanges } from "../../state-refresh";
  import { announceTask, openTaskCenter, settleTask } from "../../stores/tasks";
  import { isActiveTaskStatus } from "../../task-progress";
  import NativeSubtitlePreview from "../NativeSubtitlePreview.svelte";
  import { calloutName, stickerRefUrl } from "../cover/custom-stickers";
  import ElementToolbar from "../cover/ElementToolbar.svelte";
  import { loadStickerAspect, STICKER_GROUPS } from "../cover/render";
  import StickerPanel from "../cover/StickerPanel.svelte";
  import TextPanel from "../cover/TextPanel.svelte";
  import InspectorPanel from "../InspectorPanel.svelte";
  import ShortcutHelpModal from "../ShortcutHelpModal.svelte";
  import SubtitleStyleEditor from "../SubtitleStyleEditor.svelte";
  import SubtitleEmphasisEditor from "./SubtitleEmphasisEditor.svelte";
  import TaskCenterButton from "../TaskCenterButton.svelte";
  import TitleBar from "../TitleBar.svelte";
  import UploadEditor from "../upload/UploadEditor.svelte";
  import { loadBilibiliAccountOptions, type AccountOption } from "../../account-options";
  import { draftFromRequest } from "../../uploads";
  import AudioPanel, { type AudioEntry } from "./AudioPanel.svelte";
  import GraphicPanel from "./GraphicPanel.svelte";
  import type { SavedGraphic } from "./graphic-library";
  import { applyGraphicTemplate, changeElement, templates } from "./graphic-templates";
  import PowerLiveHotwords from "../PowerLiveHotwords.svelte";
  import PowerLiveSentenceLength from "../PowerLiveSentenceLength.svelte";
  import ItemInspector, { type InspectedItem } from "./ItemInspector.svelte";
  import ArtworkKeyframes from "./ArtworkKeyframes.svelte";
  import MaterialBin, { type BinMaterial } from "./MaterialBin.svelte";
  import MotionPanel from "./MotionPanel.svelte";
  import type { MotionSpec } from "./motion";
  import { renderOverlayImages, StickerLoadError } from "./overlay-render";
  import ShapePanel from "./ShapePanel.svelte";
  import OverlayStage, { type OverlayChanges } from "./OverlayStage.svelte";
  import ProjectTimelineView, { type AudioDrop, type MaterialInfo } from "./ProjectTimeline.svelte";
  import "./project-editor.css";

  interface Props {
    projectId: number;
    /** Embedded playback of a supplied snapshot. Only the standalone editor
     * owns drafts, window shortcuts and writes to the project. */
    preview?: { project: ProjectItem; timeline: ProjectTimeline; focus?: { id: string; manual: boolean } | { seconds: number; manual: true } };
  }

  let { projectId, preview }: Props = $props();

  const HISTORY_LIMIT = 100;
  const SAVE_DELAY_MS = 800;
  /** How long a text or sticker lasts when added. */
  const OVERLAY_DURATION = 3;
  /** A run of overlay changes, like dragging a color, closer than this is one undo step. */
  const OVERLAY_EDIT_DELAY_MS = 400;
  const PANELS = [
    { id: "materials", label: "素材", icon: Film },
    { id: "audio", label: "音频", icon: Music },
    { id: "text", label: "文字", icon: Type },
    { id: "sticker", label: "贴纸", icon: Smile },
  ] as const;

  let project: ProjectItem | null = $state(null);
  let destroyed = false;
  let loadError = $state("");
  let title = $state("");
  // The title this draft was edited from, not necessarily the latest project view.
  let titleBase = "";
  let latestTitle = "";
  let titleSaving: Promise<void> | null = null;
  let titleWrites = 0;
  let timeline: ProjectTimeline = $state.raw(parseTimeline(""));
  let undoStack: ProjectTimeline[] = $state.raw([]);
  let redoStack: ProjectTimeline[] = $state.raw([]);
  let materials: Map<number, MaterialInfo> = $state.raw(new Map());
  let binMaterials: BinMaterial[] = $state.raw([]);
  const { peaks, audioPeaks, danmuTimes, load: loadMaterialData } = createProjectMaterialData(invoke);
  let audioFiles: Map<number, AudioEntry> = $state.raw(new Map());
  let audioEntries: AudioEntry[] = $state.raw([]);
  /** The frame rate export renders the project at, which edits land on; 0 until known. */
  let frameRate = $state(0);
  let audioMaterials = $state.raw(new Set<number>());

  let time = $state(0);
  let playing = $state(false);
  /** Playing, but waiting for the sound and the picture to load first. */
  let waiting = $state(false);
  let scrubbing = false;
  let zoom = $state(1);
  let volume = $state(1);
  let muted = $state(false);
  type SelectionKind = "clip" | "subtitle" | "overlay" | "audio";
  let selection: { kind: SelectionKind; id: string } | null = $state(null);
  let selectedClipId = $derived(selection?.kind === "clip" ? selection.id : null);
  let selectedSubtitleId = $derived(selection?.kind === "subtitle" ? selection.id : null);
  let selectedOverlayId = $derived(selection?.kind === "overlay" ? selection.id : null);
  let selectedAudioId = $derived(selection?.kind === "audio" ? selection.id : null);
  let editingOverlayId: string | null = $state(null);
  let editSelectAll = $state(false);
  // What the edited text reads now, applied when editing ends.
  let editContent = "";
  // IME composition can temporarily exceed the limit even when the final text fits.
  let editRole: GraphicTextRole | undefined;
  // The timeline before a run of overlay changes still open as one undo step.
  let overlayEditBefore: ProjectTimeline | null = null;
  let overlayEditTimer: ReturnType<typeof setTimeout> | null = null;
  let lastStyle: TextStyle = styleOf(TEXT_STYLES[0]);
  let lastFont = "";
  let leftPanel: "materials" | "audio" | "text" | "sticker" = $state("materials");
  let stickerPanel: HTMLDivElement = $state();
  let stickerGroup = $state(STICKER_GROUPS[0].name);
  /** URL of each sticker reference used. */
  let stickerUrls: Map<string, string> = $state.raw(new Map());
  /** Width over height of the materials, as their videos report. */
  let aspects: Map<number, number> = $state.raw(new Map());
  let sourceDimensions: Map<number, { width: number; height: number }> = $state.raw(new Map());
  let showStyleEditor = $state(false);
  let showShortcutHelp = $state(false);
  let showAiModal = $state(false);
  let aiOverwrite = $state(false);
  let aiRegenerate = $state(false);
  let aiRunning = $state(false);
  /** Whether recognizing goes through a signed-in PowerLive, which takes hints. */
  let aiPowerLive = $state(false);
  let aiGlobalHotwords: string[] = $state([]);
  let aiRoomHotwords: string[] = $state([]);
  let aiRoom: HotwordRoom | undefined = $state();
  let aiMergedHotwords = $derived(mergeHotwords(aiRoomHotwords, aiGlobalHotwords));
  let aiSentenceLength = $state(SENTENCE_MAX_LENGTH.default);
  let aiContext = $state("");
  let aiContextLoading = $state(false);
  /** Counts context fills, so only the latest one reports. */
  let aiContextFills = 0;
  let exporting: string | null = $state(null);
  let stopExportWatch: (() => void) | null = null;
  let openingUpload = $state(false);
  /** The draft open in the upload dialog. */
  let uploadDraft: UploadItem | null = $state(null);
  let uploadAccountList = $state<AccountOption[]>([]);
  let saveState: "saved" | "pending" | "saving" | "error" = $state("saved");
  let saveError = $state("");
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  let saving: Promise<void> | null = null;
  // A clip lift may still be probing its video when the next drag starts.
  let activeGestures = 0;
  let gestureFinished: Promise<void> | null = null;
  let releaseGesture: () => void;
  // The saved timeline as last seen, to tell the backend's edits from local ones.
  let syncedTimeline = "";
  let showExportSettings = $state(false);
  let preparingExport = $state(false);
  let exportDanmu = $state(false);
  let exportSettings = $state(defaultRenderSettings());
  // Compare against what this dialog opened with, not a later remote refresh.
  let exportBase = { danmu: false, renderSettings: defaultRenderSettings() };

  let videoA: HTMLVideoElement = $state();
  let videoB: HTMLVideoElement = $state();
  let player: ProjectPlayer | null = $state(null);
  /** Plays every sound of the preview, and is its clock. */
  let previewAudio: PreviewAudio | null = null;
  let activeVideo = $state(0);
  let previewContainer: HTMLElement = $state();
  let stage: ReturnType<typeof OverlayStage> | undefined = $state();
  let previewFrameWidth = $state(0);
  let firstMaterialId = $derived(timeline.clips[0]?.material_id);
  let pendingResolution: RenderResolution | null = $state(null);
  let resolutionSaving: Promise<boolean> | null = null;
  let outputResolution = $derived(pendingResolution ?? timeline.render_settings?.resolution ?? defaultRenderSettings().resolution);
  let previewResolution = $derived(showExportSettings ? exportSettings.resolution : outputResolution);
  let outputDimensions = $derived.by(() => {
    const source = sourceDimensions.get(firstMaterialId);
    return renderDimensions(previewResolution, source?.width ?? 1920, source?.height ?? 1080);
  });
  let previewAspect = $derived(outputDimensions.width / outputDimensions.height);
  let frame = 0;
  let editBefore: ProjectTimeline | null = null;
  let unlistenClose: (() => void) | null = null;

  let roomId = $derived(project?.room_id ?? "");
  let duration = $derived(timelineDuration(timeline));
  // Overlays and sounds start over the main track, and may run on past it.
  let mainLength = $derived(mainDuration(timeline));
  // Past the end of the main track, while something runs on there: its
  // pictures show over black, without the last clip's last frame.
  let pastMain = $derived(time >= mainLength && duration > mainLength);
  let placed = $derived(placeClips(timeline));
  let subtitles = $derived(visibleSubtitles(timeline));
  let emphasisId = $state<string | null>(null);
  let emphasisCue = $derived(emphasisId && subtitles.find(({ subtitle }) => subtitle.id === emphasisId)?.subtitle);
  // The subtitle list draws only the rows in view, and the selected one so
  // that its text stays being edited: a row per subtitle, thousands of them,
  // cost style and layout every frame while playing.
  const ROW_HEIGHT = 38;
  /** Rows drawn beyond those in view, each way. */
  const ROW_OVERSCAN = 6;
  let rowList: HTMLElement | undefined = $state();
  /** The part of the list in view, in its own pixels. */
  let listView = $state({ top: 0, height: 0 });
  let rowsShown = $derived(
    shownRows(
      listView,
      ROW_HEIGHT,
      ROW_OVERSCAN,
      subtitles.length,
      subtitles.findIndex((entry) => entry.subtitle.id === selectedSubtitleId),
    ),
  );

  $effect(() => {
    const list = rowList;
    const scroller = list?.closest<HTMLElement>(".inspector-content");
    // Measured again when the list gets longer or shorter, as its scroll may
    // change without a "scroll".
    void subtitles.length;
    if (!list || !scroller) return;
    const update = () => {
      const top = list.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
      listView = { top: scroller.scrollTop - top, height: scroller.clientHeight };
    };
    update();
    scroller.addEventListener("scroll", update, { passive: true });
    const observer = new ResizeObserver(update);
    observer.observe(scroller);
    return () => {
      scroller.removeEventListener("scroll", update);
      observer.disconnect();
    };
  });

  // The rows marked playing change only as the playhead crosses an edge: the
  // key is the same string until then, so nothing derived from it updates.
  let playingKey = $derived(idsAt(subtitles, time, (entry) => entry.subtitle.id));
  let playingSubtitles = $derived(new Set(playingKey.split("\n")));
  let hiddenSubtitleCount = $derived(timeline.subtitles.length - subtitles.length);
  let subtitleStyle: SubtitleStyle = $derived(
    (timeline.subtitle_style as SubtitleStyle | null) ?? loadSubtitleStyle(roomId),
  );
  let subtitleAss = $derived(buildSubtitleAss(projectCues(timeline, frameRate), subtitleStyle));
  let overlays = $derived(placeOverlays(timeline));
  let graphicTemplate = $derived(timeline.graphic_template ?? "live");
  let selectedOverlay = $derived(findOverlay(timeline, selectedOverlayId));
  let selectedPlaced = $derived(overlays.find((entry) => entry.item.id === selectedOverlayId) ?? null);
  let materialUrls = $derived(new Map([...materials].map(([id, info]) => [id, info.url])));
  let audio = $derived(placeAudio(timeline));
  let dialogue = $derived(
    audio.some(({ item }) => item.volume > 0 && item.duck_db)
      ? dialogueSpans(subtitles, audioMaterials)
      : [],
  );
  let selectedAudio = $derived(findAudio(timeline, selectedAudioId));
  let selectedSound = $derived(audio.find((entry) => entry.item.id === selectedAudioId) ?? null);
  let selectedClip = $derived(placed.find((entry) => entry.clip.id === selectedClipId) ?? null);
  // What the inspector shows the properties of; with none, or a text or
  // sticker selected, it lists the subtitles.
  let inspected: InspectedItem | null = $derived.by(() => {
    if (selectedOverlay?.kind === "video" && selectedPlaced) {
      const sourceAspect = aspects.get(selectedOverlay.material_id);
      const aspect = sourceAspect ? videoWindow(selectedOverlay, sourceAspect).aspect : null;
      const sourceDuration = materials.get(selectedOverlay.material_id)?.duration ?? 0;
      return { kind: "overlay", item: selectedOverlay, start: selectedPlaced.start, end: selectedPlaced.end, aspect, sourceDuration, frameRate, mainLength };
    }
    if (selectedAudio && selectedSound) {
      return { kind: "audio", item: selectedAudio, start: selectedSound.start, end: selectedSound.end };
    }
    if (selectedClip) {
      const { clip, offset, duration } = selectedClip;
      return { kind: "clip", item: clip, start: offset, end: offset + duration };
    }
    return null;
  });
  // Everything heard in the preview: clips' own sound, that of video
  // overlays and the audio tracks', where each is seen or heard.
  let voices: Voice[] = $derived.by(() => {
    const result: Voice[] = [];
    for (const item of placed) {
      const file = materials.get(item.clip.material_id)?.file;
      if (!file) continue;
      const { clip, offset, duration } = item;
      result.push({ id: clip.id, file, start: offset, end: offset + duration, from: clip.start, volume: clip.volume ?? 1 });
    }
    for (const entry of overlays) {
      const item = entry.item;
      const file = item.kind === "video" ? materials.get(item.material_id)?.file : undefined;
      if (item.kind !== "video" || item.playback_rate != null || !file) continue;
      result.push({ id: item.id, file, start: entry.start, end: entry.end, from: item.source_start + entry.skip, volume: item.volume });
    }
    for (const entry of audio) {
      const item = entry.item;
      const file = item.kind === "file" ? audioFiles.get(item.audio_id)?.file : materials.get(item.material_id)?.file;
      if (!file) continue;
      result.push({
        id: item.id,
        file,
        start: entry.start,
        end: entry.end,
        from: item.source_start + entry.skip,
        volume: item.volume,
        duck: duckEnvelope(entry, dialogue),
        ...audioFades(entry),
      });
    }
    return result;
  });
  let visibleDanmuCount = $derived(
    placed.reduce((total, item) => {
      const times = danmuTimes.get(item.clip.material_id) ?? [];
      return total + times.filter((ts) => ts >= item.clip.start * 1000 && ts < item.clip.end * 1000).length;
    }, 0),
  );
  let segments: PlayerSegment[] = $derived(
    placed
      .filter((item) => materials.has(item.clip.material_id))
      .map((item) => ({
        clipId: item.clip.id,
        materialId: item.clip.material_id,
        url: materials.get(item.clip.material_id).url,
        start: item.clip.start,
        end: item.clip.end,
        offset: item.offset,
      })),
  );
  // Reload the preview only when the picture changes, not for subtitle edits.
  let segmentKey = $derived(segments.map((s) => `${s.clipId}:${s.url}:${s.start}:${s.end}`).join("|"));

  // ---- Loading -------------------------------------------------------------

  // What the frame rate depends on: the main track's materials and burning danmaku.
  let frameRateSource = $derived.by(() => {
    const query = frameRateQuery(timeline);
    return { query, key: `${query.materialIds.join(",")}|${query.danmu}` };
  });
  let frameRateKey = "";
  // Don't navigate on the previous materials' grid while the new rate is being probed.
  let resolvedRateKey = $state("");
  let frames = $derived(previewFrames(duration, resolvedRateKey === frameRateSource.key ? frameRate : 0));
  let currentFrame = $derived(frames?.at(time));
  let frameInput: HTMLInputElement;
  let frameDraft: string | null = $state(null);
  let previewMarks: PreviewMarks = $state.raw({});
  let previewRange = $derived(frames?.range(previewMarks) ?? null);
  let looping = $state(false);

  $effect(() => {
    const source = frameRateSource;
    untrack(() => void loadFrameRate(source));
  });

  /**
   * Learn the project's frame rate. Clips go on its frames with the next edit,
   * undo or merge, not here: an edit being dragged must not be saved.
   */
  async function loadFrameRate(source: { query: { materialIds: number[]; danmu: boolean }; key: string }) {
    if (source.query.materialIds.length === 0 || source.key === frameRateKey) return;
    frameRateKey = source.key;
    try {
      // Older web servers return just the frame rate.
      const timing = await invoke<number | { frame_rate: number; video_starts: Record<number, number>; audio_material_ids?: number[] }>(
        "get_project_frame_rate", { ...source.query, includeVideoStarts: true },
      );
      if (frameRateKey !== source.key) return;
      frameRate = typeof timing === "number" ? timing : timing.frame_rate;
      audioMaterials = new Set(typeof timing === "number" ? [] : timing.audio_material_ids);
      resolvedRateKey = source.key;
      player?.setVideoStarts(typeof timing === "number" ? {} : timing.video_starts);
    } catch (error) {
      if (frameRateKey === source.key) frameRateKey = "";
      console.warn("Failed to load the project's frame rate:", error);
    }
  }

  async function materialInfo(video: VideoItem): Promise<MaterialInfo> {
    return {
      id: video.id,
      name: video.title || video.file,
      url: await get_static_url("output", video.file),
      file: video.file,
      coverUrl: video.cover ? await get_static_url("output", video.cover) : "",
      duration: video.duration || video.length,
    };
  }

  async function loadMaterials() {
    const list = await invoke<VideoItem[]>("get_all_videos");
    const infos = await Promise.all(list.map(materialInfo));
    materials = new Map(infos.map((info) => [info.id, info]));
    binMaterials = list.map((video, index) => ({
      id: video.id,
      name: infos[index].name,
      note: video.note,
      roomId: video.room_id,
      coverUrl: infos[index].coverUrl,
      duration: infos[index].duration,
      createdAt: video.created_at,
    }));
  }

  async function loadAudioFiles() {
    const list = await invoke<AudioFile[]>("get_audio_files");
    const entries = await Promise.all(
      list.map(async (file) => ({
        id: file.id,
        name: file.name,
        duration: file.duration,
        url: await get_static_url("output", file.file),
        file: file.file,
        createdAt: file.created_at,
      })),
    );
    audioFiles = new Map(entries.map((entry) => [entry.id, entry]));
    audioEntries = entries;
  }

  function materialName(materialId: number) {
    return materials.get(materialId)?.name ?? "素材已删除";
  }

  function soundName(item: AudioItem) {
    return item.kind === "file"
      ? (audioFiles.get(item.audio_id)?.name ?? "音频已删除")
      : `${materialName(item.material_id)}的声音`;
  }

  function inspectedName(entry: InspectedItem) {
    return entry.kind === "audio" ? soundName(entry.item) : materialName(entry.item.material_id);
  }

  function timelineGesture(active: boolean) {
    if (active) {
      if (++activeGestures === 1) gestureFinished = new Promise((resolve) => { releaseGesture = resolve; });
    } else if (--activeGestures === 0) {
      gestureFinished = null;
      releaseGesture();
    }
  }

  function hasTimelineDraft() {
    return saveState !== "saved" || saving !== null || gestureFinished !== null ||
      (editingOverlayId !== null && (stage?.editedText() ?? editContent) !== editContent);
  }

  /** Take a refresh or write acknowledgement. Return whether settling the
   * resulting timeline made another edit that needs saving. */
  function applyProjectView(view: ProjectItem, base?: ProjectTimeline): boolean {
    project = view;
    if (!base && view.timeline === syncedTimeline) return false;
    const remote = parseTimeline(view.timeline);
    // A write acknowledges exactly the snapshot we sent, not subsequent
    // remote changes. Preserve edits made while that request was running.
    const merged = base
      ? mergeSavedEdits(timeline, base, remote)
      : mergeRemoteTimeline(timeline, parseTimeline(syncedTimeline), remote, !hasTimelineDraft());
    // A conflicting refresh must not advance the base of the next save.
    syncedTimeline = view.timeline;
    if (merged === remote) {
      // History holds complete timelines. Undo must not resurrect an old cut.
      undoStack = [];
      redoStack = [];
      editBefore = null;
      overlayEditBefore = null;
      editingOverlayId = null;
      selection = null;
      void loadMaterialData(remote);
    }
    // Settle overlaps left by deletions, but never re-trim another editor's
    // cut to our (possibly still stale) frame rate.
    const tracks = settleTracks(merged);
    const settled = merged === remote ? tracks : snapClips(tracks, frameRate);
    if (settled !== timeline) timeline = settled;
    return settled !== merged;
  }

  async function loadProject() {
    try {
      const view = await invoke<ProjectItem>("get_project", { id: projectId });
      // Together, so a refresh during the loads below merges into this timeline.
      const parsed = parseTimeline(view.timeline);
      let loaded = settleTracks(parsed);
      if (!loaded.subtitle_style) loaded = { ...loaded, subtitle_style: loadSubtitleStyle(view.room_id) };
      timeline = loaded;
      syncedTimeline = view.timeline;
      project = view;
      // Overlays or sounds a material deleted meanwhile left overlapping were lifted apart.
      if (loaded.tracks !== parsed.tracks || loaded.audio_tracks !== parsed.audio_tracks) scheduleSave();
      title = titleBase = latestTitle = view.title;
      await set_title(view.title || "切片");
      await loadMaterials();
      void loadMaterialData(timeline);
    } catch (error) {
      loadError = String(error);
    }
  }

  // Keep the project current, merging the backend's edits into local ones.
  async function refreshProject() {
    // Do not advance the base underneath a pointer gesture. Read after commit
    // or cancellation, and discard a read that raced the start of a drag.
    while (saving || gestureFinished) await (saving ?? gestureFinished);
    if (destroyed || !project) return;
    const writes = titleWrites;
    const readBase = syncedTimeline;
    const view = await invoke<ProjectItem>("get_project", { id: projectId });
    if (destroyed) return;
    if (saving || gestureFinished || readBase !== syncedTimeline) projectRefresh.schedule();
    else {
      try {
        if (applyProjectView(view)) scheduleSave();
      } catch (error) {
        // Keep the draft and the old base. Report a conflict even if the
        // debounced save hasn't run yet, and still receive independent titles.
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = null;
        saveState = "error";
        saveError = String(error);
      }
    }
    // Don't apply a snapshot taken before our own rename committed.
    if (titleSaving || writes !== titleWrites) {
      if (titleSaving) await titleSaving.catch(() => {});
      projectRefresh.schedule();
    } else {
      await receiveTitle(view.title);
    }
  }
  const projectRefresh = createStateRefresh(refreshProject);
  // Deleted materials leave the library, and their clips the timeline.
  const materialRefresh = createStateRefresh(loadMaterials);

  onMount(() => {
    if (preview) return;
    void loadProject();
    return watchStateChanges(projectRefresh, ["projects-changed"]);
  });

  let snapshot = $derived(preview?.timeline);
  $effect(() => {
    if (preview) project = preview.project;
  });
  $effect(() => {
    if (!snapshot) return;
    timeline = snapshot;
    void loadMaterialData(snapshot);
  });

  onMount(() => watchStateChanges(materialRefresh, ["videos-changed"]));

  // The audio library, shared with other projects and clients.
  const audioRefresh = createStateRefresh(loadAudioFiles);
  onMount(() => {
    void audioRefresh.run();
    return watchStateChanges(audioRefresh, ["audio-changed"]);
  });

  onMount(() => {
    previewAudio = new PreviewAudio(new AudioContext({ sampleRate: SAMPLE_RATE }), async (file, chunk) => {
      const response = await fetch(await get_preview_audio_url(file, chunk));
      // Not found: the file is gone, or has no sound there.
      if (response.status === 404) return null;
      if (!response.ok) throw new Error(`${response.status} ${await response.text()}`);
      return response.arrayBuffer();
    });
    previewAudio.volume = volume;
    previewAudio.muted = muted;
    previewAudio.setVoices(voices);
    player = new ProjectPlayer(videoA, videoB, previewAudio);
    const update = () => {
      if (!scrubbing) time = player.currentTime;
    };
    player.addEventListener("timeupdate", update);
    player.addEventListener("seeked", update);
    player.addEventListener("activechange", () => (activeVideo = player.activeElement === videoA ? 0 : 1));
    player.addEventListener("waiting", () => (waiting = true));
    player.addEventListener("playing", () => (waiting = false));
    player.addEventListener("play", () => {
      playing = true;
      const follow = () => {
        time = player.currentTime;
        if (playing) frame = requestAnimationFrame(follow);
      };
      frame = requestAnimationFrame(follow);
    });
    const stop = () => {
      playing = false;
      waiting = false;
      cancelAnimationFrame(frame);
      time = player.currentTime;
    };
    player.addEventListener("pause", stop);
    player.addEventListener("ended", stop);
  });

  function handleBeforeUnload(event: BeforeUnloadEvent) {
    // Browsers cannot wait for saveAll() before destroying the page.
    if (!hasTimelineDraft() && title === titleBase && !titleSaving && !resolutionSaving) return;
    event.preventDefault();
    event.returnValue = "切片还有未保存的修改";
  }

  onMount(() => {
    if (preview || TAURI_ENV) return;
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  });

  onMount(async () => {
    if (preview || !TAURI_ENV) return;
    const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
    const current = getCurrentWebviewWindow();
    unlistenClose = await current.onCloseRequested(handleCloseRequested);
  });

  async function handleCloseRequested(event: CloseRequestedEvent) {
    try {
      // Closing does not blur the current edit. Tauri destroys the window after
      // this handler returns unless we explicitly keep it open for a retry.
      endEdit();
      finishEditing();
      settleOverlayEdit();
      if (await resolutionSaving === false) {
        event.preventDefault(); // The resolution action already reported its error.
        return;
      }
      await saveAll();
    } catch (error) {
      // Retrying a stale structural save can never succeed. A desktop
      // window has no browser reload button, so allow an explicit discard
      // without relaxing the close guard for ordinary write failures.
      if (String(error).includes("已在其他窗口修改")) {
        if (!await confirm("切片已在其他窗口修改。放弃本窗口未保存的修改并关闭？取消可继续保留本地草稿。")) {
          event.preventDefault();
          return;
        }
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = null;
        return;
      }
      event.preventDefault();
      alert("保存失败，窗口未关闭。请重试：" + error);
    }
  }

  onDestroy(() => {
    destroyed = true;
    cancelAnimationFrame(frame);
    if (overlayEditTimer) clearTimeout(overlayEditTimer);
    player?.dispose();
    previewAudio?.dispose();
    unlistenClose?.();
    exporting = null;
    stopExportWatch?.();
    if (saveTimer) autosaveTimeline();
  });

  $effect(() => {
    segmentKey;
    if (player) untrack(() => player.setSegments(segments));
  });

  $effect(() => {
    const length = duration;
    player?.setLength(length);
    if (!length) clearPreview();
  });

  // Seek after the media and its new segments are installed. Don't interrupt
  // playback or move the playhead again on unrelated project notifications.
  let previewFocus = $derived(preview?.focus);
  let pictureReady = $derived(segments.length > 0);
  $effect(() => {
    if (!snapshot) return;
    const focus = previewFocus;
    if (!focus || !player || !pictureReady) {
      selection = null;
      return;
    }
    if ("seconds" in focus) {
      selection = null;
      untrack(() => {
        player.pause();
        seek(focus.seconds);
      });
      return;
    }
    const { id } = focus;
    const overlay = overlays.find(entry => entry.item.id === id);
    const sound = audio.find(entry => entry.item.id === id);
    const subtitle = subtitles.find(entry => entry.subtitle.id === id);
    const clip = placed.find(entry => entry.clip.id === id);
    const start = overlay?.start ?? sound?.start ?? subtitle?.start ?? clip?.offset;
    selection = start == null ? null : { id, kind: overlay ? "overlay" : sound ? "audio" : subtitle ? "subtitle" : "clip" };
    if (start == null || scrubbing) return;
    untrack(() => {
      if (focus.manual) player.pause();
      if (!playing) seek(start);
    });
  });

  $effect(() => {
    player?.setPreviewRange(previewRange, looping);
  });

  $effect(() => {
    // Read first, so the effect follows them before the player is made.
    const [level, silent] = [volume, muted];
    if (!player || !previewAudio) return;
    previewAudio.volume = level;
    previewAudio.muted = silent;
  });

  $effect(() => {
    const next = voices;
    if (player) previewAudio?.setVoices(next);
  });

  // Original resolution uses the first main-track material, as the encoder does.
  $effect(() => {
    const id = firstMaterialId;
    const url = materials.get(id)?.url;
    if (url) void probeAspect(id, url);
  });

  // Fit the selected output canvas inside the available preview area.
  $effect(() => {
    const container = previewContainer;
    const aspect = previewAspect;
    if (!container) return;
    const resize = () => {
      previewFrameWidth = Math.min(container.clientWidth, container.clientHeight * aspect);
    };
    const observer = new ResizeObserver(resize);
    observer.observe(container);
    resize();
    return () => observer.disconnect();
  });

  // ---- Editing and history -------------------------------------------------

  function scheduleSave() {
    if (preview) return;
    saveState = "pending";
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(autosaveTimeline, SAVE_DELAY_MS);
  }

  function autosaveTimeline() {
    void flushSave().catch((error) => log.error("Failed to save project timeline:", error));
  }

  /** Share in-flight writes and drain edits made during them. Failures remain retryable. */
  async function flushSave() {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = null;
    while (saving || saveState !== "saved") {
      if (gestureFinished) {
        await gestureFinished;
        continue;
      }
      saving ??= saveTimelineSnapshot(timeline).finally(() => (saving = null));
      await saving;
    }
  }

  async function saveTimelineSnapshot(snapshot: ProjectTimeline) {
    saveState = "saving";
    try {
      const view = await invoke<ProjectItem>("update_project_timeline", {
        id: projectId,
        timeline: snapshot,
        // Preserve the stored structure, including legacy mixed overlay tracks
        // that parseTimeline splits for editing.
        base: JSON.parse(syncedTimeline || "{}"),
      });
      // Don't mistake an uncommitted preview for another edit to save.
      while (gestureFinished) await gestureFinished;
      const editedMeanwhile = !sameTimeline(timeline, snapshot);
      // The backend keeps its danmaku setting and drops clips of deleted materials.
      const unsaved = applyProjectView(view, snapshot);
      saveState = editedMeanwhile || unsaved ? "pending" : "saved";
    } catch (error) {
      saveState = "error";
      saveError = String(error);
      throw error;
    }
  }

  function sameTimeline(next: ProjectTimeline, before: ProjectTimeline) {
    return next === before || JSON.stringify(next) === JSON.stringify(before);
  }

  function commitGesture(next: ProjectTimeline, before: ProjectTimeline) {
    // Returning a handle to its origin or clamping it at the same frame can
    // produce a new object without an edit. Don't turn that into a conflict.
    if (sameTimeline(next, before)) {
      timeline = before;
      return;
    }
    commit(next, before);
  }

  /** Apply an edit as one undo step. */
  function commit(next: ProjectTimeline, before: ProjectTimeline = timeline) {
    // A run of overlay changes still open is a step of its own before this.
    if (overlayEditBefore) settleOverlayEdit();
    // Moving or trimming clips can bring overlays or sounds on a track
    // together. Clips edited before the frame rate was known go on its frames.
    next = snapClips(settleTracks(next), frameRate);
    if (next === before) {
      timeline = before;
      return;
    }
    undoStack = [...undoStack.slice(-(HISTORY_LIMIT - 1)), before];
    redoStack = [];
    timeline = next;
    scheduleSave();
    void loadMaterialData(timeline);
    // Asked again after it failed to load.
    if (!frameRate) void loadFrameRate(frameRateSource);
  }

  function undo() {
    finishEditing();
    settleOverlayEdit();
    const previous = undoStack[undoStack.length - 1];
    if (!previous) return;
    redoStack = [...redoStack, timeline];
    undoStack = undoStack.slice(0, -1);
    // Output settings are not edits, so history leaves them as they are. A
    // step from before the clips were put on frames goes on them again.
    timeline = snapClips({ ...previous, danmu: timeline.danmu, render_settings: timeline.render_settings }, frameRate);
    scheduleSave();
  }

  function redo() {
    finishEditing();
    settleOverlayEdit();
    const next = redoStack[redoStack.length - 1];
    if (!next) return;
    undoStack = [...undoStack, timeline];
    redoStack = redoStack.slice(0, -1);
    timeline = snapClips({ ...next, danmu: timeline.danmu, render_settings: timeline.render_settings }, frameRate);
    scheduleSave();
  }

  /** Save the timeline and title before exporting or posting. */
  async function saveAll() {
    await Promise.all([flushSave(), saveInfo()]);
  }

  /** Begin an edit made of several updates, such as typing a subtitle. */
  function beginEdit() {
    editBefore ??= timeline;
  }

  function endEdit() {
    if (editBefore) commit(timeline, editBefore);
    editBefore = null;
  }

  /** A material with its length, which old materials learn when first used. */
  async function loadMaterial(materialId: number) {
    let info = materials.get(materialId);
    if (!info || info.duration) return info;
    const video = await invoke<VideoItem>("get_video", { id: materialId });
    info = { ...info, duration: video.duration || video.length };
    materials = new Map(materials).set(materialId, info);
    return info;
  }

  async function addMaterial(materialId: number, index = timeline.clips.length) {
    const info = await loadMaterial(materialId);
    if (!info) return;
    // Bring along subtitles already recognized for the material.
    let srt = "";
    try {
      srt = await invoke<string>("get_video_subtitle", { id: materialId });
    } catch (error) {
      console.warn("Failed to load material subtitles:", error);
    }
    // Insert into the timeline as it is after the wait, which other edits may have changed.
    const at = Math.min(index, timeline.clips.length);
    let next = insertClips(timeline, [{ material_id: materialId, start: 0, end: info.duration }], at, frameRate);
    const added = next.clips.length > timeline.clips.length ? next.clips[at] : undefined;
    if (srt && added) next = setClipSubtitles(next, added.id, parseSrt(srt));
    commit(next);
    selectClip(added?.id ?? null);
  }

  /** Track-specific deselection must not clear another track's selection. */
  function select(kind: SelectionKind, id: string | null) {
    if (id === null && selection?.kind !== kind) return;
    if (editingOverlayId && !(kind === "overlay" && editingOverlayId === id)) finishEditing();
    selection = id === null ? null : { kind, id };
  }

  function selectClip(id: string | null) {
    select("clip", id);
  }

  /** Split the selected overlay or sound at the playhead, or else the clip there. */
  function splitAtPlayhead() {
    if (selectedPlaced && time > selectedPlaced.start && time < selectedPlaced.end) {
      const result = splitOverlay(timeline, selectedPlaced.item.id, time, frameRate);
      if (result.id) {
        commit(result.timeline);
        selectOverlay(result.id);
      }
      return;
    }
    if (selectedSound && time > selectedSound.start && time < selectedSound.end) {
      const result = splitAudio(timeline, selectedSound.item.id, time);
      if (result.id) {
        commit(result.timeline);
        selectAudio(result.id);
      }
      return;
    }
    const result = splitClip(timeline, time, frameRate);
    if (!result.clipId) return;
    commit(result.timeline);
    selectClip(result.clipId);
  }

  function deleteSelection() {
    if (selectedOverlayId) {
      deleteOverlay(selectedOverlayId);
    } else if (selectedAudioId) {
      commit(removeAudio(timeline, selectedAudioId));
      selection = null;
    } else if (selectedSubtitleId) {
      commit(removeSubtitle(timeline, selectedSubtitleId));
      selection = null;
    } else if (selectedClipId) {
      commit(removeClip(timeline, selectedClipId));
      selection = null;
    }
  }

  async function receiveTitle(remote: string) {
    latestTitle = remote;
    if (remote === titleBase || (title !== titleBase && title !== remote)) return;
    title = titleBase = remote;
    await set_title(remote || "切片");
  }

  async function writeTitle(saved: string, expected: string) {
    for (;;) {
      const current = await invoke<string | null>("update_project_info", {
        id: projectId, title: saved, expectedTitle: expected,
      });
      if (current == null || current === saved) break;
      latestTitle = current;
      if (title !== saved) return; // A newer draft must make its own decision.
      if (!await confirm(`标题已被改为「${current}」。要用本地标题「${saved}」替换它吗？`)) {
        throw new Error("未覆盖最新标题，本地草稿已保留。");
      }
      if (title !== saved) return;
      expected = current; // Only overwrite the version the user just saw.
    }
    titleBase = latestTitle = saved;
    await set_title(saved || "切片");
  }

  async function saveInfo() {
    if (!project) return;
    // Blur, close and export can coincide. Drain newer edits after the shared write.
    while (titleSaving || title !== titleBase) {
      if (!titleSaving) {
        titleSaving = writeTitle(title, titleBase).finally(() => {
          titleWrites++;
          titleSaving = null;
        });
      }
      await titleSaving;
    }
    // Undoing the draft may have exposed a rename we couldn't adopt while typing.
    if (titleBase !== latestTitle) await receiveTitle(latestTitle);
  }

  // ---- Overlays ------------------------------------------------------------

  function selectOverlay(id: string | null) {
    select("overlay", id);
    if (selectedOverlay?.kind === "sticker" && isMotionSticker(selectedOverlay.element)) showMotionControls();
  }

  function showMotionControls() {
    leftPanel = "sticker";
    if (stickerPanel) stickerPanel.scrollTop = 0;
  }

  /** Close a run of overlay changes as one undo step. */
  function settleOverlayEdit() {
    if (overlayEditTimer) clearTimeout(overlayEditTimer);
    overlayEditTimer = null;
    const before = overlayEditBefore;
    overlayEditBefore = null;
    if (before) commit(timeline, before);
  }

  /** Apply an edit made in quick succession with others, as with a slider: together they make one undo step. */
  function editInRun(next: ProjectTimeline) {
    overlayEditBefore ??= timeline;
    timeline = next;
    scheduleSave();
    if (overlayEditTimer) clearTimeout(overlayEditTimer);
    overlayEditTimer = setTimeout(settleOverlayEdit, OVERLAY_EDIT_DELAY_MS);
  }

  /** Change an overlay; changes in quick succession make one undo step. */
  function updateOverlay(update: (item: OverlayItem) => OverlayItem, id = selectedOverlayId) {
    if (id) editInRun(editOverlay(timeline, id, update));
  }

  function changeAnimation(choice: ArtworkAnimation | "slide" | ArtworkKeyframe[]) {
    const item = selectedOverlay;
    if (!item || item.kind === "video" || frameEffect(item) || (item.kind === "sticker" && isMotionSticker(item.element))) return;
    const next = { ...item };
    if (choice === "slide" || Array.isArray(choice)) {
      next.keyframes = choice === "slide" ? slideKeyframes(item.duration, frameRate) : choice;
      if (!next.keyframes) return;
      delete next.animation;
    } else {
      if (!item.keyframes?.length && (item.animation ?? "none") === choice) return;
      delete next.keyframes;
      next.animation = choice === "none" ? undefined : choice;
    }
    delete next.graphic_role;
    commit(editOverlay(timeline, item.id, () => next));
  }

  const withElement = (changes: OverlayChanges) => (item: OverlayItem) =>
    changeElement(item, changes, graphicTemplate);

  function applyLayout(template: GraphicTemplate, role?: GraphicRole) {
    finishEditing();
    if (role && !selectedOverlayId) return;
    const target = role ? { id: selectedOverlayId, role } : undefined;
    const next = applyGraphicTemplate(timeline, template, target);
    if (typeof next === "string") return alert(next);
    if (!sameTimeline(next, timeline)) commit(next);
  }

  /** Drags on the preview: their changes make one undo step. */
  function beginOverlayDrag() {
    if (overlayEditTimer) settleOverlayEdit();
    overlayEditBefore = timeline;
    timelineGesture(true);
  }

  function dragOverlay(id: string, changes: OverlayChanges, motion?: VideoOverlay["motion"]) {
    // Drag positions are absolute. Returning to the origin also restores the role.
    const origin = overlayEditBefore && findOverlay(overlayEditBefore, id);
    timeline = editOverlay(timeline, id, (item) => {
      const next = changeElement(origin ?? item, changes, graphicTemplate);
      return motion && next.kind === "video" ? { ...next, motion } : next;
    });
  }

  function endOverlayDrag(id: string, cancelled: boolean) {
    const before = overlayEditBefore;
    overlayEditBefore = null;
    try {
      if (!before || timeline === before) return;
      const restored = withOverlayFrom(timeline, before, id);
      if (cancelled) timeline = restored;
      else commitGesture(timeline, restored);
    } finally {
      timelineGesture(false);
    }
  }

  function deleteOverlay(id: string) {
    if (editingOverlayId === id) editingOverlayId = null;
    commit(removeOverlay(timeline, id));
    if (selectedOverlayId === id) selection = null;
  }

  /** Where an overlay added now starts: at the playhead, over the main track. */
  function overlayStart() {
    return Math.max(0, Math.min(time, mainLength - MIN_OVERLAY_DURATION));
  }

  function canAddOverlay() {
    if (mainLength >= MIN_OVERLAY_DURATION) return true;
    alert("请先在时间轴上添加素材，文字、贴纸和画中画叠加在素材的画面上");
    return false;
  }

  /** Texts and stickers shown at `at`, which a new one is placed apart from. */
  function elementsAt(at: number): CoverElement[] {
    return overlays
      .filter((entry) => at >= entry.start && at < entry.end && entry.item.kind !== "video" && !frameEffect(entry.item))
      .map((entry) => entry.item.element as CoverElement);
  }

  /** Add an overlay as one undo step and select it. */
  function insertOverlay(content: OverlayContent, start: number, length: number, target?: OverlayTarget) {
    const result = addOverlay(timeline, content, start, length, target);
    if (!result.id) return null;
    commit(result.timeline);
    selectOverlay(result.id);
    return result.id;
  }

  function addText(style: TextStyle = lastStyle, font = lastFont, role?: GraphicTextRole, preset?: SavedGraphic) {
    finishEditing();
    if (!canAddOverlay()) return;
    const start = overlayStart();
    const element = newText(elementsAt(start), ELEMENT_MIDDLE, style, font);
    if (preset) Object.assign(element, preset.layout);
    const result = addOverlay(timeline, { kind: "text", element, animation: preset?.animation }, start, OVERLAY_DURATION);
    if (!result.id) return;
    const next = role ? applyGraphicTemplate(result.timeline, graphicTemplate, { id: result.id, role }) : result.timeline;
    if (typeof next === "string") return alert(next);
    // Added and first typed as one undo step, as on a cover.
    if (overlayEditTimer) settleOverlayEdit();
    overlayEditBefore = timeline;
    timeline = next;
    scheduleSave();
    startEditing(result.id, true);
  }

  function addEffect(preset: "backdrop" | "spotlight" | "fade-to-black" | "flash") {
    finishEditing();
    if (!canAddOverlay() || !frameRate) return;
    const transition = isTransition(preset);
    const frames = transition ? Math.max(3, Math.round(frameRate * 0.4))
      : Math.round(frameRate * (preset === "backdrop" ? OVERLAY_DURATION : 1));
    const total = Math.floor(mainLength * frameRate + 1e-6);
    if (total < Math.ceil(frameRate * MIN_OVERLAY_DURATION) || (transition && total < frames)) {
      return alert("主轨太短，无法添加此效果。");
    }
    const length = Math.min(frames, total);
    const at = Math.round(time * frameRate) - (transition ? Math.floor(length / 2) : 0);
    const start = clamp(at, 0, total - length) / frameRate;
    const { width, height } = outputDimensions;
    const apertureHeight = Math.round(clamp(300 * width / height * 9 / 16, 16, 1080));
    const aperture = preset === "spotlight" ? { width: 480, height: apertureHeight, opacity: 0.6 } : undefined;
    const element = newSticker([], ELEMENT_MIDDLE, `effect:${preset}`, aperture ? aperture.width / aperture.height : 16 / 9,
      aperture ? Math.max(aperture.width, aperture.height) : 1920);
    const effect = preset === "backdrop" ? { fill: "#000000", opacity: 0.6 } : aperture;
    insertOverlay({ kind: "sticker", element: { ...element, effect } }, start, length / frameRate);
  }

  function adjustBackdrop(change: Partial<BackdropEffect>) {
    updateOverlay(item => {
      const effect = backdropEffect(item);
      if (item.kind !== "sticker" || !effect) return item;
      return { ...item, element: { ...item.element, effect: { ...effect, ...change } } };
    });
  }

  function adjustSpotlight(field: "width" | "height" | "opacity", value: number) {
    updateOverlay(item => {
      const aperture = spotlightAperture(item);
      if (item.kind !== "sticker" || !aperture) return item;
      const effect = { ...aperture, [field]: value };
      const { width, height } = effect;
      return { ...item, element: { ...item.element, effect, aspect: width / height, size: Math.max(width, height) } };
    });
  }

  function addMotion({ preset, aspect }: typeof MOTIONS[number], group?: MotionSpec["group"]) {
    finishEditing();
    if (!canAddOverlay() || (preset === "group" && !group)) return;
    const start = overlayStart();
    const element = newSticker(elementsAt(start), ELEMENT_MIDDLE, `motion:${preset}`, aspect, 480);
    const motion: MotionSpec = { theme: "orbit", seconds: 1.3, delay: 0.4 };
    if (preset === "group") motion.group = group;
    if (preset === "counter") Object.assign(motion, { from: 0, to: 1.3, decimals: 1, suffix: " 秒" });
    insertOverlay({ kind: "sticker", element: { ...element, motion } }, start, OVERLAY_DURATION);
  }

  function addShape({ src, width, height, radius }: typeof SHAPES[number]) {
    finishEditing();
    if (!canAddOverlay()) return;
    const start = overlayStart();
    const { size, aspect } = shapeSize(width, height);
    const element = newSticker(elementsAt(start), ELEMENT_MIDDLE, src, aspect, size);
    insertOverlay({ kind: "sticker", element: { ...element, shape: { fill: "#85E3FF", radius } } }, start, OVERLAY_DURATION);
  }

  async function addSticker(sticker: { src: string; ref: string }, size?: number) {
    if (!canAddOverlay()) return;
    let aspect: number;
    try {
      aspect = await loadStickerAspect(sticker.src);
    } catch {
      alert("贴纸加载失败，可能已被删除");
      return;
    }
    stickerUrls = new Map(stickerUrls).set(sticker.ref, sticker.src);
    const start = overlayStart();
    const element = newSticker(elementsAt(start), ELEMENT_MIDDLE, sticker.ref, aspect, size);
    const animation = calloutName(sticker.ref) ? "pop" : undefined;
    insertOverlay({ kind: "sticker", element, animation }, start, OVERLAY_DURATION);
  }

  function setAspect(materialId: number, aspect: number) {
    if (Number.isFinite(aspect) && aspect > 0 && aspects.get(materialId) !== aspect) {
      aspects = new Map(aspects).set(materialId, aspect);
    }
  }

  /** Width over height of a material, read from its video. */
  function probeAspect(materialId: number, url: string): Promise<number> {
    const known = aspects.get(materialId);
    if (known && sourceDimensions.has(materialId)) return Promise.resolve(known);
    return new Promise((resolve) => {
      const video = document.createElement("video");
      const done = (aspect: number) => {
        clearTimeout(timer);
        video.removeAttribute("src");
        video.load();
        resolve(aspect);
      };
      const timer = setTimeout(() => done(16 / 9), 5000);
      video.preload = "metadata";
      video.muted = true;
      video.onloadedmetadata = () => {
        const aspect = video.videoWidth && video.videoHeight ? video.videoWidth / video.videoHeight : 16 / 9;
        setAspect(materialId, aspect);
        if (video.videoWidth > 0 && video.videoHeight > 0) {
          sourceDimensions = new Map(sourceDimensions).set(materialId, { width: video.videoWidth, height: video.videoHeight });
        }
        done(aspect);
      };
      video.onerror = () => done(16 / 9);
      video.src = url;
    });
  }

  // Materials whose ratio is being read for the inspector.
  const probingAspects = new Set<number>();

  // The inspector sizes a picture in picture by its material's ratio, which a
  // video not shown since opening has not reported.
  $effect(() => {
    if (selectedOverlay?.kind !== "video") return;
    const materialId = selectedOverlay.material_id;
    const url = materials.get(materialId)?.url;
    if (!url || probingAspects.has(materialId) || untrack(() => aspects.has(materialId))) return;
    probingAspects.add(materialId);
    void probeAspect(materialId, url).finally(() => probingAspects.delete(materialId));
  });

  /** The element of a video of ratio `aspect` filling the picture. */
  function filledElement(aspect: number) {
    const { width: canvasWidth, height: canvasHeight } = outputDimensions;
    const scale = Math.min(canvasWidth / ELEMENT_SPACE.width, canvasHeight / ELEMENT_SPACE.height);
    const width = Math.round(Math.min(canvasWidth, canvasHeight * aspect) / scale);
    return { ...ELEMENT_MIDDLE, width, rotation: 0 };
  }

  async function freezeMainPicture() {
    finishEditing();
    if (!frames || pastMain) return;
    player?.pause();
    const base = timeline;
    const hold = holdAtPlayhead(base, currentFrame, frameRate, OVERLAY_DURATION);
    if (!hold) return alert("请在主轨结束前至少 0.1 秒处定格。");
    const { material_id, source_start, start, duration } = hold;
    const info = materials.get(material_id);
    if (!info?.url || source_start >= info.duration) return alert("当前帧没有可用的素材画面。");
    const aspect = await probeAspect(material_id, info.url);
    if (destroyed || base !== timeline || preview) return;
    if (!sourceDimensions.has(material_id)) return alert("读取素材画面失败，请重试。");
    const element = filledElement(aspect);
    if (element.width < 16 || element.width > 7680) return alert("素材宽高比不适合全屏定格。");
    insertOverlay({ kind: "video", material_id, source_start, playback_rate: 0, volume: 0, element }, start, duration);
  }

  /**
   * Add a material at the playhead: onto the end of the main track when the
   * playhead is there, or else over the main track, filling the picture, on
   * the lowest video track free there or a new one when all are taken.
   */
  async function addMaterialAtPlayhead(materialId: number) {
    return addMaterialAtTime(materialId, time >= mainLength - MIN_OVERLAY_DURATION ? mainLength : time);
  }

  /** Share the ＋ behavior with drops, using the pointer's time instead of the playhead. */
  async function addMaterialAtTime(materialId: number, at: number) {
    // Decided on the main track as it is after each wait, which other edits may have changed.
    const onMain = () => !timeline.clips.length || at >= mainLength;
    const info = await loadMaterial(materialId);
    if (!info) return;
    if (onMain()) return addMaterial(materialId);
    const aspect = await probeAspect(materialId, info.url);
    if (onMain()) return addMaterial(materialId);
    const element = filledElement(aspect);
    insertOverlay({ kind: "video", material_id: materialId, source_start: 0, volume: 1, element }, at, info.duration);
  }

  /** Show a material dropped on a video track from `start`, as a picture in the corner. */
  async function addVideoOverlay(materialId: number, start: number, target: OverlayTarget) {
    if (!canAddOverlay()) return;
    const info = await loadMaterial(materialId);
    if (!info) return;
    const aspect = await probeAspect(materialId, info.url);
    const sx = outputDimensions.width / ELEMENT_SPACE.width;
    const sy = outputDimensions.height / ELEMENT_SPACE.height;
    const scale = Math.min(sx, sy);
    const pictureWidth = outputDimensions.width / 3;
    const margin = 48 * scale;
    const element = {
      x: Math.round((outputDimensions.width - margin - pictureWidth / 2) / sx),
      y: Math.round((outputDimensions.height - margin - pictureWidth / aspect / 2) / sy),
      width: Math.round(pictureWidth / scale),
      rotation: 0,
    };
    // As it is after the waits, which other edits may have changed.
    insertOverlay({ kind: "video", material_id: materialId, source_start: 0, volume: 1, element }, start, info.duration, target);
  }

  /**
   * Move a clip off the main track onto a video track from `at`, filling the
   * picture as it did on the main track.
   */
  async function liftClip(clipId: string, at: number, target: OverlayTarget) {
    const clip = timeline.clips.find((item) => item.id === clipId);
    if (!clip) return;
    const url = materials.get(clip.material_id)?.url;
    const aspect = url ? await probeAspect(clip.material_id, url) : (aspects.get(clip.material_id) ?? 16 / 9);
    if (destroyed) return;
    // As it is after the wait, which other edits may have changed.
    const result = clipToOverlay(timeline, clipId, at, target, filledElement(aspect), frameRate);
    if (!result) return;
    commit(result.timeline);
    selectOverlay(result.id);
  }

  /** Fit the selected video overlay to the whole picture. */
  async function fillFrame() {
    const item = selectedOverlay;
    if (item?.kind !== "video") return;
    const url = materials.get(item.material_id)?.url;
    // Its real ratio, which a video not shown since opening has not reported.
    const aspect = url ? await probeAspect(item.material_id, url) : (aspects.get(item.material_id) ?? 16 / 9);
    updateOverlay(withElement(filledElement(videoWindow(item, aspect).aspect)), item.id);
    settleOverlayEdit();
  }

  function pickStyle(style: TextStyle) {
    lastStyle = styleOf(style);
    if (selectedOverlay?.kind !== "text") return addText(style);
    updateOverlay(withElement(styleOf(style)));
    settleOverlayEdit();
  }

  function pickFont(family: string) {
    lastFont = family;
    if (selectedOverlay?.kind !== "text") return addText(lastStyle, family);
    updateOverlay(withElement({ font: family }));
    settleOverlayEdit();
  }

  function duplicateSelectedOverlay() {
    if (!selectedOverlayId) return;
    // Offset, as on a cover, so the copy shows.
    const offset = (item: OverlayItem) =>
      frameEffect(item) ? item : withElement({
        x: clamp(item.element.x + 40, 0, ELEMENT_SPACE.width),
        y: clamp(item.element.y + 40, 0, ELEMENT_SPACE.height),
      })(item);
    const result = duplicateOverlay(timeline, selectedOverlayId, offset);
    if (!result.id) return;
    commit(result.timeline);
    selectOverlay(result.id);
  }

  function nudgeOverlay(dx: number, dy: number) {
    const item = selectedOverlay;
    if (!item) return;
    const moved = item.kind === "video" && moveVideoMotion(item, dx, dy, ELEMENT_SPACE);
    if (moved) {
      updateOverlay(() => ({ ...item, element: { ...item.element, ...moved.position }, motion: moved.motion }));
      return;
    }
    updateOverlay(
      withElement({
        x: clamp(item.element.x + dx, 0, ELEMENT_SPACE.width),
        y: clamp(item.element.y + dy, 0, ELEMENT_SPACE.height),
      }),
    );
  }

  function startEditing(id: string, selectAll = false) {
    if (editingOverlayId !== id) finishEditing();
    const item = findOverlay(timeline, id);
    if (item?.kind !== "text") return;
    player?.pause();
    if (overlayEditTimer) settleOverlayEdit();
    overlayEditBefore ??= timeline;
    selectOverlay(id);
    editContent = item.element.content;
    editRole = item.graphic_role;
    editSelectAll = selectAll;
    editingOverlayId = id;
    // The playhead within it, so it shows.
    const placed = placeOverlays(timeline).find((entry) => entry.item.id === id);
    if (placed && (time < placed.start || time >= placed.end)) seek(placed.start);
  }

  function withEditedText(content: string) {
    return (item: OverlayItem) => item.kind === "text"
      ? changeElement({ ...item, graphic_role: editRole }, { content }, graphicTemplate)
      : item;
  }

  /** Saved as it is typed, like a subtitle; one undo step when editing ends. */
  function typeOverlayText(content: string) {
    editContent = content;
    const item = findOverlay(timeline, editingOverlayId);
    if (item?.kind !== "text" || item.element.content === content) return;
    timeline = editOverlay(timeline, item.id, withEditedText(content));
    scheduleSave();
  }

  /** Apply what was typed, removing a text left empty, as one undo step with its start. */
  function finishEditing() {
    const id = editingOverlayId;
    if (id === null) return;
    // As on screen, also when ended by a click elsewhere mid-composition;
    // read while the field is still there.
    const content = stage?.editedText() ?? editContent;
    editingOverlayId = null;
    if (overlayEditTimer) clearTimeout(overlayEditTimer);
    overlayEditTimer = null;
    const before = overlayEditBefore ?? timeline;
    overlayEditBefore = null;
    const next = content.trim()
      ? editOverlay(timeline, id, withEditedText(content))
      : removeOverlay(timeline, id);
    if (!content.trim() && selectedOverlayId === id) selection = null;
    commit(next, before);
  }

  // Sticker references being resolved now.
  const resolvingStickers = new Set<string>();

  // Resolve the URLs of the stickers used. One that fails is tried again with
  // the next edit rather than kept as missing.
  $effect(() => {
    const refs = new Set<string>();
    for (const track of timeline.tracks) {
      for (const item of track.items) {
        if (item.kind === "sticker" && !frameEffect(item) && !isShapeSticker(item.element) && !isMotionSticker(item.element)) {
          refs.add(item.element.src);
        }
      }
    }
    for (const ref of refs) {
      if (untrack(() => stickerUrls.has(ref)) || resolvingStickers.has(ref)) continue;
      resolvingStickers.add(ref);
      stickerRefUrl(ref)
        .then((url) => (stickerUrls = new Map(stickerUrls).set(ref, url)))
        .catch((error) => console.warn("Failed to resolve sticker:", error))
        .finally(() => resolvingStickers.delete(ref));
    }
  });

  // ---- Audio ---------------------------------------------------------------

  function selectAudio(id: string | null) {
    select("audio", id);
  }

  /** Change a sound; changes in quick succession make one undo step. */
  function updateAudio(update: (item: AudioItem) => AudioItem, id = selectedAudioId) {
    if (id) editInRun(editAudio(timeline, id, update));
  }

  function withVolume(clip: TimelineClip, volume: number): TimelineClip {
    const { volume: _, ...rest } = clip;
    return volume === 1 ? rest : { ...rest, volume };
  }

  /** Change a clip's own sound; changes in quick succession make one undo step. */
  function setClipVolume(id: string, volume: number) {
    editInRun({ ...timeline, clips: timeline.clips.map((clip) => (clip.id === id ? withVolume(clip, volume) : clip)) });
  }

  /**
   * Play a sound on the audio tracks from `start`, or else about the
   * playhead: a file of the audio library, or the sound of a material.
   */
  async function addSound(source: AudioDrop, start?: number, target?: OverlayTarget) {
    if (mainLength < MIN_OVERLAY_DURATION) {
      alert("请先在时间轴上添加素材，音频跟随素材播放");
      return;
    }
    let length: number;
    let content: AudioContent;
    if (source.kind === "file") {
      const file = audioFiles.get(source.id);
      if (!file) return;
      length = file.duration;
      content = { kind: "file", audio_id: source.id, source_start: 0, volume: 1 };
    } else {
      const info = await loadMaterial(source.id);
      if (!info) return;
      length = info.duration;
      content = { kind: "material", material_id: source.id, source_start: 0, volume: 1 };
    }
    // As it is after the wait, which other edits may have changed.
    const result = addAudio(timeline, content, start ?? overlayStart(), length, target);
    if (!result.id) return;
    commit(result.timeline);
    selectAudio(result.id);
  }

  // ---- Playback ------------------------------------------------------------

  function seek(target: number) {
    time = Math.max(0, Math.min(target, duration));
    player?.seek(time);
  }

  function togglePlay() {
    player?.toggle();
  }

  function stepFrame(direction: -1 | 1) {
    if (!frames) return;
    player?.pause();
    seek(frames.step(time, direction));
  }

  function editFrame(event: KeyboardEvent) {
    if (event.isComposing || (event.key !== "Enter" && event.key !== "Escape")) return;
    event.preventDefault();
    event.stopPropagation(); // Escape cancels only this edit, not a timeline selection.
    const value = frameInput.value.trim();
    frameDraft = null;
    if (event.key === "Enter" && frames && /^-?\d+$/.test(value) && Number.isSafeInteger(Number(value))) {
      player?.pause();
      seek(frames.timeOf(Number(value)));
    }
    frameInput.blur();
  }

  function setPreview(edge: "start" | "end") {
    if (frames) previewMarks = markPreview(previewMarks, edge, frames.timeOf(currentFrame));
  }

  function clearPreview() {
    previewMarks = {};
    looping = false;
  }

  function toggleLoop() {
    if (previewRange) looping = !looping;
  }

  // ---- Subtitles -----------------------------------------------------------

  function selectSubtitle(id: string, seekTo = false) {
    select("subtitle", id);
    const item = subtitles.find((entry) => entry.subtitle.id === id);
    if (seekTo && item) seek(item.start);
    tick().then(() =>
      document.querySelector(`[data-subtitle-row="${id}"]`)?.scrollIntoView({ block: "nearest", behavior: "smooth" }),
    );
  }

  function addSubtitleAtPlayhead() {
    const clip = clipAt(timeline, time);
    if (!clip) return;
    const end = Math.min(time + 2, clip.offset + clip.duration);
    if (end - time < MIN_SUBTITLE_DURATION) return;
    const result = addSubtitle(timeline, time, end);
    if (!result.id) return;
    commit(result.timeline);
    selectSubtitle(result.id);
    tick().then(() =>
      document.querySelector<HTMLInputElement>(`[data-subtitle-row="${result.id}"] input`)?.focus(),
    );
  }

  function insertSubtitleAfter(id: string) {
    const item = subtitles.find((entry) => entry.subtitle.id === id);
    if (!item) return;
    const start = item.end;
    const limit = item.clip.offset + item.clip.duration;
    const next = subtitles.find((entry) => entry.start >= start - 0.001 && entry.subtitle.id !== id);
    const end = Math.min(start + Math.min(5, Math.max(1, item.end - item.start)), next?.start ?? limit, duration);
    if (end - start < MIN_SUBTITLE_DURATION) {
      alert("后面没有空间添加字幕");
      return;
    }
    const result = addSubtitle(timeline, start, end);
    if (!result.id) return;
    commit(result.timeline);
    seek(start);
    selectSubtitle(result.id);
    tick().then(() =>
      document.querySelector<HTMLInputElement>(`[data-subtitle-row="${result.id}"] input`)?.focus(),
    );
  }

  function selectAdjacentSubtitle(direction: -1 | 1) {
    const index = subtitles.findIndex((entry) => entry.subtitle.id === selectedSubtitleId);
    let target: number;
    if (index >= 0) {
      target = index + direction;
    } else if (direction > 0) {
      target = subtitles.findIndex((entry) => entry.start > time + 0.001);
    } else {
      target = subtitles.length - 1;
      while (target >= 0 && subtitles[target].start >= time - 0.001) target--;
    }
    const entry = subtitles[target];
    if (entry) selectSubtitle(entry.subtitle.id, true);
  }

  /** The subtitle shortcuts act on: the selected one, else the one under the playhead. */
  function targetSubtitle() {
    const selected = subtitles.find((entry) => entry.subtitle.id === selectedSubtitleId);
    if (selected) return selected;
    const current = subtitles.find((entry) => time >= entry.start && time < entry.end);
    // Selected as by a click, so that the inspector shows it and Delete acts
    // on what it shows.
    if (current) selectSubtitle(current.subtitle.id);
    return current ?? null;
  }

  /** S / Q / W / E / D: the whole subtitle, 500 ms before / after it, or its first / last 500 ms. */
  function playSubtitlePart(part: "whole" | "before" | "after" | "begin" | "end") {
    const entry = targetSubtitle();
    if (!entry) return;
    const span = 0.5;
    const { start, end } = entry;
    const ranges = {
      whole: [start, end],
      before: [start - span, start],
      after: [end, end + span],
      begin: [start, Math.min(start + span, end)],
      end: [Math.max(end - span, start), end],
    };
    const [from, to] = ranges[part];
    const until = Math.min(to, duration);
    if (until - Math.max(0, from) <= 0.01) return;
    player?.pause();
    seek(from);
    void player?.play(until);
  }

  function setSubtitleBoundary(edge: "start" | "end") {
    const entry = targetSubtitle();
    if (!entry) return;
    const start = edge === "start" ? time : entry.start;
    const end = edge === "end" ? time : entry.end;
    if (end - start < MIN_SUBTITLE_DURATION) return;
    commit(moveSubtitle(timeline, entry.subtitle.id, start, end));
  }

  async function clearSubtitles() {
    if (timeline.subtitles.length === 0) return;
    // Tauri's dialog plugin makes confirm() asynchronous.
    if (!(await confirm("确定清空切片中的所有字幕吗？可以撤销。"))) return;
    commit({ ...timeline, subtitles: [] });
    select("subtitle", null);
  }

  async function openAiModal() {
    aiOverwrite = false;
    aiRegenerate = false;
    aiContext = "";
    try {
      const config = await invoke<Config>("get_config");
      aiPowerLive =
        config.subtitle_generator_type === "powerlive" &&
        (await invoke<{ logged_in: boolean }>("get_powerlive_status")).logged_in;
      aiGlobalHotwords = config.powerlive_hotwords ?? [];
      aiRoom = project?.platform && roomId ? { platform: project.platform, roomId } : undefined;
      aiRoomHotwords = aiRoom ? roomHotwords(config.powerlive_room_hotwords, aiRoom) : [];
      aiSentenceLength = config.powerlive_sentence_max_length ?? SENTENCE_MAX_LENGTH.default;
    } catch (error) {
      console.warn("Failed to load the subtitle settings:", error);
      aiPowerLive = false;
    }
    // Opened once its layout is known; the context fills in after.
    showAiModal = true;
    if (aiPowerLive) await fillSubtitleContext();
  }

  /** Sign in to PowerLive in the main window's settings. */
  async function openPowerLiveSettings() {
    // Reopening reads whether PowerLive is signed in again.
    showAiModal = false;
    try {
      await invoke("request_settings", { target: "powerlive" });
    } catch (error) {
      alert("打开设置失败：" + error);
    }
  }

  /** Describe the recordings the clips come from, unless the user typed meanwhile. */
  async function fillSubtitleContext() {
    const fill = ++aiContextFills;
    aiContextLoading = true;
    try {
      const context = await defaultSubtitleContext();
      if (fill === aiContextFills && !aiContext.trim()) aiContext = context;
    } catch (error) {
      console.warn("Failed to build the subtitle context:", error);
    } finally {
      if (fill === aiContextFills) aiContextLoading = false;
    }
  }

  /** The streamer and stream titles of the materials, the names most likely heard. */
  async function defaultSubtitleContext() {
    const videos = await Promise.all(
      [...new Set(timeline.clips.map((clip) => clip.material_id))].map((id) =>
        invoke<VideoItem>("get_video", { id }).catch(() => null),
      ),
    );
    const sources = videos.filter((video): video is VideoItem => video !== null);
    const liveTitles = await Promise.all(
      sources
        .filter((video) => video.live_id)
        .map((video) =>
          invoke<RecordItem>("get_archive", { platform: video.platform, roomId: video.room_id, liveId: video.live_id })
            .then((record) => record.title)
            .catch(() => ""),
        ),
    );
    const room = roomId || sources[0]?.room_id || "";
    const recorders = await invoke<RecorderList>("get_recorder_list").catch(() => null);
    const recorder = recorders?.recorders.find((entry) => entry.room_info.room_id === room);
    const platform = sources.find((video) => video.platform)?.platform || recorder?.room_info.platform;
    if (!liveTitles.some(Boolean) && recorder) liveTitles.push(recorder.room_info.room_title);
    // Unknown platforms, such as imported videos, label as their id.
    const label = platform ? platformLabel(platform) : "";
    return buildSubtitleContext({
      platform: label === platform ? "" : label,
      streamer: recorder?.user_info.user_name ?? "",
      liveTitles,
      clipTitle: title,
    });
  }

  /** Recognize each material once and give its clips the cues in range. */
  async function generateSubtitles() {
    showAiModal = false;
    if (aiRunning) return;
    aiRunning = true;
    const overwrite = aiOverwrite;
    const regenerate = aiRegenerate;
    // Sent as shown: the fields' own saves are not waited for.
    const powerlive = aiPowerLive
      ? {
          context: aiContext.trim(),
          hotwords: aiMergedHotwords.slice(0, MAX_HOTWORDS),
          sentenceMaxLength: clampSentenceLength(aiSentenceLength),
        }
      : undefined;
    const wanted = (clipId: string) =>
      overwrite || !timeline.subtitles.some((subtitle) => subtitle.clip_id === clipId);
    const cuesByMaterial = new Map<number, ReturnType<typeof parseSrt>>();
    try {
      for (const materialId of new Set(timeline.clips.map((clip) => clip.material_id))) {
        if (!timeline.clips.some((clip) => clip.material_id === materialId && wanted(clip.id))) continue;
        let srt = regenerate ? "" : await invoke<string>("get_video_subtitle", { id: materialId });
        if (!srt) {
          const eventId = generateEventId();
          announceTask({
            id: eventId,
            task_type: "generate_video_subtitle",
            metadata: JSON.stringify({ video_id: materialId }),
          });
          openTaskCenter(eventId);
          try {
            srt = await generateVideoSubtitle({ eventId, id: materialId, powerlive });
          } finally {
            settleTask(eventId);
          }
        }
        cuesByMaterial.set(materialId, parseSrt(srt));
      }
      // Recognizing can take minutes of other edits: fill the clips as they
      // are now, as one undo step, keeping subtitles typed in the meantime.
      let next = timeline;
      for (const clip of timeline.clips) {
        const cues = cuesByMaterial.get(clip.material_id);
        if (!cues || !wanted(clip.id)) continue;
        next = setClipSubtitles(
          next,
          clip.id,
          cues.filter((cue) => cue.end > clip.start && cue.start < clip.end),
        );
      }
      commit(next);
    } catch (error) {
      alert("生成字幕失败：" + error);
    } finally {
      aiRunning = false;
    }
  }

  // ---- Export --------------------------------------------------------------

  async function changeOutputResolution(resolution: RenderResolution) {
    if (pendingResolution) return;
    pendingResolution = resolution;
    resolutionSaving = (async () => {
      try {
        finishEditing();
        settleOverlayEdit();
        await saveAll();
        // Output options are saved separately: timeline saves deliberately keep
        // the backend's current export/upload options.
        await invoke("update_project_output_settings", {
          id: projectId,
          renderSettings: { ...(timeline.render_settings ?? defaultRenderSettings()), resolution },
        });
        await projectRefresh.run();
        return true;
      } catch (error) {
        alert("保存分辨率失败：" + error);
        return false;
      } finally {
        pendingResolution = null;
      }
    })();
    await resolutionSaving;
    resolutionSaving = null;
  }

  async function openExportSettings() {
    if (preparingExport || exporting || pendingResolution) return;
    player?.pause();
    preparingExport = true;
    try {
      await projectRefresh.run();
      exportDanmu = timeline.danmu;
      exportSettings = { ...(timeline.render_settings ?? defaultRenderSettings()) };
      exportBase = { danmu: exportDanmu, renderSettings: { ...exportSettings } };
      showExportSettings = true;
    } catch (error) {
      alert("读取导出设置失败：" + error);
    } finally {
      preparingExport = false;
    }
  }

  async function confirmExport() {
    if (preparingExport || exporting) return;
    preparingExport = true;
    try {
      await exportProject();
    } catch (error) {
      alert("导出失败：" + error);
    } finally {
      preparingExport = false;
    }
  }

  /** Write the timeline to a file the user picks, or download it on the web. */
  async function exportProject() {
    if (exporting || !project) return;
    if (timeline.clips.length === 0) {
      alert("时间轴上还没有片段");
      return;
    }
    const fileName = `${(title || "切片").replace(/[\\/:*?"<>|]/g, "_")}.mp4`;
    let target: string | null = null;
    if (TAURI_ENV) {
      target = await save({
        title: "导出切片",
        defaultPath: fileName,
        filters: [{ name: "MP4 视频", extensions: ["mp4"] }],
      });
      if (!target) return;
    }
    // The export renders the saved danmaku setting, and the subtitles below
    // must include any the backend has added meanwhile.
    finishEditing();
    settleOverlayEdit();
    await saveAll();
    // Only persist after the file picker succeeds. Omitted options are kept
    // atomically by the backend, including changes made while the picker was open.
    const danmu = exportDanmu !== exportBase.danmu ? exportDanmu : null;
    // Persist the complete encoding choice as one option.
    const renderSettings = exportSettings.codec !== exportBase.renderSettings.codec ||
        exportSettings.priority !== exportBase.renderSettings.priority ||
        exportSettings.bitrate_kbps !== exportBase.renderSettings.bitrate_kbps ||
        exportSettings.resolution !== exportBase.renderSettings.resolution
      ? $state.snapshot(exportSettings)
      : null;
    if (danmu !== null || renderSettings !== null) {
      await invoke("update_project_output_settings", { id: projectId, danmu, renderSettings });
      exportBase = { danmu: exportDanmu, renderSettings: { ...exportSettings } };
    }
    await projectRefresh.run();
    showExportSettings = false;
    // Texts and stickers are burned as drawn here, from the timeline exported.
    const exported = timeline;
    const exportedBase = JSON.parse(syncedTimeline || "{}");
    let overlayImages: OverlayImage[];
    try {
      overlayImages = await renderOverlayImages(exported, stickerRefUrl);
    } catch (error) {
      if (error instanceof StickerLoadError) {
        selectOverlay(error.overlayId);
        const placed = overlays.find((entry) => entry.item.id === error.overlayId);
        if (placed) seek(placed.start);
        alert("有贴纸没有加载出来，已选中它，请删除后再导出");
      } else {
        alert("导出失败：" + error);
      }
      return;
    }
    const exportedSubtitles = visibleSubtitles(exported).length > 0;
    // On the frames of the render, also when exporting before the editor
    // learned them.
    let fps = frameRate;
    if (exportedSubtitles) {
      const source = frameRateSource;
      try {
        fps = await invoke<number>("get_project_frame_rate", frameRateQuery(exported));
        // Kept for the edits after, as when the editor learns it itself.
        if (!frameRate && frameRateSource.key === source.key) {
          frameRate = fps;
          resolvedRateKey = frameRateKey = source.key;
        }
      } catch (error) {
        console.warn("Failed to load the project's frame rate:", error);
      }
    }
    const exportedAss = buildSubtitleAss(projectCues(exported, fps), subtitleStyle);
    const eventId = generateEventId();
    exporting = eventId;
    try {
      announceTask({
        id: eventId,
        task_type: "export_project",
        metadata: JSON.stringify({ project_id: projectId, title }),
      });
      const started = await invoke<ExportStarted>("export_project", {
        eventId,
        id: projectId,
        timeline: exported,
        subtitleAss: exportedSubtitles ? exportedAss : null,
        overlays: overlayImages,
        target,
        base: exportedBase,
      });
      if (exporting !== eventId) return;
      openTaskCenter(eventId);
      // Cancellation need not emit progress-finished. Subscribe then read the
      // persisted result, including exports that finished before invoke returned.
      const refresh = createStateRefresh(async () => {
        const tasks = await invoke<TaskRow[]>("get_tasks");
        if (exporting !== eventId) return;
        const task = tasks.find((row) => row.id === eventId);
        if (task && isActiveTaskStatus(task.status)) return;
        exporting = null;
        stopExportWatch?.();
        stopExportWatch = null;
        if (task?.status === "success") await exportFinished(started, fileName);
        else if (task?.status === "failed") alert(task.message || "导出失败");
      });
      stopExportWatch = watchStateChanges(refresh, ["tasks-changed"], 5000);
    } catch (error) {
      exporting = null;
      alert("导出失败：" + error);
    } finally {
      settleTask(eventId);
    }
  }

  async function exportFinished(started: ExportStarted, fileName: string) {
    if (started.download) {
      const a = document.createElement("a");
      a.href = await get_static_url("cache", started.download);
      a.download = fileName;
      a.click();
      return;
    }
    // Tauri's dialog plugin makes confirm() asynchronous.
    if (await confirm(`导出完成：${started.path}\n\n是否在文件夹中显示？`)) {
      void invoke("show_in_folder", { path: started.path });
    }
  }

  /** Edit this project's unposted draft, starting one if it has none. */
  async function openUpload() {
    if (openingUpload || pendingResolution) return;
    openingUpload = true;
    try {
      // The draft takes its title and form from the saved project.
      await saveAll();
      const [uploads, accounts] = await Promise.all([
        invoke<UploadItem[]>("get_uploads"),
        loadBilibiliAccountOptions(),
      ]);
      uploadAccountList = accounts;
      uploadDraft = await draftFromRequest({ source: "project", id: projectId }, () => uploads);
    } catch (error) {
      alert("打开投稿失败：" + error);
    } finally {
      openingUpload = false;
    }
  }

  // Follow the open draft as it posts and as the project changes under it.
  const uploadRefresh = createStateRefresh(async () => {
    const id = uploadDraft?.id;
    if (!id) return; // An unsaved upload preview has no database row yet.
    const fresh = await invoke<UploadItem>("get_upload", { id });
    // Closed, or another draft opened, while it loaded.
    if (uploadDraft?.id === id) uploadDraft = fresh;
  });

  onMount(() => preview ? undefined : watchStateChanges(uploadRefresh, ["uploads-changed", "projects-changed", "videos-changed"]));

  // ---- Keyboard ------------------------------------------------------------

  function handleKeydown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing) return;
    if (showAiModal && event.key === "Escape") {
      event.preventDefault();
      showAiModal = false;
      return;
    }
    if (showExportSettings) {
      if (event.key === "Escape") {
        event.preventDefault();
        if (!preparingExport) showExportSettings = false;
      }
      return;
    }
    if (showStyleEditor || showShortcutHelp || showAiModal || uploadDraft) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target?.closest("input, textarea, select, [contenteditable], [data-hotkey-block], [role=dialog]") || event.altKey) {
      return;
    }
    if (event.key === "Enter" && target?.closest(".transport button")) return;
    if (event.key === "Escape" && selectedOverlayId) {
      event.preventDefault();
      selectOverlay(null);
      return;
    }
    if (event.key === "Escape" && selectedAudioId) {
      event.preventDefault();
      selectAudio(null);
      return;
    }
    if (event.key === "Escape" && selectedClipId) {
      event.preventDefault();
      selectClip(null);
      return;
    }
    if (event.repeat && !event.code.startsWith("Arrow")) return;
    const command = event.ctrlKey || event.metaKey;
    if (command) {
      const handled = {
        KeyZ: () => (event.shiftKey ? redo() : undo()),
        KeyY: redo,
        KeyB: splitAtPlayhead,
        KeyD: duplicateSelectedOverlay,
        KeyS: () => void saveAll().catch((error) => alert("保存失败：" + error)),
        Digit3: () => setSubtitleBoundary("start"),
        Digit4: () => setSubtitleBoundary("end"),
      }[event.code];
      if (handled) {
        event.preventDefault();
        handled();
      }
      return;
    }
    const handled = event.shiftKey ? {
      ArrowLeft: () => stepFrame(-1),
      ArrowRight: () => stepFrame(1),
      KeyX: clearPreview,
      KeyL: toggleLoop,
    }[event.code] : {
      Space: togglePlay,
      ArrowLeft: () => seek(time - 5),
      ArrowRight: () => seek(time + 5),
      KeyG: () => frameInput.focus(),
      KeyI: () => setPreview("start"),
      KeyO: () => setPreview("end"),
      Delete: deleteSelection,
      Backspace: deleteSelection,
      Enter: () => {
        if (selectedOverlay?.kind === "text") startEditing(selectedOverlay.id, true);
      },
      KeyZ: () => selectAdjacentSubtitle(-1),
      KeyX: () => selectAdjacentSubtitle(1),
      KeyS: () => playSubtitlePart("whole"),
      KeyQ: () => playSubtitlePart("before"),
      KeyW: () => playSubtitlePart("after"),
      KeyE: () => playSubtitlePart("begin"),
      KeyD: () => playSubtitlePart("end"),
    }[event.code];
    if (handled) {
      event.preventDefault();
      handled();
    }
  }
</script>

<svelte:window onkeydown={preview ? undefined : handleKeydown} />

<!-- Out of reach of focus and clicks while the upload dialog covers it. -->
<div
  class="project-editor flex flex-col bg-[#1c1c1e] text-white {preview ? 'embedded' : 'fixed inset-0 z-[1000]'}"
  inert={uploadDraft !== null}
>
  {#if !preview}
  <TitleBar tone="dark">
    <input
      class="title-input"
      bind:value={title}
      placeholder="未命名切片"
      title="切片标题"
      onblur={() => saveInfo().catch((error) => alert("保存切片信息失败：" + error))}
      onkeydown={(event) => {
        if (event.key === "Enter") (event.currentTarget as HTMLInputElement).blur();
      }}
    />
    <span class="save-state" class:error={saveState === "error"}>
      {#if pendingResolution}
        保存中…
      {:else if saveState === "saved"}
        已保存
      {:else if saveState === "error"}
        <span title={saveError}>保存失败</span>
        <button type="button" onclick={autosaveTimeline}>重试</button>
      {:else}
        保存中…
      {/if}
    </span>
    {#snippet actions()}
      <button class="titlebar-icon-button" title="撤销 (⌘Z)" aria-label="撤销" disabled={undoStack.length === 0} onclick={undo}>
        <Undo2 class="h-4 w-4" />
      </button>
      <button class="titlebar-icon-button" title="重做 (⇧⌘Z)" aria-label="重做" disabled={redoStack.length === 0} onclick={redo}>
        <Redo2 class="h-4 w-4" />
      </button>
      <button class="titlebar-icon-button" title="快捷键说明" aria-label="快捷键说明" onclick={() => (showShortcutHelp = true)}>
        <CircleHelp class="h-4 w-4" />
      </button>
      <TaskCenterButton tone="dark" />
      <span class="mx-1 h-4 w-px bg-[#2b3340]"></span>
      <button
        type="button"
        class="titlebar-button"
        title="编辑这个切片的投稿草稿，没有未发布的草稿时新建一条投稿记录"
        disabled={openingUpload || pendingResolution !== null || uploadDraft !== null || timeline.clips.length === 0}
        onclick={openUpload}
      >
        <Upload class="h-3.5 w-3.5" />
        投稿
      </button>
      <button
        type="button"
        class="titlebar-button primary"
        title={TAURI_ENV ? "导出为视频文件" : "导出并下载视频文件"}
        disabled={exporting !== null || preparingExport || pendingResolution !== null || timeline.clips.length === 0}
        onclick={openExportSettings}
      >
        {#if exporting}
          <Loader2 class="h-3.5 w-3.5 animate-spin" />
          导出中
        {:else}
          <Download class="h-3.5 w-3.5" />
          导出
        {/if}
      </button>
    {/snippet}
  </TitleBar>
  {/if}

  {#if loadError}
    <div class="flex flex-1 items-center justify-center text-sm text-red-300">加载切片失败：{loadError}</div>
  {/if}

  <div class="flex min-h-0 flex-1 flex-col" class:hidden={!!loadError}>
    <div class="relative flex min-h-0 flex-1 overflow-hidden">
      {#if !preview}
      <nav class="rail" aria-label="添加">
        {#each PANELS as item (item.id)}
          <button
            type="button"
            class="rail-button"
            class:active={leftPanel === item.id}
            aria-pressed={leftPanel === item.id}
            onclick={() => (leftPanel = item.id)}
          >
            <item.icon class="h-[18px] w-[18px]" />
            {item.label}
          </button>
        {/each}
      </nav>

      <!-- All stay mounted so a sticker import keeps running while another is shown. -->
      <div class="left-panel" class:hidden={leftPanel !== "materials"}>
        <MaterialBin
          materials={binMaterials}
          {roomId}
          onAdd={(material) => void addMaterialAtPlayhead(material.id)}
          onPreview={(material) => void invoke("open_clip", { videoId: material.id })}
        />
      </div>
      <div class="left-panel" class:hidden={leftPanel !== "audio"}>
        <AudioPanel files={audioEntries} onAdd={(file) => void addSound({ kind: "file", id: file.id })} />
      </div>
      <div class="left-panel element-panel custom-scrollbar-light" class:hidden={leftPanel !== "text"}>
        <GraphicPanel
          template={graphicTemplate}
          selected={selectedOverlay?.kind === "text" ? selectedOverlay : null}
          onSwitch={applyLayout}
          onAdd={(role) => addText(lastStyle, lastFont, role)}
          onApply={(role) => applyLayout(graphicTemplate, role)}
          onCard={(card) => updateOverlay(withElement({ card }))}
          onInsert={(preset) => addText(lastStyle, lastFont, undefined, preset)}
        />
        {#if !(selectedOverlay?.kind === "text" && selectedOverlay.element.card)}
          <TextPanel
            selected={selectedOverlay?.kind === "text" ? selectedOverlay.element : null}
            onAdd={() => addText()}
            onStyle={pickStyle}
            onFont={pickFont}
          />
        {:else}
          <button type="button" class="ui-btn w-full" onclick={() => addText()}>添加普通文字</button>
        {/if}
      </div>
      <div bind:this={stickerPanel} class="left-panel element-panel custom-scrollbar-light" class:hidden={leftPanel !== "sticker"}>
        <MotionPanel
          selected={selectedOverlay?.kind === "sticker" ? selectedOverlay.element : null}
          onAdd={addMotion}
          onUpdate={(changes) => updateOverlay(withElement(changes))}
        />
        <ShapePanel
          selected={selectedOverlay?.kind === "sticker" ? selectedOverlay.element : null}
          onAdd={addShape}
          onUpdate={(changes) => updateOverlay(withElement(changes))}
        />
        <button type="button" class="tool-button mb-1 shrink-0" disabled={!frames || pastMain}
          title="用播放头所在的主轨原画创建静音定格层，原声和字幕继续播放"
          onclick={freezeMainPicture}>定格当前主轨画面</button>
        <div class="mb-3 grid shrink-0 grid-cols-4 gap-1">
          <button type="button" class="tool-button" disabled={!frameRate} title="在图层下方添加全屏底色，可调颜色和不透明度" onclick={() => addEffect("backdrop")}>底色</button>
          <button type="button" class="tool-button" disabled={!frameRate} onclick={() => addEffect("spotlight")}>聚光灯</button>
          <button type="button" class="tool-button" disabled={!frameRate} title="以播放头为中心淡入黑场再淡出" onclick={() => addEffect("fade-to-black")}>淡黑</button>
          <button type="button" class="tool-button" disabled={!frameRate} title="以播放头为中心闪白" onclick={() => addEffect("flash")}>闪白</button>
        </div>
        <StickerPanel active={leftPanel === "sticker"} bind:group={stickerGroup} onPick={addSticker} />
      </div>
      {/if}

      <div class="flex min-w-0 flex-1 flex-col">
        {#if !preview}
        <div class="overlay-toolbar">
          {#if selectedOverlay && frameEffect(selectedOverlay)}
            {@const backdrop = backdropEffect(selectedOverlay)}
            {@const aperture = spotlightAperture(selectedOverlay)}
            <span class="text-[11px] text-fg-muted">
              {frameEffectLabel(selectedOverlay)}
              {#if aperture} · 拖动画面中的亮区调整位置{/if}
            </span>
            {#if backdrop}
              <input type="color" aria-label="全屏底色" class="h-6 w-6 shrink-0 cursor-pointer" value={backdrop.fill}
                oninput={(event) => adjustBackdrop({ fill: event.currentTarget.value.toUpperCase() })} />
              <label class="flex items-center gap-1 text-[11px] text-fg-muted">
                不透明度
                <input type="range" class="w-24" min="0" max="1" step="0.01" value={backdrop.opacity}
                  oninput={(event) => adjustBackdrop({ opacity: event.currentTarget.valueAsNumber })} />
                <span class="w-8 text-right tabular-nums">{Math.round(backdrop.opacity * 100)}%</span>
              </label>
            {:else if aperture}
              {#each ["width", "height", "opacity"] as field}
                {@const key = field as keyof typeof aperture}
                <label class="flex items-center gap-1 text-[11px] text-fg-muted">
                  {key === "width" ? "宽" : key === "height" ? "高" : "压暗"}
                  <input type="range" class="w-20" min={key === "opacity" ? 0 : 16}
                    max={key === "width" ? 1920 : key === "height" ? 1080 : 1}
                    step={key === "opacity" ? 0.01 : 1} value={aperture[key]}
                    oninput={(event) => adjustSpotlight(key, event.currentTarget.valueAsNumber)} />
                </label>
              {/each}
            {/if}
          {:else if selectedOverlay?.kind === "sticker" && isMotionSticker(selectedOverlay.element)}
            <button type="button" class="tool-button" onclick={showMotionControls}>
              {motionPreset(selectedOverlay.element)?.label ?? "动态贴纸"} · 动态参数
            </button>
          {:else if selectedOverlay?.kind === "text" || selectedOverlay?.kind === "sticker"}
            {#if selectedOverlay.kind === "sticker" && isShapeSticker(selectedOverlay.element)}
              <button type="button" class="tool-button" onclick={() => (leftPanel = "sticker")}>
                {shapePreset(selectedOverlay.element)?.label ?? "图形"} · 尺寸与填色
              </button>
            {:else}
              <ElementToolbar
                text={selectedOverlay.kind === "text" ? selectedOverlay.element : null}
                sticker={selectedOverlay.kind === "sticker" ? selectedOverlay.element : null}
                onUpdate={(changes) => updateOverlay(withElement(changes))}
                onFont={pickFont}
              />
            {/if}
            {#if selectedOverlay.kind === "sticker" && !isShapeSticker(selectedOverlay.element) && !calloutName(selectedOverlay.element.src)}
              <button
                type="button"
                class="tool-button"
                class:active={selectedOverlay.graphic_role === "sticker"}
                title="在左侧文字面板切换图文版式"
                onclick={() => applyLayout(graphicTemplate, "sticker")}
              >
                {templates[graphicTemplate].label} · {selectedOverlay.graphic_role === "sticker" ? "已吸附" : "吸附装饰位"}
              </button>
            {/if}
            <label class="flex items-center gap-1 text-[11px] text-fg-muted">
              动效
              <select
                class="ui-input w-auto py-1 text-[11px]"
                value={selectedOverlay.keyframes?.length ? "custom" : selectedOverlay.animation ?? "none"}
                onchange={(event) => changeAnimation(event.currentTarget.value as ArtworkAnimation | "slide")}
              >
                <option value="none">无</option>
                <option value="rise">上浮</option>
                <option value="reveal">从左揭示</option>
                <option value="pop">弹入</option>
                <option value="slide" disabled={!frames || !slideKeyframes(selectedOverlay.duration, frameRate)}>滑入淡显 · 关键帧</option>
                {#if selectedOverlay.keyframes?.length}
                  <option value="custom" disabled>自定义 · {selectedOverlay.keyframes.length} 帧</option>
                {/if}
              </select>
            </label>
          {:else if selectedOverlay?.kind === "video"}
            <span class="truncate text-[11px] text-fg-muted">画中画 · {materialName(selectedOverlay.material_id)}</span>
          {:else if selectedAudio}
            <span class="truncate text-[11px] text-fg-muted">音频 · {soundName(selectedAudio)}</span>
          {:else if selectedClip}
            <span class="truncate text-[11px] text-fg-muted">主轨片段 · {materialName(selectedClip.clip.material_id)}</span>
          {:else}
            <span class="truncate text-[12px] text-fg-muted">
              从左侧添加文字、贴纸，或把素材拖到时间轴主轨上方的视频轨道上叠加画面；点击画面中的内容可移动、旋转、缩放，双击文字可直接修改。
            </span>
          {/if}

          {#if selectedAudio}
            <div class="ml-auto flex shrink-0 items-center gap-1">
              {#if selectedSound}
                <span class="mr-1 text-[11px] tabular-nums text-fg-muted">
                  {formatTimecode(selectedSound.start)} – {formatTimecode(selectedSound.end)}
                </span>
              {/if}
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost hover:text-danger-fg"
                title="删除 (Delete)"
                aria-label="删除"
                onclick={deleteSelection}
              >
                <Trash2 class="h-3.5 w-3.5" />
              </button>
            </div>
          {/if}

          {#if selectedOverlay}
            <div class="ml-auto flex shrink-0 items-center gap-1">
              {#if selectedPlaced}
                <span class="mr-1 text-[11px] tabular-nums text-fg-muted">
                  {formatTimecode(selectedPlaced.start)} – {formatTimecode(selectedPlaced.end)}
                </span>
              {/if}
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost"
                title="上移一层"
                aria-label="上移一层"
                disabled={!canShiftOverlay(timeline, selectedOverlay.id, 1)}
                onclick={() => commit(shiftOverlay(timeline, selectedOverlay.id, 1, frameRate))}
              >
                <ArrowUp class="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost"
                title="下移一层"
                aria-label="下移一层"
                disabled={!canShiftOverlay(timeline, selectedOverlay.id, -1)}
                onclick={() => commit(shiftOverlay(timeline, selectedOverlay.id, -1, frameRate))}
              >
                <ArrowDown class="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost"
                title="复制 (⌘/Ctrl+D)"
                aria-label="复制"
                onclick={duplicateSelectedOverlay}
              >
                <Copy class="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost hover:text-danger-fg"
                title="删除 (Delete)"
                aria-label="删除"
                onclick={() => deleteOverlay(selectedOverlay.id)}
              >
                <Trash2 class="h-3.5 w-3.5" />
              </button>
            </div>
          {/if}
        </div>

        {#if frames && selectedPlaced && selectedOverlay && selectedOverlay.kind !== "video" && selectedOverlay.keyframes?.length
          && !(selectedOverlay.kind === "sticker" && isMotionSticker(selectedOverlay.element))}
          {#key selectedOverlay.id}
            <ArtworkKeyframes
              keys={selectedOverlay.keyframes} placed={selectedPlaced} fps={frameRate}
              {time} onChange={changeAnimation} onSeek={seek}
            />
          {/key}
        {/if}
        <div class="flex shrink-0 items-center gap-2 border-b border-line px-3 py-1.5 text-[11px]">
          <label for="project-resolution" class="text-fg-muted">输出分辨率</label>
          <select
            id="project-resolution"
            class="ui-input w-auto py-1 text-[11px]"
            value={outputResolution}
            disabled={pendingResolution !== null}
            onchange={(event) => changeOutputResolution(event.currentTarget.value as RenderResolution)}
          >
            <option value="original">使用原分辨率</option>
            {#each Object.entries(RENDER_PRESETS) as [resolution, preset]}
              <option value={resolution}>{preset.label}</option>
            {/each}
          </select>
          <span class="tabular-nums text-fg-muted" title="原分辨率取主轨首个素材尺寸，预设使用固定尺寸。主画面等比缩放，不裁切，可能留黑边。">
            {outputDimensions.width} × {outputDimensions.height}
          </span>
        </div>
        {/if}
        <!-- Distinguish the exported black bars from the space outside the canvas. -->
        <div class="relative min-h-0 flex-1 {preview ? 'bg-black' : 'bg-[#11151c]'}">
          <div bind:this={previewContainer} class="absolute inset-0 flex items-center justify-center">
            <div class="relative bg-black" style:aspect-ratio={previewAspect} style:width="{previewFrameWidth}px">
              <!-- svelte-ignore a11y_media_has_caption -->
              <video bind:this={videoA} class="preview-video" class:visible={activeVideo === 0 && !pastMain}></video>
              <!-- svelte-ignore a11y_media_has_caption -->
              <video bind:this={videoB} class="preview-video" class:visible={activeVideo === 1 && !pastMain}></video>
              <OverlayStage
                bind:this={stage}
                readOnly={!!preview}
                placed={overlays}
                trackCount={timeline.tracks.length}
                {time}
                {frameRate}
                {playing}
                {waiting}
                width={previewFrameWidth}
                height={previewFrameWidth / previewAspect}
                selectedId={selectedOverlayId}
                editingId={editingOverlayId}
                {editSelectAll}
                {materialUrls}
                {stickerUrls}
                {aspects}
                onSelect={selectOverlay}
                onBackground={togglePlay}
                onDragStart={beginOverlayDrag}
                onChange={dragOverlay}
                onDragEnd={endOverlayDrag}
                onDelete={deleteOverlay}
                onStartEditing={(id) => startEditing(id, true)}
                onEditInput={typeOverlayText}
                onEditDone={() => finishEditing()}
                onNudge={nudgeOverlay}
                onAspect={setAspect}
              >
                {#snippet above()}
                  {#if player && subtitles.length > 0}
                    <NativeSubtitlePreview assContent={subtitleAss} video={player} fontName={subtitleStyle.fontName} width={outputDimensions.width} height={outputDimensions.height} />
                  {/if}
                {/snippet}
              </OverlayStage>
              {#if timeline.clips.length === 0 && project}
                <div class="empty-preview">
                  <Film class="h-8 w-8 text-gray-600" />
                  <span>{preview ? "主轨暂无片段" : "从左侧素材库添加素材开始剪辑"}</span>
                </div>
              {/if}
            </div>
          </div>
        </div>
      </div>

      {#if !preview}
      <InspectorPanel
        title={inspected ? "属性" : `字幕${subtitles.length > 0 ? ` · ${subtitles.length}` : ""}`}
        tabs={[{ id: "inspect", label: "检视" }]}
        activeTab="inspect"
        collapsed={false}
      >
        {#if inspected}
          {@const id = inspected.item.id}
          <ItemInspector
            {inspected}
            name={inspectedName(inspected)}
            onClipVolume={(volume) => setClipVolume(id, volume)}
            onOverlay={(update) => updateOverlay((item) => update(item as VideoOverlay), id)}
            onAudio={(update) => updateAudio(update, id)}
            onSettle={settleOverlayEdit}
            onFillFrame={() => void fillFrame()}
          />
        {:else}
          <div class="panel-toolbar">
            <button type="button" class="tool-button" onclick={() => (showStyleEditor = true)}>
              <Settings class="h-3.5 w-3.5" />
              样式
            </button>
            <button type="button" class="tool-button" onclick={clearSubtitles} disabled={timeline.subtitles.length === 0}>
              <Eraser class="h-3.5 w-3.5" />
              清空
            </button>
            <button
              type="button"
              class="tool-button"
              disabled={aiRunning || timeline.clips.length === 0}
              onclick={openAiModal}
            >
              {#if aiRunning}
                <Loader2 class="h-3.5 w-3.5 animate-spin" />
                识别中
              {:else}
                <BrainCircuit class="h-3.5 w-3.5" />
                AI 字幕
              {/if}
            </button>
          </div>

          {#if subtitles.length > 0}
            <!-- One pixel short: the last row's border falls on the list's own. -->
            <div class="row-list virtual" bind:this={rowList} style:height="{subtitles.length * ROW_HEIGHT - 1}px">
              {#each rowsShown as index (subtitles[index].subtitle.id)}
                {@const entry = subtitles[index]}
                <div
                  class="row"
                  style:top="{index * ROW_HEIGHT}px"
                  data-subtitle-row={entry.subtitle.id}
                  class:playing={playingSubtitles.has(entry.subtitle.id)}
                  class:selected={selectedSubtitleId === entry.subtitle.id}
                >
                  <button type="button" class="row-index" title="选中并跳转" onclick={() => selectSubtitle(entry.subtitle.id, true)}>
                    {index + 1}
                  </button>
                  <input
                    type="text"
                    class="row-text"
                    value={entry.subtitle.text}
                    placeholder="输入字幕文本"
                    onfocus={() => {
                      selectSubtitle(entry.subtitle.id);
                      beginEdit();
                    }}
                    oninput={(event) => {
                      // One undo step per edit, but saved while typing.
                      timeline = updateSubtitleText(timeline, entry.subtitle.id, event.currentTarget.value);
                      scheduleSave();
                    }}
                    onblur={endEdit}
                    onkeydown={(event) => {
                      if (event.isComposing || event.keyCode === 229) return;
                      if (event.key === "Enter" || event.key === "Escape") {
                        event.preventDefault();
                        event.currentTarget.blur();
                      }
                    }}
                  />
                  <button
                    type="button"
                    class="row-action"
                    title={entry.subtitle.emphasis ? `修改高亮：${entry.subtitle.emphasis.phrase}` : "高亮关键词"}
                    aria-label={`第 ${index + 1} 条字幕：高亮关键词`}
                    style:color={entry.subtitle.emphasis?.color}
                    disabled={!entry.subtitle.text.trim()}
                    onclick={() => {
                      selectSubtitle(entry.subtitle.id, true);
                      emphasisId = entry.subtitle.id;
                    }}
                  >
                    <Highlighter class="h-3.5 w-3.5" />
                  </button>
                  <button type="button" class="row-action" title="在后面添加字幕" onclick={() => insertSubtitleAfter(entry.subtitle.id)}>
                    <Plus class="h-3.5 w-3.5" />
                  </button>
                  <button
                    type="button"
                    class="row-action danger"
                    title="删除字幕"
                    onclick={() => commit(removeSubtitle(timeline, entry.subtitle.id))}
                  >
                    <Trash2 class="h-3.5 w-3.5" />
                  </button>
                </div>
              {/each}
            </div>
          {:else}
            <div class="empty-state">
              <strong>还没有字幕</strong>
              <span>点击「AI 字幕」识别，或在时间轴播放头处添加</span>
            </div>
          {/if}
          {#if hiddenSubtitleCount > 0}
            <p class="hint mt-2">另有 {hiddenSubtitleCount} 条字幕位于片段裁剪范围之外，已隐藏；拉长片段后会重新显示。</p>
          {/if}
        {/if}
      </InspectorPanel>
      {/if}
    </div>

    <div class="transport">
      {#if !preview}
      <div class="flex items-center gap-1">
        <button
          class="icon-button"
          title="在播放头处分割选中的叠加内容、音频或片段 (⌘B)"
          disabled={!clipAt(timeline, time)}
          onclick={splitAtPlayhead}
        >
          <Scissors class="h-4 w-4" />
          分割
        </button>
        <button
          class="icon-button"
          title="删除选中 (Delete)"
          disabled={!selection}
          onclick={deleteSelection}
        >
          <Trash2 class="h-4 w-4" />
          删除
        </button>
        <button class="icon-button" title="在播放头处添加字幕" disabled={!clipAt(timeline, time)} onclick={addSubtitleAtPlayhead}>
          <Plus class="h-4 w-4" />
          字幕
        </button>
        <span class="mx-1 h-4 w-px bg-[#344052]"></span>
        <button
          class="icon-button"
          title="将当前帧设为预览入点 (I)"
          aria-label="设置预览入点"
          disabled={!frames}
          onclick={() => setPreview("start")}
        >
          入点{#if previewRange}<span class="mark" class:explicit={previewMarks.start != null}>{previewRange.from}</span>{/if}
        </button>
        <button
          class="icon-button"
          title="将当前帧设为预览出点，包含此帧 (O)"
          aria-label="设置预览出点"
          disabled={!frames}
          onclick={() => setPreview("end")}
        >
          出点{#if previewRange}<span class="mark" class:explicit={previewMarks.end != null}>{previewRange.to}</span>{/if}
        </button>
        <button
          class="icon-button"
          title="循环播放预览范围 (Shift+L)"
          aria-label="循环播放预览范围"
          aria-pressed={looping}
          disabled={!previewRange}
          onclick={toggleLoop}
        >
          <Repeat2 class="h-4 w-4" />
        </button>
        <button class="icon-button" title="清除预览范围 (Shift+X)" aria-label="清除预览范围" disabled={!previewRange} onclick={clearPreview}>
          <X class="h-4 w-4" />
        </button>
      </div>
      {/if}
      <div class="flex items-center gap-1">
        <button class="icon-button" title={preview ? "上一帧" : "上一帧 (Shift+←)"} aria-label="上一帧" disabled={!frames} onclick={() => stepFrame(-1)}>
          <StepBack class="h-4 w-4" />
        </button>
        <button class="play-button" title={preview ? "播放/暂停" : "播放/暂停 (空格)"} aria-label={playing ? "暂停" : "播放"} onclick={togglePlay} disabled={duration === 0}>
          {#if playing}
            <Pause class="h-4 w-4" />
          {:else}
            <Play class="h-4 w-4" />
          {/if}
        </button>
        <button class="icon-button" title={preview ? "下一帧" : "下一帧 (Shift+→)"} aria-label="下一帧" disabled={!frames} onclick={() => stepFrame(1)}>
          <StepForward class="h-4 w-4" />
        </button>
        <span class="clock mx-1">{formatTimecode(time, 3)} / {formatTimecode(duration, 3)}</span>
        <input
          bind:this={frameInput}
          class="frame-input"
          aria-label="当前帧，输入帧号跳转"
          title={frames ? `跳转到帧 (G)，输入 0–${frames.count - 1} 后按 Enter` : "暂无工程帧率或时间轴为空"}
          inputmode="numeric"
          disabled={!frames}
          value={frameDraft ?? currentFrame ?? "—"}
          onfocus={() => {
            frameDraft = frameInput.value;
            frameInput.select();
          }}
          oninput={() => (frameDraft = frameInput.value)}
          onkeydown={editFrame}
          onblur={() => (frameDraft = null)}
        />
        <span class="frame-count text-[11px] tabular-nums text-gray-400">
          / {frames?.count ?? "—"} 帧
          {#if frames}<span class="ml-1">{Number(frameRate.toFixed(3))} fps</span>{/if}
        </span>
      </div>
      <div class="flex items-center justify-end gap-2">
        <span class="text-[11px] text-gray-400">缩放</span>
        <input type="range" aria-label="时间轴缩放" min="1" max="60" step="0.5" bind:value={zoom} class="w-28" data-hotkey-block />
        <button class="icon-button" title={muted ? "取消静音" : "静音"} onclick={() => (muted = !muted)}>
          {#if muted || volume === 0}
            <VolumeX class="h-4 w-4" />
          {:else}
            <Volume2 class="h-4 w-4" />
          {/if}
        </button>
        <input type="range" aria-label="音量" min="0" max="1" step="0.05" bind:value={volume} class="w-20" data-hotkey-block />
      </div>
    </div>

    <ProjectTimelineView
      readOnly={!!preview}
      {timeline}
      {materials}
      {peaks}
      {audioFiles}
      {audioPeaks}
      {frameRate}
      {previewRange}
      {time}
      {zoom}
      {selectedClipId}
      {selectedSubtitleId}
      {selectedOverlayId}
      {selectedAudioId}
      {stickerUrls}
      onSeek={seek}
      onScrub={(active) => (scrubbing = active)}
      onGesture={timelineGesture}
      onPreview={(next) => (timeline = next)}
      onCommit={commitGesture}
      onSelectClip={selectClip}
      onSelectSubtitle={(id) => {
        if (id) selectSubtitle(id);
        else select("subtitle", null);
      }}
      onSelectOverlay={selectOverlay}
      onSelectAudio={selectAudio}
      onDropMaterial={(id, at) => void addMaterialAtTime(id, at)}
      onDropOverlay={(id, at, target) => void addVideoOverlay(id, at, target)}
      onLiftClip={liftClip}
      onDropAudio={(source, at, target) => void addSound(source, at, target)}
      onZoom={(value) => (zoom = value)}
    />
  </div>
</div>

{#if emphasisCue}
  <SubtitleEmphasisEditor
    cue={emphasisCue}
    onSave={(value) => {
      commit(updateSubtitleEmphasis(timeline, emphasisCue.id, value));
      emphasisId = null;
    }}
    onClose={() => (emphasisId = null)}
  />
{/if}

{#if showExportSettings}
  <div class="ui-modal-backdrop z-[1100]">
    <div use:trapFocus class="ui-modal max-h-[90vh] w-[420px] max-w-full" role="dialog" aria-modal="true" aria-labelledby="export-settings-title">
      <div class="ui-modal-header">
        <h3 id="export-settings-title" class="flex items-center gap-2">
          <Download class="h-4 w-4 text-accent-fg" />
          导出设置
        </h3>
        <button type="button" class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost" aria-label="关闭导出设置" disabled={preparingExport} onclick={() => (showExportSettings = false)}>
          <X class="h-4 w-4" />
        </button>
      </div>
      <div class="ui-modal-body space-y-4">
        <label class="flex cursor-pointer items-start justify-between gap-3">
          <span>
            <span class="ui-label block">压制弹幕</span>
            <span class="ui-hint block">将素材保存的弹幕压制到视频画面中（{visibleDanmuCount} 条）</span>
          </span>
          <span class="ui-switch mt-0.5">
            <input type="checkbox" bind:checked={exportDanmu} disabled={preparingExport} />
            <span></span>
          </span>
        </label>
        <RenderSettingsFields bind:value={exportSettings} disabled={preparingExport} />
        <p class="ui-hint">这些设置也用于此切片的投稿。</p>
      </div>
      <div class="ui-modal-footer">
        <button type="button" class="ui-btn" disabled={preparingExport} onclick={() => (showExportSettings = false)}>取消</button>
        <button type="button" class="ui-btn ui-btn-primary" disabled={preparingExport} onclick={confirmExport}>
          {#if preparingExport}<Loader2 class="h-3.5 w-3.5 animate-spin" />{:else}<Download class="h-3.5 w-3.5" />{/if}
          {TAURI_ENV ? "选择位置并导出" : "导出并下载"}
        </button>
      </div>
    </div>
  </div>
{/if}

{#if showAiModal}
  <div class="ui-modal-backdrop z-[1100]">
    <div
      class="ui-modal max-w-full {aiPowerLive ? 'w-[520px]' : 'w-[440px]'}"
      role="dialog"
      aria-modal="true"
      aria-labelledby="ai-subtitle-title"
    >
      <div class="ui-modal-header">
        <h3 id="ai-subtitle-title" class="flex items-center gap-2">
          <BrainCircuit class="h-4 w-4 shrink-0 text-accent-fg" />
          AI 字幕
        </h3>
        <button
          type="button"
          class="ui-btn ui-btn-sm ui-btn-icon ui-btn-ghost -mr-1.5"
          aria-label="关闭"
          onclick={() => (showAiModal = false)}
        >
          <X class="h-4 w-4" />
        </button>
      </div>
      <div class="ui-modal-body space-y-4">
        <p class="text-[13px] leading-relaxed text-fg-secondary">
          按素材识别字幕，每个素材只识别一次，结果会缓存并按片段范围放入时间轴。
        </p>
        <div class="space-y-2.5">
          <label class="flex cursor-pointer items-start gap-2.5">
            <input type="checkbox" bind:checked={aiOverwrite} class="ui-checkbox mt-0.5" />
            <span class="text-[13px] text-fg-secondary">
              覆盖已有字幕的片段
              <span class="block text-[11px] text-fg-muted">默认只为还没有字幕的片段识别</span>
            </span>
          </label>
          <label class="flex cursor-pointer items-start gap-2.5">
            <input type="checkbox" bind:checked={aiRegenerate} class="ui-checkbox mt-0.5" />
            <span class="text-[13px] text-fg-secondary">
              忽略缓存，重新识别
              <span class="block text-[11px] text-fg-muted">识别结果不准确，或更换了字幕生成器时使用</span>
            </span>
          </label>
        </div>
        {#if aiPowerLive}
          <div class="space-y-3 border-t border-line pt-4">
            <p class="text-[11px] leading-relaxed text-fg-muted">
              PowerLive 会参考热词和上下文识别专有名词，并在识别后校对同音字。已识别过的素材直接使用缓存，修改后需勾选「忽略缓存，重新识别」才会生效。
            </p>
            <div>
              <div class="mb-1.5 flex items-baseline justify-between gap-3">
                <span class="ui-label">直播间词库</span>
                <span class="text-[11px] text-fg-muted">
                  {aiRoom ? `${platformLabel(aiRoom.platform)} · ${aiRoom.roomId}，仅本直播间使用` : "当前切片未关联直播间"}
                </span>
              </div>
              {#if aiRoom}
                {#key `${aiRoom.platform}:${aiRoom.roomId}`}
                  <PowerLiveHotwords bind:hotwords={aiRoomHotwords} room={aiRoom} />
                {/key}
              {:else}
                <p class="text-[11px] text-fg-muted">未关联直播间时，仅使用全局词库。</p>
              {/if}
            </div>
            <div>
              <div class="mb-1.5 flex items-baseline justify-between gap-3">
                <span class="ui-label">全局词库</span>
                <span class="text-[11px] text-fg-muted">所有直播间共用，与主窗口设置同步</span>
              </div>
              <PowerLiveHotwords bind:hotwords={aiGlobalHotwords} />
            </div>
            <p class="text-[11px] leading-relaxed {aiMergedHotwords.length > MAX_HOTWORDS ? 'text-warning-fg' : 'text-fg-muted'}">
              两份词库自动保存，识别时合并去重，优先使用直播间热词。
              {#if aiMergedHotwords.length > MAX_HOTWORDS}
                合并后共 {aiMergedHotwords.length} 词，超出上限，本次仅使用前 {MAX_HOTWORDS} 词。
              {:else}
                合并后共 {aiMergedHotwords.length} / {MAX_HOTWORDS} 词。
              {/if}
            </p>
            <div class="flex items-center justify-between gap-3">
              <label for="ai-subtitle-sentence-length" class="ui-label">
                每条字幕最多字数
                <span class="ml-1.5 text-[11px] font-normal text-fg-muted">全局设置，范围 4–50</span>
              </label>
              <PowerLiveSentenceLength id="ai-subtitle-sentence-length" bind:value={aiSentenceLength} />
            </div>
            <div>
              <div class="mb-1.5 flex items-center justify-between gap-3">
                <label for="ai-subtitle-context" class="ui-label">上下文</label>
                <button
                  type="button"
                  class="ui-btn ui-btn-sm ui-btn-ghost -mr-1.5"
                  disabled={aiContextLoading}
                  onclick={() => {
                    aiContext = "";
                    void fillSubtitleContext();
                  }}
                >
                  {#if aiContextLoading}
                    <Loader2 class="h-3 w-3 animate-spin" />
                  {:else}
                    <RotateCcw class="h-3 w-3" />
                  {/if}
                  按素材重新生成
                </button>
              </div>
              <textarea
                id="ai-subtitle-context"
                class="ui-input w-full resize-none"
                rows="3"
                maxlength={MAX_CONTEXT_CHARS}
                bind:value={aiContext}
                placeholder={aiContextLoading ? "正在根据素材生成…" : "一两句包含专有名词的背景，如主播名、直播标题和在玩的游戏"}
                data-hotkey-block
              ></textarea>
              <div class="mt-1 flex justify-between gap-3 text-[11px]">
                <span class="text-fg-muted">只用于这次识别，默认根据主播名和直播标题生成</span>
                <span class="shrink-0 text-fg-faint">{[...aiContext].length} / {MAX_CONTEXT_CHARS}</span>
              </div>
            </div>
          </div>
        {:else}
          <p class="border-t border-line pt-3 text-[11px] leading-relaxed text-fg-muted">
            PowerLive 字幕生成支持设置热词和上下文以优化准确度，请<button
              type="button"
              class="mx-0.5 text-accent-fg hover:underline"
              onclick={openPowerLiveSettings}>登录</button
            >使用。
          </p>
        {/if}
      </div>
      <div class="ui-modal-footer">
        <button type="button" class="ui-btn" onclick={() => (showAiModal = false)}>取消</button>
        <!-- The context is part of the request, so wait until it is filled. -->
        <button type="button" class="ui-btn ui-btn-primary" disabled={aiContextLoading} onclick={generateSubtitles}>
          开始识别
        </button>
      </div>
    </div>
  </div>
{/if}

{#if !preview}
<SubtitleStyleEditor
  bind:show={showStyleEditor}
  {roomId}
  initialStyle={subtitleStyle}
  onSave={(style) => commit({ ...timeline, subtitle_style: style })}
  onClose={() => (showStyleEditor = false)}
/>

<ShortcutHelpModal bind:show={showShortcutHelp} />
{/if}

{#if uploadDraft}
  {#key uploadDraft.id}
    <UploadEditor
      upload={uploadDraft}
      accounts={uploadAccountList}
      onChanged={() => uploadRefresh.run()}
      onClose={() => (uploadDraft = null)}
    />
  {/key}
{/if}

<style>
  .embedded {
    flex: 1;
    min-height: 0;
    container-type: size;
  }

  .embedded .transport {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 4px;
    padding: 6px 8px;
  }

  .embedded .transport input[type="range"] {
    width: 64px;
  }

  @container (max-width: 710px) {
    .embedded .frame-count { display: none; }
  }

  @container (max-width: 600px) {
    .embedded .frame-input { display: none; }
    .embedded .transport input[aria-label="音量"] { display: none; }
  }

  .title-input {
    min-width: 120px;
    max-width: 360px;
    height: 26px;
    border: 1px solid transparent;
    border-radius: 7px;
    background: transparent;
    padding: 0 8px;
    color: #e5e7eb;
    font-size: 13px;
    font-weight: 500;
  }

  .title-input:hover {
    border-color: #2b3340;
  }

  .title-input:focus {
    border-color: #0a84ff;
    background: #0f131a;
    outline: none;
    box-shadow: none;
  }

  .save-state {
    color: #6b7280;
    font-size: 11px;
    white-space: nowrap;
  }

  .save-state.error {
    color: #f87171;
  }

  .save-state button {
    margin-left: 4px;
    color: #55b9ff;
  }

  .preview-video {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    visibility: hidden;
  }

  .preview-video.visible {
    visibility: visible;
  }

  .empty-preview {
    position: absolute;
    inset: 0;
    z-index: 100;
    pointer-events: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    color: #6b7280;
    font-size: 13px;
  }

  .rail {
    display: flex;
    width: 56px;
    flex-shrink: 0;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    border-right: 1px solid #222a35;
    background: #11151c;
    padding: 10px 0;
  }

  .rail-button {
    display: flex;
    width: 44px;
    flex-direction: column;
    align-items: center;
    gap: 3px;
    border-radius: 8px;
    padding: 7px 0;
    color: #8c98aa;
    font-size: 11px;
    transition: background-color 150ms ease, color 150ms ease;
  }

  .rail-button:hover {
    background: rgb(255 255 255 / 5%);
    color: #dce5f3;
  }

  .rail-button.active {
    background: rgb(10 132 255 / 18%);
    color: #55b9ff;
  }

  .left-panel {
    display: flex;
    flex-shrink: 0;
  }

  .left-panel.hidden {
    display: none;
  }

  .element-panel {
    width: 252px;
    flex-direction: column;
    overflow-y: auto;
    border-right: 1px solid #222a35;
    background: #171c25;
    padding: 12px;
  }

  .overlay-toolbar {
    display: flex;
    min-height: 42px;
    flex-shrink: 0;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    border-bottom: 1px solid #222a35;
    background: #171c25;
    padding: 6px 10px;
  }

  .transport {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    align-items: center;
    gap: 8px;
    white-space: nowrap;
    border-top: 1px solid rgb(31 41 55 / 50%);
    background: #1c1c1e;
    padding: 6px 12px;
  }

  .mark {
    font-variant-numeric: tabular-nums;
    color: #9ca3af;
  }

  .mark.explicit,
  .transport .icon-button[aria-pressed="true"] {
    color: #55b9ff;
  }

  .transport .icon-button[aria-pressed="true"] {
    background: rgb(53 167 255 / 16%);
  }

  .frame-input {
    width: 9ch;
    border: 1px solid #344052;
    border-radius: 6px;
    background: #0f131a;
    padding: 3px 5px;
    color: #dce5f3;
    font: 12px ui-monospace, monospace;
    text-align: right;
  }

  .frame-input:focus {
    outline: 1px solid #35a7ff;
  }

  @media (max-width: 1200px) {
    .transport input[type="range"] {
      width: 64px;
    }
  }

  @media (max-width: 1079px) {
    .transport {
      display: flex;
      flex-wrap: wrap;
      justify-content: space-between;
    }
  }

  .titlebar-button {
    display: inline-flex;
    height: 28px;
    align-items: center;
    gap: 6px;
    border: 1px solid #344052;
    border-radius: 7px;
    background: #202733;
    padding: 0 11px;
    color: #dce5f3;
    font-size: 12px;
    font-weight: 500;
    white-space: nowrap;
    transition: background-color 150ms ease, border-color 150ms ease, color 150ms ease;
  }

  .titlebar-button:hover:not(:disabled) {
    border-color: #4a5a70;
  }

  .titlebar-button.primary {
    border-color: transparent;
    background: #0a84ff;
    color: white;
  }

  .titlebar-button.primary:hover:not(:disabled) {
    background: rgb(10 132 255 / 88%);
  }

  .titlebar-button:disabled {
    cursor: not-allowed;
    opacity: 0.5;
  }

  .play-button {
    display: inline-flex;
    border-radius: 8px;
    background: #2c2c2e;
    padding: 6px;
  }

  .play-button:hover:not(:disabled) {
    background: #3c3c3e;
  }

  .clock {
    color: #d1d5db;
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }

  .panel-toolbar {
    position: sticky;
    top: 0;
    z-index: 1;
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 6px;
    margin: 0 -16px 10px;
    background: #171c25;
    padding: 0 16px 10px;
  }
</style>
