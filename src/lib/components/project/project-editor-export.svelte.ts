import { save } from "@tauri-apps/plugin-dialog";
import type { TaskRow } from "../../db";
import { generateEventId, type ExportStarted, type OverlayImage, type RenderResolution, type RenderSettings, type SubtitleStyle } from "../../interface";
import { get_static_url, invoke, TAURI_ENV } from "../../invoker";
import {
  defaultRenderSettings,
  frameRateQuery,
  projectCues,
  visibleSubtitles,
} from "../../project-timeline";
import { announceTask, openTaskCenter, settleTask } from "../../stores/tasks";
import { createStateRefresh, watchStateChanges } from "../../state-refresh";
import { buildSubtitleAss } from "../../subtitle-ass";
import { isActiveTaskStatus } from "../../task-progress";
import type { ProjectDocument } from "./project-editor-document.svelte";

export type ExportDocument = Pick<
  ProjectDocument,
  "projectId" | "project" | "timeline" | "title" | "baseSnapshot" | "saveAll" | "projectRefresh"
>;

export interface ProjectExportOptions {
  doc: ExportDocument;
  alert: (message: string) => void;
  confirm: (message: string) => boolean | Promise<boolean>;
  pausePlayer: () => void;
  /** Apply pending overlay edits as undo steps before an export is written. */
  settleEdits: () => void;
  /** Render overlays; null when one failed and was already reported. */
  renderOverlays: (timeline: ExportDocument["timeline"]) => Promise<OverlayImage[] | null>;
  getSubtitleStyle: () => SubtitleStyle;
  getFrameRate: () => number;
  /** Identity of the timeline whose frame rate is known or being loaded. */
  getFrameRateKey: () => string;
  /** Keep a frame rate probed by export for the edits after it. */
  adoptFrameRate: (fps: number, sourceKey: string) => void;
  download: (url: string, fileName: string) => void;
}

/** The export settings dialog, the editor's output resolution and the export
 * task it starts and follows to completion. */
export class ProjectExport {
  showSettings = $state(false);
  preparing = $state(false);
  danmu = $state(false);
  settings = $state<RenderSettings>(defaultRenderSettings());
  pendingResolution = $state<RenderResolution | null>(null);
  resolutionSaving: Promise<boolean> | null = null;
  exporting = $state<string | null>(null);
  /** The options the dialog opened with, to persist only what changed. */
  private base = { danmu: false, renderSettings: defaultRenderSettings() };
  private stopWatch: (() => void) | null = null;

  constructor(private readonly options: ProjectExportOptions) {}

  closeSettings() {
    if (!this.preparing) this.showSettings = false;
  }

  async changeOutputResolution(resolution: RenderResolution) {
    if (this.pendingResolution) return;
    this.pendingResolution = resolution;
    this.resolutionSaving = (async () => {
      try {
        // Output options are saved separately: timeline saves deliberately keep
        // the backend's current export/upload options.
        this.options.settleEdits();
        await this.options.doc.saveAll();
        await invoke("update_project_output_settings", {
          id: this.options.doc.projectId,
          renderSettings: {
            ...(this.options.doc.timeline.render_settings ?? defaultRenderSettings()),
            resolution,
          },
        });
        await this.options.doc.projectRefresh.run();
        return true;
      } catch (error) {
        this.options.alert("保存分辨率失败：" + error);
        return false;
      } finally {
        this.pendingResolution = null;
      }
    })();
    await this.resolutionSaving;
    this.resolutionSaving = null;
  }

  async openSettings() {
    if (this.preparing || this.exporting || this.pendingResolution) return;
    this.options.pausePlayer();
    this.preparing = true;
    try {
      await this.options.doc.projectRefresh.run();
      const timeline = this.options.doc.timeline;
      this.danmu = timeline.danmu;
      this.settings = { ...(timeline.render_settings ?? defaultRenderSettings()) };
      this.base = { danmu: this.danmu, renderSettings: { ...this.settings } };
      this.showSettings = true;
    } catch (error) {
      this.options.alert("读取导出设置失败：" + error);
    } finally {
      this.preparing = false;
    }
  }

  async confirm() {
    if (this.preparing || this.exporting) return;
    this.preparing = true;
    try {
      await this.exportProject();
    } catch (error) {
      this.options.alert("导出失败：" + error);
    } finally {
      this.preparing = false;
    }
  }

