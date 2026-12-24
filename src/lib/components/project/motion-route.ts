import { themes } from "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json";

interface Point { x: number; y: number }

export interface Route {
  points: (Point & { label?: string; at?: number })[];
  curve?: "smooth" | "straight";
  marker?: "packet" | "dot" | "arrow";
  trail?: boolean;
  glow?: boolean;
}

export function validRoute(route: Route): boolean {
  if (!route || !Array.isArray(route.points) || route.points.length < 2 || route.points.length > 8
    || Object.keys(route).some(k => !["points", "curve", "marker", "trail", "glow"].includes(k))
    || (route.curve !== undefined && !["smooth", "straight"].includes(route.curve))
    || (route.marker !== undefined && !["packet", "dot", "arrow"].includes(route.marker))
    || (route.trail !== undefined && typeof route.trail !== "boolean")
    || (route.glow !== undefined && typeof route.glow !== "boolean")) return false;

  const coord = (n: number) => Number.isFinite(n) && n >= 40 && n <= 960;
  const timed = route.points[0]?.at !== undefined;
  let previous = -1;
  for (const point of route.points) {
    if (!point || !coord(point.x) || !coord(point.y)
      || Object.keys(point).some(k => !["x", "y", "label", "at"].includes(k))) return false;
    const { label, at } = point;
    if (label !== undefined && (typeof label !== "string" || !label.trim() || [...label].length > 8
      || /[\u0000-\u001f\u007f-\u009f\ud800-\udfff\u2028\u2029]/u.test(label))) return false;
    if (at !== undefined) {
      if (!timed || !Number.isFinite(at) || at <= previous) return false;
      previous = at;
    } else if (timed) return false;
  }
  return !timed || (route.points[0].at === 0 && previous === 1);
}

// Mirror cover/motion/route.rs. The same chords drive drawing, distance, heading
// and label clearance; native and preview don't depend on different path metrics.
const steps = 48;
interface Sample extends Point { d: number }
const distance = (a: Point, b: Point) => Math.hypot(b.x - a.x, b.y - a.y);
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

function track({ points, curve }: Route) {
  const straight = curve === "straight" || points.length === 2;
  // Limit each cubic handle to a third of the shorter adjacent leg. Mirrored
  // handles stay inside the viewport even at sharp turns along its edges.
  const handles = points.map((p, i) => {
    const a = points[i - 1] ?? p, b = points[i + 1] ?? p;
    const left = distance(a, p), right = distance(p, b);
    const k = !i || i === points.length - 1 ? 1 / 3 : Math.min(left, right) / (3 * (left + right || 1));
    const limit = (v: number, delta: number) => {
      const room = Math.min(v - 40, 960 - v);
      return clamp(delta * k, -room, room);
    };
    return { x: limit(p.x, b.x - a.x), y: limit(p.y, b.y - a.y) };
  });
  const samples: Sample[] = [{ x: points[0].x, y: points[0].y, d: 0 }];
  for (let i = 1; i < points.length; i++) {
    const a = points[i - 1], b = points[i];
    for (let j = 1; j <= steps; j++) {
      const u = j / steps, v = 1 - u;
      function axis(key: keyof Point) {
        if (j === steps) return b[key];
        const delta = b[key] - a[key];
        if (straight) return a[key] + u * delta;
        return a[key] + u * u * (1 + 2 * v) * delta
          + 3 * u * v * (v * handles[i - 1][key] - u * handles[i][key]);
      }
      const p = { x: axis("x"), y: axis("y") };
      const last = samples[samples.length - 1];
      samples.push({ ...p, d: last.d + distance(last, p) });
    }
  }
  return samples;
}

function distanceAt(points: Route["points"], samples: Sample[], t: number) {
  const i = points.findIndex(p => p.at !== undefined && p.at >= t);
  if (i === -1) return t * samples[samples.length - 1].d;
  if (i === 0 || t === points[i].at) return samples[i * steps].d;
  const start = points[i - 1].at!, end = points[i].at!;
  const a = samples[(i - 1) * steps].d, b = samples[i * steps].d;
  return a + (b - a) * ((t - start) / (end - start));
}

function locate(samples: Sample[], d: number) {
  const i = samples.findIndex(p => p.d > 0 && p.d >= d);
  if (i < 0) return { ...samples[samples.length - 1], angle: 0, i: samples.length };
  const a = samples[i - 1], b = samples[i];
  const u = (d - a.d) / (b.d - a.d);
  return {
    x: a.x + u * (b.x - a.x), y: a.y + u * (b.y - a.y),
    angle: Math.atan2(b.y - a.y, b.x - a.x), i,
  };
}

interface Label extends Point { half: number }

// Choose a stable position from the entire track, never the moving prefix.
function placeLabel(p: Point, half: number, samples: Sample[], placed: Label[], extra: number) {
  let best = Infinity, label: Label;
  const gap = 78 + extra;
  for (const [dx, dy] of [[0, -gap], [0, gap], [half + 45, 0], [-half - 45, 0],
    [half + 16, -gap], [-half - 16, -gap], [half + 16, gap], [-half - 16, gap], [0, -154], [0, 154]]) {
    const x = clamp(p.x + dx, half + 10, 990 - half), y = clamp(p.y + dy, 42 + extra, 958 - extra);
    let cost = Math.hypot(x - p.x, y - p.y);
    for (const q of placed) {
      if (Math.abs(x - q.x) < half + q.half + 8 && Math.abs(y - q.y) < 72 + 2 * extra) cost += 10000;
    }
    samples.forEach((q, i) => {
      if (Math.abs(x - q.x) < half + 38 && Math.abs(y - q.y) < 70 + extra) cost += i % steps ? 100 : 10000;
    });
    if (cost < best) {
      label = { x, y, half };
      best = cost;
    }
  }
  return label!;
}

