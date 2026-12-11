// A compositor callback can span several source frames (e.g. during startup or
// on a slower display). Prefer the shorter, recurring intervals over such gaps.
export function estimateFrameDuration(samples: readonly number[]): number {
  const sorted = [...samples].sort((a, b) => a - b);
  const typical = sorted[Math.floor(sorted.length / 4)];
  const cluster = sorted.filter(delta => Math.abs(delta - typical) <= typical * 0.1);
  return cluster.reduce((sum, delta) => sum + delta, 0) / cluster.length;
}

/** TS packets arrive in decode order. Reorder their 90 kHz presentation
 * timestamps before measuring a frame, rather than mistaking a B-frame group
 * for a single frame. No playback or additional network request is needed. */
export function tsFrameDuration(packets: readonly { pts: number | null }[]): number | undefined {
  const pts = packets.map(packet => packet.pts).filter((t): t is number => t !== null && Number.isFinite(t))
    .sort((a, b) => a - b);
  const intervals: number[] = [];
  for (let i = 1; i < pts.length; i++) {
    const seconds = (pts[i] - pts[i - 1]) / 90_000;
    if (seconds >= 1 / 240 && seconds <= 1 / 5) intervals.push(seconds);
  }
  return intervals.length >= 3 ? estimateFrameDuration(intervals) : undefined;
}

export function frameStepSeconds(trackRate: number | undefined, measured?: number): number {
  const fps = Number(trackRate);
  if (!(fps >= 5 && fps <= 240)) return measured ?? 1 / 30;
  const declared = 1 / fps;
  // Shaka can infer a TS track's FPS from just two out-of-order packet PTS.
  // Conversely, presentation can skip frames even on a healthy 60 fps track.
  return measured && measured < declared * 0.9 ? measured : declared;
}
