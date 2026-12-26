import type { ProjectItem, ProjectTimeline } from "../../interface";
import { invoke, log, set_title } from "../../invoker";
import {
  mergeRemoteTimeline,
  mergeSavedEdits,
  parseTimeline,
  settleTracks,
  snapClips,
  withOverlayFrom,
} from "../../project-timeline";
import { createStateRefresh } from "../../state-refresh";

export const HISTORY_LIMIT = 100;
export const SAVE_DELAY_MS = 800;
/** A run of overlay changes, like dragging a color, closer than this is one undo step. */
export const OVERLAY_EDIT_DELAY_MS = 400;

export type SaveState = "saved" | "pending" | "saving" | "error";

export interface ProjectDocumentOptions {
  getProjectId: () => number;
  /** Embedded playback has no drafts to save or window to guard. */
  isPreview: () => boolean;
  confirm: (message: string) => boolean | Promise<boolean>;
  alert: (message: string) => void;
  getFrameRate: () => number;
  requestFrameRate: () => void;
  loadMaterialData: (timeline: ProjectTimeline) => void;
  /** Whether the overlay text being edited differs from its saved value. */
  hasTextDraft: () => boolean;
  /** The backend's timeline replaced the local one; drop UI selection and editing. */
  onRemoteReplaced: () => void;
  /** Apply or discard the overlay text field being edited, as one undo step. */
  finishOverlayEditing: () => void;
  /** An output resolution write still running; closing awaits it. */
  getResolutionSaving: () => Promise<boolean> | null;
}

export function sameTimeline(next: ProjectTimeline, before: ProjectTimeline) {
  return next === before || JSON.stringify(next) === JSON.stringify(before);
}

/**
 * The project document open in the editor: the timeline and its undo history,
 * the serialized autosave queue and base it writes against, pointer-gesture
 * holds and grouped edit runs, and the title saved alongside them.
 */
export class ProjectDocument {
  project = $state<ProjectItem | null>(null);
  timeline = $state.raw<ProjectTimeline>(parseTimeline(""));
  undoStack = $state.raw<ProjectTimeline[]>([]);
  redoStack = $state.raw<ProjectTimeline[]>([]);
  title = $state("");
  saveState = $state<SaveState>("saved");
  saveError = $state("");

  /** The saved timeline as last seen, to tell the backend's edits from local ones. */
  syncedTimeline = "";
  titleBase = "";
  latestTitle = "";
  private titleSaving: Promise<void> | null = null;
  private titleWrites = 0;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private saving: Promise<void> | null = null;
  // A clip lift may still be probing its video when the next drag starts.
  private activeGestures = 0;
  gestureFinished: Promise<void> | null = null;
  private releaseGesture = () => {};
  /** The timeline before a run of overlay changes still open as one undo step. */
  overlayEditBefore: ProjectTimeline | null = null;
  private overlayEditTimer: ReturnType<typeof setTimeout> | null = null;
  /** The timeline before a multi-update edit, such as typing a subtitle. */
  private editBefore: ProjectTimeline | null = null;
  destroyed = false;
  readonly projectRefresh = createStateRefresh(() => this.refreshProject());

  constructor(private readonly options: ProjectDocumentOptions) {}

  get projectId() {
    return this.options.getProjectId();
  }

  get baseSnapshot(): Record<string, unknown> {
    return JSON.parse(this.syncedTimeline || "{}");
  }

  get hasScheduledSave() {
    return this.saveTimer !== null;
  }

  timelineGesture(active: boolean) {
    if (active) {
      if (++this.activeGestures === 1) {
        this.gestureFinished = new Promise((resolve) => { this.releaseGesture = resolve; });
      }
    } else if (--this.activeGestures === 0) {
      this.gestureFinished = null;
      this.releaseGesture();
    }
  }

  hasTimelineDraft() {
    return this.saveState !== "saved" || this.saving !== null || this.gestureFinished !== null ||
      this.options.hasTextDraft();
  }

