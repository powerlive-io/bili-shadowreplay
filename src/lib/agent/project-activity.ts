import type { TaskRow } from "../db";
import type { ClipReview, ToolCall } from "./messages";
import type { ProjectPreview } from "./stream";
import { formatTimecode } from "../time-format";
import { toolLabel } from "./tool-label";

export interface ProjectChange {
  label: string;
  target?: string;
}

/** Transient state for the editor, never part of conversation history. */
export interface ProjectActivity {
  callId: string;
  projectId: number | null;
  taskId?: string;
  phase: "running" | "preview" | "saved" | "failed" | "interrupted" | "inspected";
  operation: string;
  review?: ClipReview;
  timedOut?: boolean;
  changes: ProjectChange[];
  preview?: string;
  error?: string;
}

function projectId(value: unknown) {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : null;
}

const kinds = new Map([
  ["clip", "主轨片段"], ["text", "文字"], ["sticker", "贴纸"],
  ["video", "画中画"], ["audio", "音频"], ["subtitle", "字幕"], ["zoom", "局部放大"],
]);

function changesFor(call: ToolCall, ids: unknown): ProjectChange[] {
  const { args, name } = call;
  if (name === "edit_project_composition" && Array.isArray(args.edits) && args.edits.length) {
    return args.edits.map((edit, index) => {
      const item = edit?.item;
      const action = edit?.op === "add" ? "添加" : edit?.op === "remove" ? "移除" : "调整";
      const kind = kinds.get(item?.kind) ?? "时间轴元素";
      const details = [
        typeof item?.text === "string" && `「${item.text}」`,
        typeof item?.scale === "number" && `${item.scale} 倍`,
        typeof item?.index === "number" && `移至第 ${item.index + 1} 段`,
        typeof item?.source_start_frame === "number" && `素材入点 ${item.source_start_frame} 帧`,
        typeof item?.volume === "number" && `音量 ${Math.round(item.volume * 100)}%`,
        typeof item?.fade_in_frames === "number" && `淡入 ${item.fade_in_frames} 帧`,
        typeof item?.fade_out_frames === "number" && `淡出 ${item.fade_out_frames} 帧`,
        typeof edit?.from_frame === "number" && `起始帧 ${edit.from_frame}`,
        typeof edit?.duration_frames === "number" && `时长 ${edit.duration_frames} 帧`,
      ].filter(Boolean);
      const id = Array.isArray(ids) ? ids[index] : undefined;
      return {
        label: [action + kind, ...details].join(" · "),
        target: edit?.op !== "remove" && typeof id === "string" ? id : undefined,
      };
    });
  }
  if (name === "generate_materials") {
    const source = args.clip_range_params;
    const ranges = source && typeof source === "object" && "ranges" in source && Array.isArray(source.ranges)
      ? source.ranges.filter(r => Number.isFinite(r?.start) && Number.isFinite(r?.end))
        .map(r => `${formatTimecode(r.start)} – ${formatTimecode(r.end)}`)
      : [];
    return [{ label: ranges.length ? `录播选区：${ranges.join("、")}` : "生成素材并创建切片" }];
  }
  if (name === "prepare_rough_subtitles") {
    const receipt = call.writeReceipt;
    if (typeof receipt?.visible_cues !== "number") {
      return [{ label: call.error ? "字幕准备失败，工程仍保留" : "读取已有字幕，缺少时尝试本地识别" }];
    }
    const missing = Array.isArray(receipt.missing_material_ids) ? receipt.missing_material_ids.length : 0;
    const result = receipt.visible_cues ? `${receipt.visible_cues} 条可见字幕` : "尚未取得可用对白";
    return [{ label: [
      result,
      typeof receipt.local_cues === "number" && receipt.local_cues > 0 && `本地识别 ${receipt.local_cues} 条，需校对`,
      missing > 0 && `${missing} 个素材有片段缺少字幕`,
    ].filter(Boolean).join(" · ") }];
  }
  if (name === "cut_project_ranges" && Array.isArray(args.ranges)) {
    const op = args.mode === "keep" ? "按顺序保留" : args.mode === "remove" ? "删除并衔接" : "按边界分割";
    const label = `${op} ${args.ranges.length} 个区间`;
    // Output clips and input ranges are not 1:1, particularly for remove.
    return Array.isArray(ids) && ids.length ? ids.map((id, i) => ({
      label: `${i === 0 ? `${label} · ` : ""}主轨第 ${i + 1} 段`,
      target: typeof id === "string" ? id : undefined,
    })) : [{ label }];
  }
  if (name === "highlight_danmu" && Array.isArray(args.comment_ids)) {
    return args.comment_ids.map((_, i) => ({
      label: `突出观众弹幕 · 第 ${i + 1} 条`,
      target: Array.isArray(ids) && typeof ids[i] === "string" ? ids[i] : undefined,
    }));
  }
  if (name === "set_project_clips" && Array.isArray(args.clips)) {
    return [{ label: `替换主轨 · ${args.clips.length} 个片段` }];
  }
  if (name === "import_project_subtitles" && typeof call.writeReceipt?.imported_cues === "number") {
    const count = call.writeReceipt.imported_cues;
    return [{
      label: count ? `导入 ${count} 条素材字幕` : "没有新增字幕",
      target: count && typeof args.clip_id === "string" ? args.clip_id : undefined,
    }];
  }
  if (name === "update_project_info" && typeof args.title === "string") {
    return [{ label: `修改标题为「${args.title}」` }];
  }
  if (name === "update_project_output_settings") {
    const settings = args.render_settings as Record<string, unknown> | undefined;
    const output = [
      typeof args.danmu === "boolean" && (args.danmu ? "压制弹幕" : "不压制弹幕"),
      typeof settings?.resolution === "string" && (settings.resolution === "original" ? "原分辨率" : settings.resolution),
      typeof settings?.codec === "string" && settings.codec.toUpperCase(),
      typeof settings?.bitrate_kbps === "number" && `${settings.bitrate_kbps} kbps`,
    ].filter(Boolean);
    return [{ label: [toolLabel(name), ...output].join(" · ") }];
  }
  return [{ label: toolLabel(name) }];
}