  private encodingChanged() {
    const before = this.base.renderSettings;
    return this.settings.codec !== before.codec ||
      this.settings.priority !== before.priority ||
      this.settings.bitrate_kbps !== before.bitrate_kbps ||
      this.settings.resolution !== before.resolution;
  }

  /** Write the timeline to a file the user picks, or download it on the web. */
  private async exportProject() {
    const doc = this.options.doc;
    if (this.exporting || !doc.project) return;
    const timeline = doc.timeline;
    if (timeline.clips.length === 0) {
      this.options.alert("时间轴上还没有片段");
      return;
    }
    // The file takes the title at export start; the task records the title saved then.
    const fileName = `${(doc.title || "切片").replace(/[\\/:*?"<>|]/g, "_")}.mp4`;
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
    this.options.settleEdits();
    await doc.saveAll();
    // Only persist after the file picker succeeds. Omitted options are kept
    // atomically by the backend, including changes made while the picker was open.
    const danmuPatch = this.danmu !== this.base.danmu ? this.danmu : null;
    // Persist the complete encoding choice as one option.
    const renderSettings = this.encodingChanged()
      ? $state.snapshot(this.settings) as RenderSettings
      : null;
    if (danmuPatch !== null || renderSettings !== null) {
      await invoke("update_project_output_settings", {
        id: doc.projectId, danmu: danmuPatch, renderSettings,
      });
      this.base = { danmu: this.danmu, renderSettings: { ...this.settings } };
    }
    await doc.projectRefresh.run();
    this.showSettings = false;
    // Texts and stickers are burned as drawn here, from the timeline exported.
    const exported = doc.timeline;
    const exportedBase = doc.baseSnapshot;
    const overlayImages = await this.options.renderOverlays(exported);
    if (!overlayImages) return;
    const exportedSubtitles = visibleSubtitles(exported).length > 0;
    // On the frames of the render, also when exporting before the editor
    // learned them.
    let fps = this.options.getFrameRate();
    if (exportedSubtitles) {
      const sourceKey = this.options.getFrameRateKey();
      try {
        fps = await invoke<number>("get_project_frame_rate", frameRateQuery(exported));
        // Kept for the edits after, as when the editor learns it itself.
        if (!this.options.getFrameRate() && this.options.getFrameRateKey() === sourceKey) {
          this.options.adoptFrameRate(fps, sourceKey);
        }
      } catch (error) {
        console.warn("Failed to load the project's frame rate:", error);
      }
    }
    const exportedAss = buildSubtitleAss(projectCues(exported, fps), this.options.getSubtitleStyle());
    const eventId = generateEventId();
    this.exporting = eventId;
    try {
      announceTask({
        id: eventId,
        task_type: "export_project",
        metadata: JSON.stringify({ project_id: doc.projectId, title: doc.title }),
      });
      const started = await invoke<ExportStarted>("export_project", {
        eventId,
        id: doc.projectId,
        timeline: exported,
        subtitleAss: exportedSubtitles ? exportedAss : null,
        overlays: overlayImages,
        target,
        base: exportedBase,
      });
      if (this.exporting !== eventId) return;
      openTaskCenter(eventId);
      // Cancellation need not emit progress-finished. Subscribe then read the
      // persisted result, including exports that finished before invoke returned.
      const refresh = createStateRefresh(async () => {
        const tasks = await invoke<TaskRow[]>("get_tasks");
        if (this.exporting !== eventId) return;
        const task = tasks.find((row) => row.id === eventId);
        if (task && isActiveTaskStatus(task.status)) return;
        this.exporting = null;
        this.stopWatch?.();
        this.stopWatch = null;
        if (task?.status === "success") await this.exportFinished(started, fileName);
        else if (task?.status === "failed") this.options.alert(task.message || "导出失败");
      });
      this.stopWatch = watchStateChanges(refresh, ["tasks-changed"], 5000);
    } catch (error) {
      this.exporting = null;
      this.options.alert("导出失败：" + error);
    } finally {
      settleTask(eventId);
    }
  }

  private async exportFinished(started: ExportStarted, fileName: string) {
    if (started.download) {
      const url = await get_static_url("cache", started.download);
      this.options.download(url, fileName);
      return;
    }
    // Tauri's dialog plugin makes confirm() asynchronous.
    if (await this.options.confirm(`导出完成：${started.path}\n\n是否在文件夹中显示？`)) {
      void invoke("show_in_folder", { path: started.path });
    }
  }

  dispose() {
    this.exporting = null;
    this.stopWatch?.();
    this.stopWatch = null;
  }
}
