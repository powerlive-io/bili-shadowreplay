import type { Range } from "./interface";

const MERGE_TOLERANCE_SECONDS = 0.1;
const RANGE_CREATE_SPAN_SECONDS = 10;

/** Merged ranges and older selections can omit the flag. Only explicit false opts out. */
export function isRangeActive(range: Range): boolean {
  return range.activated !== false;
}

/** Playback shortcut times are kept at 10 ms precision. */
export function snapRangeTime(seconds: number): number {
  return parseFloat(seconds.toFixed(2));
}

/** Ranges within 0.1 s of each other count as adjacent when merging. */
function rangesOverlap(range1: Range, range2: Range): boolean {
  return !(
    range1.end < range2.start - MERGE_TOLERANCE_SECONDS ||
    range1.start > range2.end + MERGE_TOLERANCE_SECONDS
  );
}

/** Merging produces an implicitly active range without preserving the flag. */
function mergeRanges(range1: Range, range2: Range): Range {
  return {
    start: Math.min(range1.start, range2.start),
    end: Math.max(range1.end, range2.end),
  };
}

export function mergeOverlappingRanges(ranges: readonly Range[]): Range[] {
  if (ranges.length === 0) return [];
  const sorted = [...ranges].sort((a, b) => a.start - b.start);
  const merged: Range[] = [];
  let current = sorted[0];
  for (let i = 1; i < sorted.length; i++) {
    const next = sorted[i];
    if (rangesOverlap(current, next)) {
      current = mergeRanges(current, next);
    } else {
      merged.push(current);
      current = next;
    }
  }
  merged.push(current);
  return merged;
}

/** `[` creates a range from the playhead, falling back to the media tail. */
export function rangeStartingAt(time: number, total: number): Range {
  const end = Math.min(total, time + RANGE_CREATE_SPAN_SECONDS);
  const start =
    end - time > 0
      ? time
      : Math.max(0, total - RANGE_CREATE_SPAN_SECONDS);
  return { start, end: Math.max(start, end), activated: true };
}

/** `]` creates a range ending at the playhead. */
export function rangeEndingAt(time: number): Range {
  const start = Math.max(0, time - RANGE_CREATE_SPAN_SECONDS);
  return { start, end: Math.max(start, time), activated: true };
}

/** `N` creates a range from the playhead to the media end. */
export function rangeFromTimeToEnd(time: number, total: number): Range {
  return { start: time, end: total, activated: true };
}

/** Removes one range and keeps a valid neighbor selected. */
export function removeRangeAt(
  ranges: readonly Range[],
  index: number
): { ranges: Range[]; selectedIndex: number } {
  const remaining = ranges.filter((_, rangeIndex) => rangeIndex !== index);
  const selectedIndex =
    remaining.length === 0 ? -1 : Math.min(index, remaining.length - 1);
  return { ranges: remaining, selectedIndex };
}

/** Tab wraps forward; Shift+Tab wraps backward and treats no selection as before the first. */
export function cycleRangeIndex(
  current: number,
  length: number,
  backward: boolean
): number {
  if (length <= 0) return -1;
  if (backward) return current <= 0 ? length - 1 : current - 1;
  return (current + 1) % length;
}