  /** Take a refresh or write acknowledgement. Return whether settling the
   * resulting timeline made another edit that needs saving. */
  private applyProjectView(view: ProjectItem, base?: ProjectTimeline): boolean {
    this.project = view;
    if (!base && view.timeline === this.syncedTimeline) return false;
    const remote = parseTimeline(view.timeline);
    // A write acknowledges exactly the snapshot we sent, not subsequent
    // remote changes. Preserve edits made while that request was running.
    const merged = base
      ? mergeSavedEdits(this.timeline, base, remote)
      : mergeRemoteTimeline(this.timeline, parseTimeline(this.syncedTimeline), remote, !this.hasTimelineDraft());
    // A conflicting refresh must not advance the base of the next save.
    this.syncedTimeline = view.timeline;
    if (merged === remote) {
      // History holds complete timelines. Undo must not resurrect an old cut.
      this.undoStack = [];
      this.redoStack = [];
      this.editBefore = null;
      this.overlayEditBefore = null;
      if (this.overlayEditTimer) clearTimeout(this.overlayEditTimer);
      this.overlayEditTimer = null;
      this.options.onRemoteReplaced();
      this.options.loadMaterialData(remote);
    }
    // Settle overlaps left by deletions, but never re-trim another editor's
    // cut to our (possibly still stale) frame rate.
    const tracks = settleTracks(merged);
    const settled = merged === remote ? tracks : snapClips(tracks, this.options.getFrameRate());
    if (settled !== this.timeline) this.timeline = settled;
    return settled !== merged;
  }

  // Keep the project current, merging the backend's edits into local ones.
  async refreshProject() {
    // Do not advance the base underneath a pointer gesture. Read after commit
    // or cancellation, and discard a read that raced the start of a drag.
    while (this.saving || this.gestureFinished) await (this.saving ?? this.gestureFinished);
    if (this.destroyed || !this.project) return;
    const writes = this.titleWrites;
    const readBase = this.syncedTimeline;
    const view = await invoke<ProjectItem>("get_project", { id: this.options.getProjectId() });
    if (this.destroyed) return;
    if (this.saving || this.gestureFinished || readBase !== this.syncedTimeline) this.projectRefresh.schedule();
    else {
      try {
        if (this.applyProjectView(view)) this.scheduleSave();
      } catch (error) {
        // Keep the draft and the old base. Report a conflict even if the
        // debounced save hasn't run yet, and still receive independent titles.
        this.cancelScheduledSave();
        this.saveState = "error";
        this.saveError = String(error);
      }
    }
    // Don't apply a snapshot taken before our own rename committed.
    if (this.titleSaving || writes !== this.titleWrites) {
      if (this.titleSaving) await this.titleSaving.catch(() => {});
      this.projectRefresh.schedule();
    } else {
      await this.receiveTitle(view.title);
    }
  }

  scheduleSave() {
    if (this.options.isPreview()) return;
    this.saveState = "pending";
    this.cancelScheduledSave();
    this.saveTimer = setTimeout(() => this.autosaveTimeline(), SAVE_DELAY_MS);
  }

  autosaveTimeline() {
    void this.flushSave().catch((error) => log.error("Failed to save project timeline:", error));
  }

  /** Share in-flight writes and drain edits made during them. Failures remain retryable. */
  async flushSave() {
    this.cancelScheduledSave();
    while (this.saving || this.saveState !== "saved") {
      if (this.gestureFinished) {
        await this.gestureFinished;
        continue;
      }
      this.saving ??= this.saveTimelineSnapshot(this.timeline).finally(() => { this.saving = null; });
      await this.saving;
    }
  }

  private async saveTimelineSnapshot(snapshot: ProjectTimeline) {
    this.saveState = "saving";
    try {
      const view = await invoke<ProjectItem>("update_project_timeline", {
        id: this.options.getProjectId(),
        timeline: snapshot,
        // Preserve the stored structure, including legacy mixed overlay tracks
        // that parseTimeline splits for editing.
        base: this.baseSnapshot,
      });
      // Don't mistake an uncommitted preview for another edit to save.
      while (this.gestureFinished) await this.gestureFinished;
      const editedMeanwhile = !sameTimeline(this.timeline, snapshot);
      // The backend keeps its danmaku setting and drops clips of deleted materials.
      const unsaved = this.applyProjectView(view, snapshot);
      this.saveState = editedMeanwhile || unsaved ? "pending" : "saved";
    } catch (error) {
      this.saveState = "error";
      this.saveError = String(error);
      throw error;
    }
  }

