import { drawRoute, validRoute, type Route } from "./motion-route";
import { drawChart, validChart, type Chart } from "./motion-chart";
import { drawSequence, validSequence, type Sequence } from "./motion-sequence";

export interface MotionGroup {
  layers: MotionLayer[];
}

export interface MotionLayer {
  x?: number;
  y?: number;
  size?: number;
  start?: number;
  end?: number;
  mask?: "circle" | "iris" | "wipe";
  blur?: number;
  route?: Route;
  chart?: Chart;
  sequence?: Sequence;
  group?: MotionGroup;
}

const keys = ["x", "y", "size", "start", "end", "mask", "blur", "route", "chart", "sequence", "group"];

/** Check stored/user-provided objects before recursing or allocating surfaces. */
export function validGroup(group: MotionGroup): boolean {
  let budget = 8;
  function check(value: MotionGroup, depth: number): boolean {
    if (depth > 3 || !Array.isArray(value?.layers) || Object.keys(value).length !== 1
      || !value.layers.length || value.layers.length > budget) return false;
    budget -= value.layers.length;
    return value.layers.every(layer => {
      if (!layer || !Object.keys(layer).every(key => keys.includes(key))) return false;
      const { x = 0, y = 0, size = 1000, start = 0, end = 1, mask, blur = 0, route, chart, sequence, group } = layer;
      if (![x, y, size, start, end, blur].every(Number.isFinite)
        || size < 100 || size > 1000 || x < 0 || y < 0 || x > 1000 - size || y > 1000 - size
        || start < 0 || start >= end || end > 1 || blur < 0 || blur > 16
        || (mask !== undefined && !["circle", "iris", "wipe"].includes(mask))
        || [route, chart, sequence, group].filter(v => v !== undefined).length !== 1) return false;
      if (route) return validRoute(route);
      if (chart) return validChart(chart);
      if (sequence) return validSequence(sequence);
      return check(group, depth + 1);
    });
  }
  return check(group, 1);
}

function drawContent(ctx: CanvasRenderingContext2D, layer: MotionLayer, t: number, theme: string, panel: boolean) {
  if (layer.route) drawRoute(ctx, layer.route, t, theme, panel);
  else if (layer.chart) drawChart(ctx, layer.chart, t, theme);
  else if (layer.sequence) drawSequence(ctx, layer.sequence, t, theme);
  else drawGroup(ctx, layer.group, t, theme, panel);
}

// Blur the composited child, not each of its individual strokes. Reuse one
// scratch canvas per active nesting level, never one per animation frame.
const buffers: HTMLCanvasElement[] = [];
function drawBlurred(ctx: CanvasRenderingContext2D, layer: MotionLayer, t: number, theme: string, panel: boolean) {
  const canvas = buffers.pop() ?? document.createElement("canvas");
  const { a, b } = ctx.getTransform();
  // WebViews without Canvas filters approximate defocus by downsampling.
  const pixels = "filter" in ctx ? Math.ceil(1000 * Math.hypot(a, b)) : Math.ceil(500 / layer.blur);
  canvas.width = canvas.height = Math.max(1, Math.min(1600, pixels));
  const buffer = canvas.getContext("2d");
  if (buffer) {
    buffer.scale(canvas.width / 1000, canvas.height / 1000);
    drawContent(buffer, layer, t, theme, panel);
    if ("filter" in ctx) ctx.filter = `blur(${layer.blur * Math.hypot(a, b)}px)`;
    ctx.drawImage(canvas, 0, 0, 1000, 1000);
  }
  buffers.push(canvas);
}

export function drawGroup(ctx: CanvasRenderingContext2D, group: MotionGroup, t: number, theme: string, panel = false) {
  for (const layer of group.layers) {
    const { x = 0, y = 0, size = 1000, start = 0, end = 1, mask } = layer;
    if (t < start) continue;
    const local = Math.min(1, (t - start) / (end - start));
    ctx.save();
    ctx.translate(x, y);
    ctx.scale(size / 1000, size / 1000);
    ctx.beginPath();
    ctx.rect(0, 0, mask === "wipe" ? 1000 * local : 1000, 1000);
    ctx.clip();
    if (mask === "circle" || mask === "iris") {
      ctx.beginPath();
      ctx.arc(500, 500, mask === "circle" ? 500 : 708 * local, 0, Math.PI * 2);
      ctx.clip();
    }
    if (layer.blur) drawBlurred(ctx, layer, local, theme, panel);
    else drawContent(ctx, layer, local, theme, panel);
    ctx.restore();
  }
}
