import { writable } from "svelte/store";
import { invoke } from "./invoker";
import {
  default_profile,
  type Profile,
  type ProjectItem,
  type SubtitleStyle,
  type UploadItem,
  type UploadStatus,
  type UploadTarget,
  type VideoItem,
} from "./interface";
import { parseTimeline, projectCues, visibleSubtitles } from "./project-timeline";
import { buildSubtitleAss, loadSubtitleStyle } from "./subtitle-ass";
import type { ActiveTask } from "./task-progress";

/** A material or project another page asked to post. */
export interface UploadRequest {
  source: "material" | "project";
  id: number;
}

/** Set by other pages; the 投稿 page opens a draft for it and clears it. */
export const uploadRequest = writable<UploadRequest | null>(null);

export function requestUpload(source: UploadRequest["source"], id: number) {
  uploadRequest.set({ source, id });
}

/** What a new upload posts. */
export type UploadPick =
  | { source: "material"; item: VideoItem }
  | { source: "project"; item: ProjectItem }
  | { source: "file"; file: string };

function fileStem(path: string) {
  return (path.split(/[\\/]/).pop() ?? path).replace(/\.[^.]+$/, "");
}

function findDraft(uploads: UploadItem[], source: UploadRequest["source"], id: number) {
  return uploads.find((upload) =>
    upload.source === source && upload.source_id === id && isUploadEditable(upload),
  );
}

/** Only fetch the source for a new preview or to verify a missing source. */
export async function draftFromRequest({ source, id }: UploadRequest, getUploads: () => UploadItem[]) {
  const draft = findDraft(getUploads(), source, id);
  if (draft && draft.source_state !== "missing") return draft;
  const pick: UploadPick = source === "material"
    ? { source, item: await invoke<VideoItem>("get_video", { id }) }
    : { source, item: await invoke<ProjectItem>("get_project", { id }) };
  // A refresh may have brought in a draft while the source was loading.
  return draftUpload(pick, getUploads());
}

/**
 * The source's unposted draft among `uploads`, or a new one; a posted or
 * running upload of it is left as it is.
 */
export async function draftUpload(pick: UploadPick, uploads: UploadItem[]): Promise<UploadItem> {
  if (pick.source !== "file") {
    const draft = findDraft(uploads, pick.source, pick.item.id);
    if (draft) return draft;
  }
  const source = { source: pick.source, sourceId: pick.source === "file" ? 0 : pick.item.id,
    file: pick.source === "file" ? pick.file : "" };
  const profile = pick.source === "file" ? draftProfile("", fileStem(pick.file))
    : pick.source === "project" ? draftProfile(pick.item.room_id, pick.item.title, pick.item.profile)
    : draftProfile(pick.item.room_id, pick.item.title || fileStem(pick.item.file));
  return invoke<UploadItem>("preview_upload", { source, profile });
}

/** An upload's stored form, completed with the defaults it may lack. */
export function parseProfile(json: string): Profile {
  try {
    return { ...default_profile(), ...(json ? JSON.parse(json) : {}), videos: [] };
  } catch {
    return default_profile();
  }
}

export function targetBlocker(target?: UploadTarget) {
  if (target?.kind === "append" && !target.archive) return "请选择要追加分 P 的稿件";
  if (target?.kind === "season" && (!target.season || !target.section)) return "请选择合集和分组";
  return "";
}

/** Account-specific destinations belong to one draft, never its room or project. */
function withoutTarget({ target: _, ...profile }: Profile): Profile {
  return profile;
}

export function saveRoomTemplate(roomId: string, profile: Profile) {
  if (roomId) localStorage.setItem("profile-" + roomId, JSON.stringify(withoutTarget(profile)));
}

/**
 * The form of a new upload of `title`: the form saved with its project, or a
 * copy of the room's last one.
 */
export function draftProfile(roomId: string, title: string, saved = ""): Profile {
  if (saved) {
    const profile = withoutTarget(parseProfile(saved));
    return { ...profile, title: profile.title || title };
  }
  const template = roomId ? localStorage.getItem("profile-" + roomId) : null;
  const profile = template?.includes("videos") ? parseProfile(template) : default_profile();
  return { ...withoutTarget(profile), title, videos: [] };
}

/**
 * The subtitles of a project as its editor renders them at the project's frame
 * rate `fps`, or null without any.
 */
export function projectSubtitleAss(project: ProjectItem, fps: number): string | null {
  const timeline = parseTimeline(project.timeline);
  if (visibleSubtitles(timeline).length === 0) return null;
  const style =
    (timeline.subtitle_style as SubtitleStyle | null) ?? loadSubtitleStyle(project.room_id);
  return buildSubtitleAss(projectCues(timeline, fps), style);
}

export function uploadTitle(upload: UploadItem) {
  return parseProfile(upload.profile).title || "未命名投稿";
}

/** Drafts and failed attempts can be edited and reused for another attempt. */
export function isUploadEditable(upload: UploadItem) {
  return upload.status === "draft" || upload.status === "failed";
}

export function isUploadActive(upload: UploadItem) {
  return upload.status === "exporting" || upload.status === "posting" || upload.status === "submitting";
}

const statusLabels: Record<UploadStatus, string> = {
  draft: "草稿",
  exporting: "正在生成视频",
  posting: "正在准备投稿",
  submitting: "正在提交稿件",
  unconfirmed: "待确认",
  posted: "已投稿",
  failed: "投稿失败",
};

/** Index one newest-first snapshot, keeping the first usable message for each upload. */
export function createUploadStatusLabel(tasks: readonly ActiveTask[]) {
  const stages = new Map<number, string>();
  for (const task of tasks) {
    if (task.task_type !== "upload" && task.task_type !== "upload_procedure") continue;
    const stage = task.update?.content || task.message;
    if (!stage) continue;
    try {
      const id = JSON.parse(task.metadata)?.upload_id;
      if (typeof id === "number" && !stages.has(id)) stages.set(id, stage);
    } catch {
      // Older tasks may not have JSON metadata.
    }
  }
  return (upload: UploadItem) =>
    (isUploadActive(upload) && stages.get(upload.id)) || statusLabels[upload.status];
}

export const sourceLabels: Record<UploadItem["source"], string> = {
  material: "素材",
  project: "切片",
  file: "视频文件",
};

/** How the video to upload is found, for the source's current state. */
export function sourceDescription(
  upload: Pick<UploadItem, "source" | "source_state" | "danmu" | "danmu_embedded">,
) {
  if (upload.source_state === "missing") {
    return upload.source === "file" ? "视频文件已不存在，无法投稿。" : "来源已被删除，无法投稿。";
  }
  switch (upload.source) {
    case "material":
      return upload.source_state === "render"
        ? "投稿时为素材压制弹幕后生成视频。"
        : upload.danmu_embedded
          ? "直接使用素材的视频文件投稿，弹幕已压制在画面中。"
          : "直接使用素材的视频文件投稿。";
    case "file":
      return "直接使用选定的视频文件投稿。";
    default:
      if (upload.danmu_embedded) {
        return upload.source_state === "render"
          ? "投稿时按切片的时间轴生成视频，素材画面中已压制弹幕。"
          : "切片只包含一个完整素材，直接使用素材文件投稿，弹幕已压制在画面中。";
      }
      return upload.source_state === "render"
        ? `投稿时按切片的时间轴生成视频，${upload.danmu ? "压制弹幕" : "不压制弹幕"}。`
        : "切片只包含一个完整素材，直接使用素材文件投稿。";
  }
}
