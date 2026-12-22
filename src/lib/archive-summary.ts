import type { SummaryHighlight } from "./db";

/** The summary dialog and automatic clipping must agree on usable highlights. */
export function parseSummaryHighlights(value: string | null | undefined): SummaryHighlight[] {
  if (!value) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(value);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) return [];

  const highlights: SummaryHighlight[] = [];
  for (const item of parsed) {
    if (typeof item?.title !== "string") continue;
    const { title, start_seconds, end_seconds, reason, excerpt } = item;
    if (!Number.isFinite(start_seconds) || !Number.isFinite(end_seconds)) continue;
    if (start_seconds < 0 || end_seconds <= start_seconds) continue;
    highlights.push({
      title, start_seconds, end_seconds,
      reason: typeof reason === "string" ? reason : "",
      excerpt: typeof excerpt === "string" ? excerpt : "",
    });
  }
  return highlights;
}
