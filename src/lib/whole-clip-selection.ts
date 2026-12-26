import type { RecordItem } from "./db";
import { archiveFilesAvailable } from "./recording-storage";

export interface WholeClipSnapshot {
  rows: RecordItem[];
  available: ReadonlyMap<string, RecordItem>;
  selectedLiveIds: string[];
}

export function selectAllAvailable(available: ReadonlyMap<string, RecordItem>) {
  // The index is built in chronological order, independent of manual selection.
  return [...available.keys()];
}

export function buildWholeClipSnapshot(records: readonly RecordItem[], previous: WholeClipSnapshot | null) {
  const rows = [...records].sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at));
  const available = new Map<string, RecordItem>();
  for (const item of rows) {
    if (archiveFilesAvailable(item)) available.set(item.live_id, item);
  }

  // An empty selection is intentional; only the first snapshot defaults to all.
  const selectedLiveIds = previous === null
    ? selectAllAvailable(available)
    : previous.selectedLiveIds.filter(id => available.has(id));
  return {
    snapshot: { rows, available, selectedLiveIds },
    selectionReduced: previous !== null && selectedLiveIds.length < previous.selectedLiveIds.length,
  };
}

export function toggleWholeClipSelection(
  { available, selectedLiveIds }: WholeClipSnapshot,
  liveId: string,
  checked: boolean,
) {
  if (!checked) return selectedLiveIds.filter(id => id !== liveId);
  if (!available.has(liveId) || selectedLiveIds.includes(liveId)) return selectedLiveIds;
  return [...selectedLiveIds, liveId];
}
