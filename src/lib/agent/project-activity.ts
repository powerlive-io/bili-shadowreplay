import type { TaskRow } from "../db";
import type { ClipReview, ToolCall } from "./messages";
import type { ProjectPreview } from "./stream";
import callouts from "../components/cover/callouts.json";
import templates from "../../../src-tauri/crates/native-overlay/src/graphic-templates.json";
import { formatTimecode } from "../time-format";
import { subtitleImportLabel, toolLabel } from "./tool-label";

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
  inspection?: ToolCall["inspection"];
  timedOut?: boolean;
  changes: ProjectChange[];
  preview?: string;
  error?: string;
}

function projectId(value: unknown) {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : null;
}

const kinds = new Map([
  ["clip", "主轨片段"], ["text", "文字"], ["sticker", "贴纸"], ["callout", "局部强调"],
  ["video", "画中画"], ["audio", "音频"], ["subtitle", "字幕"], ["zoom", "局部放大"],
  ["spotlight", "聚光灯"], ["transition", "切点转场"],
  ["shape", "图形"], ["motion", "动态组件"], ["backdrop", "全屏底色"],
]);

const roles = new Map([
  ["title", "主标题"], ["kicker", "栏目名"], ["heading", "小标题"], ["note", "说明文字"],
  ["sticker", "装饰贴纸"], ["free", "自由排版"], ["card", "信息卡"],
]);

const shapes = new Map([["rect", "矩形"], ["ellipse", "椭圆"], ["line", "线条"]]);
const motionPresets = new Map([
  ["flight", "月地光路"], ["orbit", "卫星环绕"], ["prism", "棱镜分光"], ["counter", "计数器"],
]);
const transitions = new Map([["fade-to-black", "淡黑"], ["flash", "闪白"]]);
const animations = new Map([["pop", "弹入"], ["rise", "上浮"], ["reveal", "从左揭示"]]);

function storyChanges(args: ToolCall["args"]): ProjectChange[] | undefined {
  const story = (args.explain ?? args.story) as Record<string, unknown>;
  if (!Array.isArray(story?.scenes)) return;
  const changes = story.scenes.slice(0, 12).map((scene, i) => ({
    label: [
      `第 ${i + 1} 幕`, String(scene?.title ?? "").replace(/\n/g, " "), `${scene?.seconds} 秒`,
      scene?.group && "组件组", scene?.continue_motion && "延续动画", scene?.audio && `音频 #${scene.audio.audio_id}`,
    ].filter(Boolean).join(" · "),
  }));
  if (args.explain) changes.unshift({
    label: [
      `第 ${story.from_frame} 帧起`, Number.isInteger(story.frame_ref) && `定格第 ${story.frame_ref} 帧`, "保留原声与字幕",
    ].filter(Boolean).join(" · "),
  });
  return changes;
}

function graphicDetails(item: Record<string, any>) {
  const callout = item.kind === "callout";
  const { preset, motion, position, text, card } = item;
  return [
    roles.get(item.graphic_role),
    shapes.get(item.shape),
    motionPresets.get(preset),
    (preset === "group" || motion?.group) && "组件组",
    typeof item.tracking === "number" && `字距 ${item.tracking} em`,
    typeof motion?.seconds === "number" && `演示 ${motion.seconds} 秒`,
    callout && callouts.find(entry => entry.preset === preset)?.name,
    callout && Number.isFinite(position?.x) && Number.isFinite(position?.y) && `目标 (${position.x}, ${position.y})`,
    typeof text === "string" && `「${text}」`,
    typeof card?.detail === "string" && (card.detail ? `说明「${card.detail}」` : "移除说明"),
  ];
}

function motionDetails(item: Record<string, any>) {
  const { keyframes, playback_rate, emphasis, scale } = item;
  const callout = item.kind === "callout";
  const animation = keyframes?.length ? undefined : item.animation ?? (callout ? "pop" : undefined);
  return [
    Array.isArray(keyframes) && (keyframes.length ? `${keyframes.length} 个关键帧` : "清除关键帧"),
    typeof playback_rate === "number" && (playback_rate === 0 ? "静音定格" : `${playback_rate} 倍静音回放`),
    Number.isInteger(item.frame_ref) && `定格主轨第 ${item.frame_ref} 帧`,
    transitions.get(item.preset),
    typeof emphasis?.phrase === "string" && `强调「${emphasis.phrase}」`,
    emphasis === null && "取消强调",
    animation === "none" ? (callout ? "静止" : "取消动效") : animations.get(animation),
    typeof scale === "number" && (item.keep_visible ? `保护画面 · 最多 ${scale} 倍` : `${scale} 倍`),
    item.ease_in_frames > 0 && `推近 ${item.ease_in_frames} 帧`,
    item.ease_out_frames > 0 && `拉回 ${item.ease_out_frames} 帧`,
  ];
}

