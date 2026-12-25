import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const load = () => loadLibModule("danmu-peaks");

const records = (tsList) => tsList.map((ts) => ({ ts }));
const options = (extra = {}) => ({
  thresholdPercent: 80,
  globalOffsetSec: 0,
  ranges: [],
  ...extra,
});
const near = (actual, expected) =>
  assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} != ${expected}`);

test("empty input or a span shorter than the window yields no peaks", async () => {
  const { detectDanmuPeaks } = await load();
  assert.deepEqual(detectDanmuPeaks([], options()), {
    peaks: [],
    heatPoints: [],
    heatThreshold: 0,
  });
  for (const input of [[0], [0, 20_000], [0, 1_000, 20_000]]) {
    assert.deepEqual(detectDanmuPeaks(records(input), options()), {
      peaks: [],
      heatPoints: [],
      heatThreshold: 0,
    });
  }
});

test("a 25s span produces one 30s window and one peak at its midpoint", async () => {
  const { detectDanmuPeaks } = await load();
  const result = detectDanmuPeaks(records([0, 1_000, 25_000]), options());
  assert.equal(result.heatPoints.length, 1);
  assert.deepEqual(result.heatPoints[0], { time: 15, count: 3, level: "core" });
  near(result.heatThreshold, 2.4);
  assert.deepEqual(result.peaks, [
    { start: 12.5, end: 17.5, count: 3, exists: false },
  ]);
});

test("threshold percent is clamped and a zero percent still needs a non-zero count", async () => {
  const { detectDanmuPeaks } = await load();
  const input = records([0, 1_000, 25_000]);
  const atHundred = detectDanmuPeaks(input, options({ thresholdPercent: 100 }));
  near(atHundred.heatThreshold, 3);
  assert.equal(atHundred.peaks[0].count, 3);
  const aboveHundred = detectDanmuPeaks(input, options({ thresholdPercent: 250 }));
  assert.deepEqual(aboveHundred, atHundred);

  const atZero = detectDanmuPeaks(input, options({ thresholdPercent: 0 }));
  assert.equal(atZero.heatThreshold, 0);
  assert.equal(atZero.heatPoints[0].level, "core");

  const negative = detectDanmuPeaks(input, options({ thresholdPercent: -20 }));
  assert.deepEqual(negative, atZero);

  // At 0%, windows with no danmu stay out of both peaks and core levels.
  const sparse = detectDanmuPeaks(records([0, 60_000]), options({ thresholdPercent: 0 }));
  assert.deepEqual(
    sparse.heatPoints.map((point) => point.level),
    ["core", "normal", "normal", "normal", "normal", "normal", "normal", "core"],
  );
  assert.equal(sparse.peaks.length, 2);
});

test("extension levels follow the lower baseline and stop at the timeline end", async () => {
  const { detectDanmuPeaks } = await load();
  const result = detectDanmuPeaks(
    records([0, 10_000, 10_500, 11_000, 60_000]),
    options({ thresholdPercent: 100 }),
  );
  assert.deepEqual(
    result.heatPoints.map((point) => [point.time, point.count, point.level]),
    [
      [15, 4, "core"],
      [20, 3, "extension"],
      [25, 3, "extension"],
      [30, 0, "normal"],
      [35, 0, "normal"],
      [40, 0, "normal"],
      [45, 0, "normal"],
      [50, 1, "normal"],
    ],
  );
  assert.deepEqual(result.peaks, [
    { start: 12.5, end: 27.5, count: 4, exists: false },
  ]);
});

test("two core runs merge when their extensions fill the gap", async () => {
  const { detectDanmuPeaks } = await load();
  const input = [];
  // Bucket counts: 10, 18, 18, 18, 18, 18, 0, 28 (5s buckets, 30s windows).
  [10, 18, 18, 18, 18, 18, 0, 28].forEach((count, bucket) => {
    for (let i = 0; i < count; i++) input.push(bucket * 5_000);
  });
  const result = detectDanmuPeaks(
    records(input.sort((a, b) => a - b)),
    options({ thresholdPercent: 100 }),
  );
  assert.deepEqual(
    result.heatPoints.map((point) => point.level),
    ["core", "extension", "core"],
  );
  assert.deepEqual(result.peaks, [
    { start: 12.5, end: 27.5, count: 100, exists: false },
  ]);
});

test("an above-baseline run without a core window yields neither a peak nor levels", async () => {
  const { detectDanmuPeaks } = await load();
  const input = [];
  // Bucket 0 has 100 danmu (only window 0 is core), bucket 13 has 90
  // (only the last window sees it; 90 is above the baseline but below core).
  for (let i = 0; i < 100; i++) input.push(0);
  for (let i = 0; i < 90; i++) input.push(13 * 5_000);
  const result = detectDanmuPeaks(
    records(input.sort((a, b) => a - b)),
    options({ thresholdPercent: 100 }),
  );
  assert.equal(result.heatPoints.length, 9);
  assert.deepEqual(
    result.heatPoints.map((point) => [point.count, point.level]),
    [[100, "core"], ...Array.from({ length: 7 }, () => [0, "normal"]), [90, "normal"]],
  );
  assert.deepEqual(result.peaks, [
    { start: 12.5, end: 17.5, count: 100, exists: false },
  ]);
});

test("a NaN threshold terminates and leaves every window normal without peaks", async () => {
  const { detectDanmuPeaks } = await load();
  const result = detectDanmuPeaks(
    records([0, 1_000, 25_000]),
    options({ thresholdPercent: Number.NaN }),
  );
  assert.equal(result.heatPoints.length, 1);
  assert.equal(result.heatPoints[0].level, "normal");
  assert.ok(Number.isNaN(result.heatThreshold));
  assert.deepEqual(result.peaks, []);
});

test("global offset shifts peak times, clamps the start at zero, and drops past peaks", async () => {
  const { detectDanmuPeaks } = await load();
  const input = records([10_000, 10_000, 40_000]);
  const local = detectDanmuPeaks(input, options());
  assert.equal(local.heatPoints[0].time, 15);
  assert.deepEqual(local.peaks, [
    { start: 12.5, end: 17.5, count: 2, exists: false },
  ]);

  const shifted = detectDanmuPeaks(input, options({ globalOffsetSec: 15 }));
  assert.equal(shifted.heatPoints[0].time, 10);
  assert.deepEqual(shifted.peaks, [
    { start: 7.5, end: 12.5, count: 2, exists: false },
  ]);

  // A negative offset is ignored, matching the original `global_offset > 0` check.
  const negative = detectDanmuPeaks(input, options({ globalOffsetSec: -15 }));
  assert.deepEqual(negative, local);

  const gone = detectDanmuPeaks(input, options({ globalOffsetSec: 60 }));
  assert.deepEqual(gone.heatPoints[0], { time: -35, count: 2, level: "core" });
  assert.deepEqual(gone.peaks, []);
});

test("existing selection matches by start and end within a strict five second tolerance", async () => {
  const { detectDanmuPeaks, isRangeSimilar } = await load();
  assert.equal(isRangeSimilar({ start: 0, end: 30 }, { start: 4.999, end: 34.999 }), true);
  assert.equal(isRangeSimilar({ start: 0, end: 30 }, { start: 5, end: 30 }), false);
  assert.equal(isRangeSimilar({ start: 0, end: 30 }, { start: 0, end: 35 }), false);
  assert.equal(isRangeSimilar({ start: 0, end: 30 }, { start: 0, end: 30 }), true);

  const matched = detectDanmuPeaks(records([0, 1_000, 25_000]), options({
    ranges: [{ start: 10, end: 20 }],
  }));
  assert.equal(matched.peaks[0].exists, true);
  const unmatched = detectDanmuPeaks(records([0, 1_000, 25_000]), options({
    ranges: [{ start: 0, end: 20 }],
  }));
  assert.equal(unmatched.peaks[0].exists, false);
});
