import type { RecordItem } from "../../db";
import type { RecorderStatus } from "../../interface";
import { archiveFilesAvailable, archiveStorageLabel } from "../../recording-storage";
import { liveRoomUrl, platformLabel } from "../../platform";
import { formatSize } from "../../size-format";
import { formatTimecode } from "../../time-format";

export type CatalogRef =
  | { kind: "archive"; roomId: string; liveId: string }
  | { kind: "material" | "project"; id: number }
  | { kind: "room"; platform: string; roomId: string };

export const labels = { archive: "录播", material: "素材", project: "切片", room: "直播间" };

export interface CatalogEntry {
  title: string;
  details: [label: string, value: string, selfDescribing?: boolean][];
  cover: string;
  duration?: string;
  status?: { text: string; recording: boolean };
  unavailable?: string;
  action?: { label: string; open: () => Promise<unknown> };
}

type MediaListItem = { id: number; title: string; cover: string; duration: number } & (
  | { kind: "material"; room_id: string; size: number }
  | { kind: "project"; clip_count: number; updated_at: string }
);

// The model supplies identifiers, never asset paths, window URLs or commands.
function identifier(value: unknown): value is string {
  return typeof value === "string" && /^[@\p{L}\p{N}_.-]{1,160}$/u.test(value) && value !== "." && value !== "..";
}

function relativeCover(path: string) {
  const parts = path?.replaceAll("\\", "/").split("/");
  if (!parts?.length || parts.some(part => !part || part === "." || part === ".." || part.includes(":"))) return "";
  return parts.join("/");
}

export async function resolveCatalogEntry(ref: CatalogRef): Promise<CatalogEntry> {
  const { invoke, get_static_url, platformImageSrc, open } = await import("../../invoker");
  const missing = () => new Error(`${labels[ref.kind]}记录不可用`);
  // A missing cover (or unavailable static server) must not disable the player/editor.
  const coverUrl = (base: string, path: string) => get_static_url(base, path).catch(() => "");
  if (ref.kind === "archive") {
    const { roomId, liveId } = ref;
    if (!identifier(roomId) || !identifier(liveId)) throw missing();
    const row = await invoke<RecordItem>("get_agent_archive", { roomId, liveId });
    if (row?.room_id !== roomId || row.live_id !== liveId || !identifier(row.platform)) throw missing();
    const available = archiveFilesAvailable(row);
    return {
      title: row.title || "未命名录播",
      details: [["直播间", `${platformLabel(row.platform)} ${roomId}`], ["录制日期", row.created_at.slice(0, 10)]],
      duration: formatTimecode(row.length, 0),
      cover: available ? await coverUrl("cache", `${row.platform}/${roomId}/${liveId}/cover.jpg`) : "",
      unavailable: available ? undefined : archiveStorageLabel(row),
      action: available ? { label: "打开录播", open: () => invoke("open_live", { platform: row.platform, roomId, liveId }) } : undefined,
    };
  }
  if (ref.kind === "room") {
    const { platform, roomId } = ref;
    if (!identifier(platform) || !identifier(roomId)) throw missing();
    const info = await invoke<RecorderStatus>("get_recorder_status", { platform, roomId });
    const room = info?.recorder;
    if (room?.room_info?.room_id !== roomId || room.room_info.platform !== platform) throw missing();
    const cover = room.room_info.room_cover || room.user_info.user_avatar;
    const url = liveRoomUrl(platform, roomId);
    return {
      title: room.room_info.room_title || room.user_info.user_name || roomId,
      details: [["主播", room.user_info.user_name], ["直播间", `${platformLabel(platform)} ${roomId}`]],
      status: { text: room.recording ? "录制中" : room.room_info.status ? "直播中" : "未开播", recording: room.recording },
      cover: cover ? await platformImageSrc(cover) : "",
      action: room.recording && identifier(room.live_id) && info.current_record?.storage_available !== false
        ? { label: "查看录制", open: () => invoke("open_live", { platform, roomId, liveId: room.live_id }) }
        : url?.startsWith("https://") ? { label: "进入直播间", open: () => open(url) } : undefined,
    };
  }
  const { id } = ref;
  if (!Number.isSafeInteger(id) || id < 1) throw missing();
  const row = await invoke<MediaListItem>("get_media_list_item", { kind: ref.kind, id });
  if (row?.id !== id || row.kind !== ref.kind) throw missing();
  const path = relativeCover(row.cover);
  return {
    title: row.title || `未命名${labels[row.kind]}`,
    details: row.kind === "material"
      ? [["素材编号", `#${id}`, true], ["大小", formatSize(row.size), true], ["房间", row.room_id]]
      : [["工程编号", `#${id}`, true], ["片段", `${row.clip_count} 段`, true], ["最近编辑", row.updated_at.slice(0, 10)]],
    duration: formatTimecode(row.duration, 0),
    cover: path ? await coverUrl("output", path) : "",
    action: row.kind === "material"
      ? { label: "预览素材", open: () => invoke("open_clip", { videoId: id }) }
      : { label: "打开工程", open: () => invoke("open_project", { projectId: id }) },
  };
}