  commitGesture(next: ProjectTimeline, before: ProjectTimeline) {
    // Returning a handle to its origin or clamping it at the same frame can
    // produce a new object without an edit. Don't turn that into a conflict.
    if (sameTimeline(next, before)) {
      this.timeline = before;
      return;
    }
    this.commit(next, before);
  }

  /** Apply an edit as one undo step. */
  commit(next: ProjectTimeline, before: ProjectTimeline = this.timeline) {
    // A run of overlay changes still open is a step of its own before this.
    if (this.overlayEditBefore) this.settleOverlayEdit();
    // Moving or trimming clips can bring overlays or sounds on a track
    // together. Clips edited before the frame rate was known go on its frames.
    next = snapClips(settleTracks(next), this.options.getFrameRate());
    if (next === before) {
      this.timeline = before;
      return;
    }
    this.undoStack = [...this.undoStack.slice(-(HISTORY_LIMIT - 1)), before];
    this.redoStack = [];
    this.timeline = next;
    this.scheduleSave();
    this.options.loadMaterialData(this.timeline);
    // Asked again after it failed to load.
    if (!this.options.getFrameRate()) this.options.requestFrameRate();
  }

  /** Restore a history step with the current output settings, on the current frames. */
  private restoreHistory(target: ProjectTimeline) {
    // Output settings are not edits, so history leaves them as they are. A
    // step from before the clips were put on frames goes on them again.
    this.timeline = snapClips({
      ...target,
      danmu: this.timeline.danmu,
      render_settings: this.timeline.render_settings,
    }, this.options.getFrameRate());
    this.scheduleSave();
  }

  undo() {
    this.options.finishOverlayEditing();
    this.settleOverlayEdit();
    const previous = this.undoStack[this.undoStack.length - 1];
    if (!previous) return;
    this.redoStack = [...this.redoStack, this.timeline];
    this.undoStack = this.undoStack.slice(0, -1);
    this.restoreHistory(previous);
  }

  redo() {
    this.options.finishOverlayEditing();
    this.settleOverlayEdit();
    const next = this.redoStack[this.redoStack.length - 1];
    if (!next) return;
    this.undoStack = [...this.undoStack, this.timeline];
    this.redoStack = this.redoStack.slice(0, -1);
    this.restoreHistory(next);
  }

  /** Save the timeline and title before exporting or posting. */
  async saveAll() {
    await Promise.all([this.flushSave(), this.saveInfo()]);
  }

  /** Begin an edit made of several updates, such as typing a subtitle. */
  beginEdit() {
    this.editBefore ??= this.timeline;
  }

  endEdit() {
    if (this.editBefore) this.commit(this.timeline, this.editBefore);
    this.editBefore = null;
  }

  private async receiveTitle(remote: string) {
    this.latestTitle = remote;
    if (remote === this.titleBase || (this.title !== this.titleBase && this.title !== remote)) return;
    this.title = this.titleBase = remote;
    await set_title(remote || "切片");
  }

  private async writeTitle(saved: string, expected: string) {
    for (;;) {
      const current = await invoke<string | null>("update_project_info", {
        id: this.options.getProjectId(), title: saved, expectedTitle: expected,
      });
      if (current == null || current === saved) break;
      this.latestTitle = current;
      if (this.title !== saved) return; // A newer draft must make its own decision.
      if (!await this.options.confirm(`标题已被改为「${current}」。要用本地标题「${saved}」替换它吗？`)) {
        throw new Error("未覆盖最新标题，本地草稿已保留。");
      }
      if (this.title !== saved) return;
      expected = current; // Only overwrite the version the user just saw.
    }
    this.titleBase = this.latestTitle = saved;
    await set_title(saved || "切片");
  }

  async saveInfo() {
    if (!this.project) return;
    // Blur, close and export can coincide. Drain newer edits after the shared write.
    while (this.titleSaving || this.title !== this.titleBase) {
      if (!this.titleSaving) {
        this.titleSaving = this.writeTitle(this.title, this.titleBase).finally(() => {
          this.titleWrites++;
          this.titleSaving = null;
        });
      }
      await this.titleSaving;
    }
    // Undoing the draft may have exposed a rename we couldn't adopt while typing.
    if (this.titleBase !== this.latestTitle) await this.receiveTitle(this.latestTitle);
  }

