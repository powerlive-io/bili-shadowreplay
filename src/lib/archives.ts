import type { RecordItem } from "./db";
import { get_static_url, invoke } from "./invoker";
import { archiveCoverUrl } from "./recording-storage";
import { getStorageInitializationStatus } from "./storage-initialization";
import type { ArchiveViewMode } from "./stores/archive-view";

export type ArchiveSortField = "created_at" | "title" | "length" | "size" | "room_id";
export type ArchiveSortOrder = "asc" | "desc";
export type ArchiveRoom = { platform: string; room_id: string };

export function archiveRoomKey(room: ArchiveRoom): string {
  return `${room.platform}:${room.room_id}`;
}

export function archiveKey(record: ArchiveRoom & { live_id: string }): string {
  return `${archiveRoomKey(record)}:${record.live_id}`;
}

/** Resolve an open menu or dialog against the latest archive snapshot. */
export function findArchive(records: readonly RecordItem[], key: string | null): RecordItem | null {
  return key ? records.find((record) => archiveKey(record) === key) ?? null : null;
}

/** Room totals use every archive once, including progress newer than the archive snapshot. */
export function summarizeRoomArchives(
  records: readonly RecordItem[],
  room: ArchiveRoom,
  currentRecord: RecordItem | null = null,
): { count: number; length: number; size: number } {
  const unique = new Map<string, { length: number; size: number }>();
  const nonnegative = (value: number) => Number.isFinite(value) && value > 0 ? value : 0;
  function include(record: RecordItem) {
    if (record.platform !== room.platform || record.room_id !== room.room_id) return;
    const key = archiveKey(record);
    const previous = unique.get(key);
    unique.set(key, {
      length: Math.max(previous?.length ?? 0, nonnegative(record.length)),
      size: Math.max(previous?.size ?? 0, nonnegative(record.size)),
    });
  }
  for (const record of records) include(record);
  if (currentRecord) include(currentRecord);
  let length = 0, size = 0;
  for (const record of unique.values()) { length += record.length; size += record.size; }
  return { count: unique.size, length, size };
}

/** Stable sorting for both the full archive page and an individual room. */
export function sortArchives(records: RecordItem[], field: ArchiveSortField, order: ArchiveSortOrder): RecordItem[] {
  const value = (record: RecordItem) => field === "created_at"
    ? Date.parse(record.created_at) || 0
    : field === "title" ? record.title.toLocaleLowerCase() : record[field];
  return [...records].sort((a, b) => {
    const left = value(a);
    const right = value(b);
    const comparison = left < right ? -1 : left > right ? 1 : 0;
    return (comparison || archiveKey(a).localeCompare(archiveKey(b))) * (order === "asc" ? 1 : -1);
  });
}

/** Publish complete pages as they arrive, then return the full, deduplicated snapshot. */
export async function loadRoomArchives(
  room: ArchiveRoom | null,
  { active = () => true, onProgress, includeTiming = false }: {
    active?: () => boolean;
    onProgress?: (records: RecordItem[]) => void;
    includeTiming?: boolean;
  } = {},
): Promise<RecordItem[]> {
  const pageSize = 100;
  const records = new Map<string, RecordItem>();
  for (let offset = 0; active(); offset += pageSize) {
    const page = await invoke<RecordItem[]>("get_archives", {
      platform: room?.platform,
      roomId: room?.room_id ?? "",
      offset,
      limit: pageSize,
      ...(includeTiming ? { includeTiming: true } : {}),
    });
    if (!active()) return [];
    const before = records.size;
    for (const record of page) {
      if (!active()) return [];
      records.set(archiveKey(record), {
        ...record,
        cover: await archiveCoverUrl(record, get_static_url),
      });
    }
    if (!active()) return [];
    // Also stop if a server repeats a full page instead of honoring the offset.
    if (page.length < pageSize || records.size === before) break;
    onProgress?.([...records.values()]);
  }
  return [...records.values()];
}

export type ArchiveListState = {
  archives: RecordItem[];
  loading: boolean;
  loadError: string;
};

/** Run one archive list refresh: gate on storage initialization, stream the first
 * snapshot, and ignore results from a view that is no longer active. */
export async function loadArchiveList(
  state: ArchiveListState,
  view: ArchiveViewMode,
  active: () => boolean,
  room: ArchiveRoom | null | (() => ArchiveRoom | null),
  onRooms?: () => Promise<void> | void,
): Promise<void> {
  state.loading = true;
  let initializing = false;
  try {
    const status = await getStorageInitializationStatus();
    if (!active()) return;
    initializing = status.loading;
    if (status.error) {
      state.loadError = `存储元数据加载失败：${status.error}，请重启应用重试。`;
      return;
    }
    if (onRooms) await onRooms();
    if (!active()) return;
    const scope = typeof room === "function" ? room() : room;
    const records = await loadRoomArchives(scope, {
      active,
      includeTiming: view === "calendar" && !initializing,
      onProgress: state.archives.length ? undefined : rows => { state.archives = rows; },
    });
    if (!active()) return;
    state.archives = records;
    state.loadError = "";
  } catch (error) {
    if (active()) state.loadError = `录播记录加载失败：${String(error)}`;
  } finally {
    if (active()) state.loading = initializing;
  }
}
