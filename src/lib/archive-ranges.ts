import type { Range } from "./interface";

/** Merged ranges and older selections can omit the flag. Only explicit false opts out. */
export function isRangeActive(range: Range): boolean {
  return range.activated !== false;
}