  /** Close a run of overlay changes as one undo step. */
  settleOverlayEdit() {
    if (this.overlayEditTimer) clearTimeout(this.overlayEditTimer);
    this.overlayEditTimer = null;
    const before = this.overlayEditBefore;
    this.overlayEditBefore = null;
    if (before) this.commit(this.timeline, before);
  }

  /** Apply an edit made in quick succession with others, as with a slider: together they make one undo step. */
  editInRun(next: ProjectTimeline) {
    this.overlayEditBefore ??= this.timeline;
    this.timeline = next;
    this.scheduleSave();
    if (this.overlayEditTimer) clearTimeout(this.overlayEditTimer);
    this.overlayEditTimer = setTimeout(() => this.settleOverlayEdit(), OVERLAY_EDIT_DELAY_MS);
  }

  /** Start a drag of an overlay; its changes until the end are one undo step. */
  beginOverlayDrag() {
    if (this.overlayEditTimer) this.settleOverlayEdit();
    this.overlayEditBefore = this.timeline;
    this.timelineGesture(true);
  }

  /** End an overlay drag, restoring the item when cancelled or committing the change. */
  endOverlayDrag(id: string, cancelled: boolean) {
    const before = this.overlayEditBefore;
    this.overlayEditBefore = null;
    try {
      if (!before || this.timeline === before) return;
      const restored = withOverlayFrom(this.timeline, before, id);
      if (cancelled) this.timeline = restored;
      else this.commitGesture(this.timeline, restored);
    } finally {
      this.timelineGesture(false);
    }
  }

  /** Start a run for a newly added item, replacing the current timeline preview. */
  replaceOverlayRun(next: ProjectTimeline) {
    if (this.overlayEditTimer) this.settleOverlayEdit();
    this.overlayEditBefore = this.timeline;
    this.timeline = next;
    this.scheduleSave();
  }

  /** Open or continue a run of overlay text editing. */
  startOverlayTextEdit() {
    if (this.overlayEditTimer) this.settleOverlayEdit();
    this.overlayEditBefore ??= this.timeline;
  }

  /** Close the open overlay run and return the timeline it began from. */
  takeOverlayRun(): ProjectTimeline {
    if (this.overlayEditTimer) clearTimeout(this.overlayEditTimer);
    this.overlayEditTimer = null;
    const before = this.overlayEditBefore ?? this.timeline;
    this.overlayEditBefore = null;
    return before;
  }

  private cancelScheduledSave() {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = null;
  }

  /** Install the loaded project, its settled timeline and its title. */
  async initialize(view: ProjectItem, loaded: ProjectTimeline) {
    this.project = view;
    this.timeline = loaded;
    this.syncedTimeline = view.timeline;
    this.title = this.titleBase = this.latestTitle = view.title;
    await set_title(view.title || "切片");
  }

  handleBeforeUnload(event: BeforeUnloadEvent) {
    // Browsers cannot wait for saveAll() before destroying the page.
    if (!this.hasTimelineDraft() && this.title === this.titleBase && !this.titleSaving && !this.options.getResolutionSaving()) return;
    event.preventDefault();
    event.returnValue = "切片还有未保存的修改";
  }

  async handleCloseRequested(event: { preventDefault(): void }) {
    try {
      // Closing does not blur the current edit. Tauri destroys the window after
      // this handler returns unless we explicitly keep it open for a retry.
      this.endEdit();
      this.options.finishOverlayEditing();
      this.settleOverlayEdit();
      if (await this.options.getResolutionSaving() === false) {
        event.preventDefault(); // The resolution action already reported its error.
        return;
      }
      await this.saveAll();
    } catch (error) {
      // Retrying a stale structural save can never succeed. A desktop
      // window has no browser reload button, so allow an explicit discard
      // without relaxing the close guard for ordinary write failures.
      if (String(error).includes("已在其他窗口修改")) {
        if (!await this.options.confirm("切片已在其他窗口修改。放弃本窗口未保存的修改并关闭？取消可继续保留本地草稿。")) {
          event.preventDefault();
          return;
        }
        this.cancelScheduledSave();
        return;
      }
      event.preventDefault();
      this.options.alert("保存失败，窗口未关闭。请重试：" + error);
    }
  }

  dispose() {
    this.destroyed = true;
    if (this.overlayEditTimer) clearTimeout(this.overlayEditTimer);
    this.overlayEditTimer = null;
    if (this.saveTimer) this.autosaveTimeline();
  }
}