function mediaDetails(item: Record<string, unknown>) {
  return [
    typeof item.index === "number" && `移至第 ${item.index + 1} 段`,
    typeof item.source_start_frame === "number" && `素材入点 ${item.source_start_frame} 帧`,
    typeof item.volume === "number" && `音量 ${Math.round(item.volume * 100)}%`,
    typeof item.duck_db === "number" && (item.duck_db > 0 ? `对白时降低 ${item.duck_db} dB` : "关闭对白避让"),
    typeof item.fade_in_frames === "number" && `淡入 ${item.fade_in_frames} 帧`,
    typeof item.fade_out_frames === "number" && `淡出 ${item.fade_out_frames} 帧`,
  ];
}

function timingDetails(edit: Record<string, any>) {
  const subtitle = edit?.from_subtitle;
  const previous = edit?.from_edit;
  return [
    typeof edit?.from_frame === "number" && `起始帧 ${edit.from_frame}`,
    subtitle?.edge === "start" && "对白开始时",
    subtitle?.edge === "end" && "对白结束后",
    subtitle?.delay_frames > 0 && `延迟 ${subtitle.delay_frames} 帧`,
    Number.isInteger(previous?.index) && `跟随第 ${previous.index + 1} 项${previous.edge === "end" ? "结束" : "开始"}`,
    previous?.delay_frames > 0 && `延迟 ${previous.delay_frames} 帧`,
    typeof edit?.duration_frames === "number" && `时长 ${edit.duration_frames} 帧`,
  ];
}

function compositionChanges(args: ToolCall["args"], ids: unknown): ProjectChange[] {
  const edits = Array.isArray(args.edits) ? args.edits : [];
  const changes: ProjectChange[] = edits.map((edit, index) => {
    const item = edit?.item ?? {};
    const action = edit?.op === "add" ? "添加" : edit?.op === "remove" ? "移除" : "调整";
    const kind = kinds.get(item.kind) ?? "时间轴元素";
    const id = Array.isArray(ids) ? ids[index] : undefined;
    return {
      label: [
        action + kind, ...graphicDetails(item), ...motionDetails(item), ...mediaDetails(item), ...timingDetails(edit),
      ].filter(Boolean).join(" · "),
      target: edit?.op !== "remove" && typeof id === "string" ? id : undefined,
    };
  });
  if (typeof args.graphic_template === "string" && Object.prototype.hasOwnProperty.call(templates, args.graphic_template)) {
    const template = templates[args.graphic_template as keyof typeof templates];
    changes.unshift({ label: `全片版式 · ${template.label}` });
  }
  if (args.subtitle_style) changes.push({ label: "调整工程字幕样式" });
  return changes;
}

function changesFor(call: ToolCall, ids: unknown): ProjectChange[] {
  const { args, name } = call;
  if ((name === "create_project" && args.story) || (name === "edit_project_composition" && args.explain)) {
    const story = storyChanges(args);
    if (story) return story;
  }
  if (name === "edit_project_composition") return compositionChanges(args, ids);
  if (name === "generate_materials") {
    const source = args.clip_range_params;
    const ranges = source && typeof source === "object" && "ranges" in source && Array.isArray(source.ranges)
      ? source.ranges.filter(r => Number.isFinite(r?.start) && Number.isFinite(r?.end))
        .map(r => `${formatTimecode(r.start)} – ${formatTimecode(r.end)}`)
      : [];
    const changes = [{ label: ranges.length ? `录播选区：${ranges.join("、")}` : "生成素材并创建切片" }];
    if (Array.isArray(args.storyboard)) {
      for (const beat of args.storyboard) {
        if (Number.isFinite(beat?.at) && typeof beat?.purpose === "string") {
          changes.push({ label: `分镜计划 · ${formatTimecode(beat.at)} · ${beat.purpose}` });
        }
      }
    }
    return changes;
  }
  if (name === "prepare_rough_subtitles") {
    const receipt = call.writeReceipt;
    if (typeof receipt?.visible_cues !== "number") {
      return [{ label: call.error ? "字幕准备失败，工程仍保留" : "检查已有字幕和转写设置" }];
    }
    const missing = Array.isArray(receipt.missing_material_ids) ? receipt.missing_material_ids.length : 0;
    const result = receipt.visible_cues ? `${receipt.visible_cues} 条可见字幕` : "尚未取得可用对白";
    return [{ label: [
      result,
      typeof receipt.replaced_local_cues === "number" && receipt.replaced_local_cues > 0 && `替换 ${receipt.replaced_local_cues} 条未修改的离线草稿`,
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
      label: subtitleImportLabel(call.writeReceipt),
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
    const operation = sample ? `${sample.page != null ? `连续抽查 ${sample.page + 1}/${sample.totalPages} 页` : args.window ? "动作抽样" : "画面细查"} · ${sample.frames.length} 帧` : toolLabel(name);
    return {
      ...previous, callId: call.id, operation,
      phase: running ? "running" : call.error ? "failed" : "inspected",
      review: call.review ?? (sample && previous.review?.revision !== sample.revision ? undefined : previous.review),
      inspection: sample,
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
    callId: call.id, projectId: id, taskId, phase,
    operation: name === "create_project" && args.story ? "制作图文视频"
      : name === "edit_project_composition" && args.explain ? "叠加全屏图解" : toolLabel(name), timedOut: receipt?.status === "unknown",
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
