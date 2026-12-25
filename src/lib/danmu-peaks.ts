import type { HeatPoint } from "./live-preview-perf";

export type TimeRange = { start: number; end: number };

export type DanmuPeak = TimeRange & {
  count: number;
  /** Whether a similar range already exists in the selection list. */
  exists: boolean;
};

export type DanmuPeakDetection = {
  peaks: DanmuPeak[];
  heatPoints: HeatPoint[];
  heatThreshold: number;
};

const DENSITY_WINDOW_MS = 30_000;
const STEP_MS = 5_000;
const WINDOW_BUCKETS = Math.ceil(DENSITY_WINDOW_MS / STEP_MS);
const RANGE_SIMILARITY_TOLERANCE_SEC = 5;

export function isRangeSimilar(
  r1: TimeRange,
  r2: TimeRange,
  tolerance: number = RANGE_SIMILARITY_TOLERANCE_SEC,
): boolean {
  return (
    Math.abs(r1.start - r2.start) < tolerance &&
    Math.abs(r1.end - r2.end) < tolerance
  );
}

const emptyDetection = (): DanmuPeakDetection => ({
  peaks: [],
  heatPoints: [],
  heatThreshold: 0,
});

type DensityPoint = { center: number; count: number };

/** 5-second step buckets summed into a 30-second rolling window. */
function buildDensity(
  records: readonly { ts: number }[],
): { points: DensityPoint[]; minTs: number } | null {
  let minTs = records[0].ts;
  let maxTs = records[0].ts;
  for (const record of records) {
    if (record.ts < minTs) minTs = record.ts;
    if (record.ts > maxTs) maxTs = record.ts;
  }

  const totalBuckets = Math.ceil((maxTs - minTs) / STEP_MS) + 1;
  if (totalBuckets < WINDOW_BUCKETS) return null;

  const histogram = new Array<number>(totalBuckets).fill(0);
  for (const record of records) {
    histogram[Math.floor((record.ts - minTs) / STEP_MS)]++;
  }

  const points: DensityPoint[] = [];
  let windowSum = histogram
    .slice(0, WINDOW_BUCKETS)
    .reduce((sum, count) => sum + count, 0);
  for (let i = 0; i + WINDOW_BUCKETS <= totalBuckets; i++) {
    points.push({
      center: minTs + (i + WINDOW_BUCKETS / 2) * STEP_MS,
      count: windowSum,
    });
    if (i + WINDOW_BUCKETS < totalBuckets) {
      windowSum += histogram[i + WINDOW_BUCKETS] - histogram[i];
    }
  }
  return { points, minTs };
}

export function detectDanmuPeaks(
  records: readonly { ts: number }[],
  options: {
    thresholdPercent: number;
    globalOffsetSec: number;
    ranges: readonly TimeRange[];
  },
): DanmuPeakDetection {
  if (records.length === 0) return emptyDetection();
  const built = buildDensity(records);
  if (!built) return emptyDetection();
  const { points: density, minTs } = built;
  const n = density.length;

  const mean = density.reduce((sum, point) => sum + point.count, 0) / n;
  const variance =
    density.reduce((sum, point) => sum + (point.count - mean) ** 2, 0) / n;
  const maxDensity = density.reduce(
    (maximum, point) => Math.max(maximum, point.count),
    0,
  );
  const effectiveThreshold =
    maxDensity * (Math.min(100, Math.max(0, options.thresholdPercent)) / 100);
  const recordingOffsetMs =
    options.globalOffsetSec > 0 ? options.globalOffsetSec * 1000 : minTs;

  // A core window is above the threshold and non-zero; core windows are always
  // strictly above the expansion baseline, so each maximal run of windows above
  // the baseline belongs to a peak exactly when it contains a core window.
  const isCore = (count: number) => count > 0 && count >= effectiveThreshold;
  const expansionBaseline = Math.min(
    mean + 0.5 * Math.sqrt(variance),
    effectiveThreshold * 0.8,
  );

  const levels: HeatPoint["level"][] = new Array(n).fill("normal");
  const peaks: DanmuPeak[] = [];
  const halfStepMs = STEP_MS / 2;
  let index = 0;
  while (index < n) {
    if (!(density[index].count > expansionBaseline)) {
      index++;
      continue;
    }
    const startIndex = index;
    let hasCore = false;
    while (index < n && density[index].count > expansionBaseline) {
      if (isCore(density[index].count)) hasCore = true;
      index++;
    }
    const endIndex = index - 1;
    if (!hasCore) continue;

    for (let i = startIndex; i <= endIndex; i++) {
      levels[i] = isCore(density[i].count) ? "core" : "extension";
    }
    const start = Math.max(
      0,
      (density[startIndex].center - halfStepMs - recordingOffsetMs) / 1000,
    );
    const end =
      (density[endIndex].center + halfStepMs - recordingOffsetMs) / 1000;
    if (end <= start) continue;

    let count = 0;
    for (let i = startIndex; i <= endIndex; i++) {
      count = Math.max(count, density[i].count);
    }
    peaks.push({
      start,
      end,
      count,
      exists: options.ranges.some((range) =>
        isRangeSimilar(range, { start, end }),
      ),
    });
  }

  const heatPoints: HeatPoint[] = density.map((point, pointIndex) => ({
    time: (point.center - recordingOffsetMs) / 1000,
    count: point.count,
    level: levels[pointIndex],
  }));

  return { peaks, heatPoints, heatThreshold: effectiveThreshold };
}