/** A read can update a live edit, but never open an unrelated project. */
export function projectActivity(call: ToolCall, running: boolean, preview?: ProjectPreview, previous?: ProjectActivity | null): ProjectActivity | null {
  if (!call.executed) return null;
  const { name, args, writeReceipt: receipt } = call;
  if (["analyze_material_rhythm", "preview_project_frames", "get_project_composition"].includes(name)) {
    if (!previous?.projectId || previous.projectId !== args.id || previous.phase === "preview") return null;
    const sample = call.inspection;
    const operation = sample ? `${sample.page != null ? `连续抽查 ${sample.page + 1}/${sample.totalPages} 页` : "画面细查"} · ${sample.frames.length} 帧` : toolLabel(name);
    return {
      ...previous, callId: call.id, operation,
      phase: running ? "running" : call.error ? "failed" : "inspected",
      review: call.review ?? (sample && previous.review?.revision !== sample.revision ? undefined : previous.review),
      error: call.error ?? undefined,
    };
  }
  const creating = name === "create_project" || (name === "generate_materials" && args.create_project === true);
  const composition = ["cut_project_ranges", "highlight_danmu", "edit_project_composition"].includes(name);
  const preparing = name === "prepare_rough_subtitles";
  if (!creating && !composition && !preparing && !["set_project_clips", "import_project_subtitles", "update_project_info",
    "update_project_output_settings"].includes(name)) return null;

  const id = projectId(receipt?.project_id) ?? (creating ? null : projectId(args.id));
  const taskId = name === "generate_materials" && !id && typeof receipt?.task_id === "string"
    ? receipt.task_id : undefined;
  if (!id && !taskId && !(creating && (running || call.error))) return null;
  const dryRun = composition && args.dry_run !== false;
  const phase = call.error ? "failed" : running || taskId ? "running" : dryRun ? "preview" : "saved";
  const draft = phase === "preview" ? preview : undefined;
  return {
    callId: call.id, projectId: id, taskId, phase, operation: toolLabel(name), timedOut: receipt?.status === "unknown",
    review: phase === "saved" ? call.review : undefined,
    changes: changesFor(call, draft?.editedIds ?? receipt?.edited_ids),
    preview: draft?.timeline, error: call.error ?? undefined,
  };
}

/** A task can report success just before the worker attaches its result. */
export function projectTaskResult(activity: ProjectActivity, row: TaskRow): ProjectActivity | null {
  if (!activity.taskId || row.id !== activity.taskId) return null;
  if (row.status === "failed" || row.status === "cancelled") {
    return { ...activity, taskId: undefined, phase: "failed", error: row.message || "未能生成切片" };
  }
  if (row.status !== "success") return null;
  try {
    const id = projectId(JSON.parse(row.metadata)?.result?.project_id);
    return id ? { ...activity, taskId: undefined, projectId: id, phase: "saved" } : null;
  } catch {
    return null;
  }
}
