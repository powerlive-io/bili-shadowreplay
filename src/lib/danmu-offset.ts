const offsetKey = (liveId: string) => `local_offset:${liveId}`;

/** Restore whole seconds for playback and the integer ClipRangeParams.local_offset. */
export function readDanmuOffset(storage: Storage, liveId: string): number {
  return parseInt(storage.getItem(offsetKey(liveId)) || "0", 10) || 0;
}

export function saveDanmuOffset(storage: Storage, liveId: string, offset: number) {
  storage.setItem(offsetKey(liveId), offset.toString());
}