export function drawRoute(ctx: CanvasRenderingContext2D, route: Route, t: number, theme: string, panel = false) {
  if (!validRoute(route) || !Number.isFinite(t)) return;
  t = clamp(t, 0, 1);
  const { background, accent, muted, ink } = themes[theme === "paper" || theme === "signal" ? theme : "orbit"];
  const samples = track(route), d = distanceAt(route.points, samples, t);
  const head = locate(samples, d);
  const opacity = ctx.globalAlpha;
  function fill(path: Path2D, color: string | CanvasGradient, alpha = 1) {
    ctx.globalAlpha = opacity * alpha;
    ctx.fillStyle = color;
    ctx.fill(path);
  }
  function stroke(path: Path2D, color: string, width: number, alpha = 1) {
    ctx.globalAlpha = opacity * alpha;
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.stroke(path);
  }
  function disc({ x, y }: Point, r: number) {
    const path = new Path2D();
    path.arc(x, y, r, 0, Math.PI * 2);
    return path;
  }
  ctx.save();
  ctx.lineCap = ctx.lineJoin = "round";
  const guide = new Path2D(), progress = new Path2D();
  guide.moveTo(samples[0].x, samples[0].y);
  progress.moveTo(samples[0].x, samples[0].y);
  for (let i = 1; i < samples.length; i++) {
    const { x, y } = samples[i];
    guide.lineTo(x, y);
    if (i < head.i) progress.lineTo(x, y);
  }
  ctx.setLineDash([11, 15]);
  stroke(guide, muted, 5, 0.65);
  ctx.setLineDash([]);
  if (d > 0) {
    progress.lineTo(head.x, head.y);
    if (route.glow !== false) {
      stroke(progress, accent, 34, 0.08);
      stroke(progress, accent, 22, 0.16);
    }
    stroke(progress, background, 15);
    stroke(progress, accent, 10);
    if (route.trail !== false) {
      for (let i = 1; i <= 4 && d > 32 + i * 23; i++) {
        const p = locate(samples, d - 32 - i * 23);
        fill(disc(p, 13 - i * 1.6), accent, 1 - i * 0.12);
        fill(disc(p, 8 - i), ink, 1 - i * 0.16);
      }
    }
  }

  const placed: Label[] = [];
  const compact = panel && route.points.length <= 4 && route.points.every(p => [...(p.label ?? "")].length <= 4);
  const extra = compact ? 22 : 0;
  ctx.font = `bold ${compact ? 80 : 42}px "PingFang SC","Microsoft YaHei","Noto Sans CJK SC",sans-serif`;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  route.points.forEach((p, i) => {
    const reached = p.at !== undefined ? p.at <= t : samples[i * steps].d <= d;
    fill(disc(p, 24), background);
    stroke(disc(p, 19), reached ? accent : muted, reached ? 6 : 4, reached ? 1 : 0.8);
    fill(disc(p, reached ? 10 : 5), reached ? accent : muted);
    if (!p.label) return;
    const half = Math.min(168, ctx.measureText(p.label).width / 2) + 16;
    const pos = placeLabel(p, half, samples, placed, extra);
    placed.push(pos);
    const plate = new Path2D();
    plate.roundRect(pos.x - half, pos.y - 32 - extra, 2 * half, 64 + 2 * extra, 12);
    fill(plate, background, 0.96);
    ctx.globalAlpha = opacity;
    ctx.fillStyle = reached ? ink : muted;
    ctx.fillText(p.label, pos.x, pos.y, 336);
  });

  ctx.translate(head.x, head.y);
  ctx.rotate(head.angle);
  if (route.glow !== false) {
    const glow = ctx.createRadialGradient(0, 0, 15, 0, 0, 40);
    glow.addColorStop(0, accent);
    glow.addColorStop(1, accent + "00");
    fill(disc({ x: 0, y: 0 }, 40), glow, 0.75);
  }
  const gradient = ctx.createLinearGradient(0, -20, 0, 16);
  gradient.addColorStop(0, ink);
  gradient.addColorStop(1, accent);
  const shape = new Path2D();
  if (route.marker === "arrow") {
    shape.moveTo(34, 0);
    shape.lineTo(-23, -24);
    shape.lineTo(-13, 0);
    shape.lineTo(-23, 24);
    shape.closePath();
  } else if (route.marker === "dot") {
    shape.arc(0, 0, 20, 0, Math.PI * 2);
  } else {
    shape.roundRect(-28, -19, 56, 38, 10);
  }
  stroke(shape, background, 9);
  fill(shape, gradient);
  if (!route.marker || route.marker === "packet") {
    const chevrons = new Path2D("M-13 -9L-4 0L-13 9M4 -9L13 0L4 9");
    stroke(chevrons, background, 5);
  }
  ctx.restore();
}
