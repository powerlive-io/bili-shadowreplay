import { themes } from "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json";

export interface Chart {
  style: "bars" | "rank" | "line" | "progress" | "metrics";
  items: { label: string; value: number }[];
  unit?: string;
  max?: number;
}

function amount(n: number) {
  return Number.isFinite(n) && n >= 0 && n <= 99999 && Math.round(n * 100) / 100 === n;
}

function singleLine(s: string, limit: number) {
  return typeof s === "string" && [...s].length <= limit && !/[\p{Cc}\p{Cs}\u2028\u2029]/u.test(s);
}

export function validChart(chart: Chart): boolean {
  if (!chart || !Array.isArray(chart.items)
    || !Object.keys(chart).every(k => ["style", "items", "unit", "max"].includes(k))
    || (chart.unit !== undefined && !singleLine(chart.unit, 4))
    || (chart.max !== undefined && (!amount(chart.max) || chart.max === 0))) return false;
  const n = chart.items.length;
  switch (chart.style) {
    case "progress": if (n !== 1) return false; break;
    case "metrics": if (n < 1 || n > 4) return false; break;
    case "bars": case "rank": case "line": if (n < 2 || n > 6) return false; break;
    default: return false;
  }
  const limit = chart.max ?? (chart.style === "progress" ? 100 : 99999);
  for (const item of chart.items) {
    if (!item || !Object.keys(item).every(k => k === "label" || k === "value")
      || !singleLine(item.label, 8) || !item.label.trim() || !amount(item.value) || item.value > limit) return false;
  }
  return true;
}

// Keep in sync with cover/motion/chart.rs. Only ink is revealed; labels, figures
// and the scale are laid out from the final data even on the first frame.
export function drawChart(ctx: CanvasRenderingContext2D, chart: Chart, t: number, theme: string) {
  if (!validChart(chart)) return;
  const p = themes[theme === "paper" || theme === "signal" ? theme : "orbit"];
  const { style, items } = chart;
  const n = items.length;
  const unit = chart.unit?.trim() ?? "";
  const upper = chart.max ?? (style === "progress" ? 100 : Math.max(...items.map(item => item.value)));
  const scale = upper || 1; // The all-zero fallback is a divisor, not a data label.
  const opacity = ctx.globalAlpha;
  const time = Math.min(1, Math.max(0, t));
  function reveal(i = 0) {
    const delay = n === 1 ? 0 : 0.32 * i / (n - 1);
    const u = Math.max(0, Math.min(1, (time - delay) / (n === 1 ? 1 : 0.68)));
    return u * u * (3 - 2 * u);
  }
  function text(s: string, x: number, y: number, size: number, width: number,
    color = p.ink, align: CanvasTextAlign = "center") {
    ctx.save();
    ctx.font = `bold ${size}px "PingFang SC","Microsoft YaHei","Noto Sans CJK SC",sans-serif`;
    ctx.textAlign = align;
    ctx.textBaseline = "middle";
    ctx.fillStyle = color;
    ctx.globalAlpha = opacity;
    const fit = Math.min(1, width / (ctx.measureText(s).width || 1));
    ctx.translate(x, y);
    ctx.scale(fit, fit);
    ctx.fillText(s, 0, 0);
    ctx.restore();
  }
  function fill(path: Path2D, color: string, alpha = 1) {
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
  function rule(x: number, y: number, width: number, height: number, color: string, alpha: number) {
    ctx.globalAlpha = opacity * alpha;
    ctx.fillStyle = color;
    ctx.fillRect(x, y, width, height);
  }
  // Horizontal by default; rotate -90° for columns. Round only the data end.
  function bar(x: number, y: number, length: number, thickness: number, alpha: number, column = false) {
    if (length <= 0) return;
    const h = thickness / 2, r = Math.min(12, h, length);
    const d = new Path2D();
    d.moveTo(0, -h);
    d.lineTo(length - r, -h);
    d.quadraticCurveTo(length, -h, length, -h + r);
    d.lineTo(length, h - r);
    d.quadraticCurveTo(length, h, length - r, h);
    d.lineTo(0, h);
    d.closePath();
    ctx.save();
    ctx.translate(x, y);
    if (column) ctx.rotate(-Math.PI / 2);
    fill(d, p.accent, alpha);
    ctx.restore();
  }
  function plot() {
    const step = 928 / n;
    const x = (i: number) => style === "line" && n === 2 ? 200 + 600 * i : 36 + step * (i + 0.5);
    const y = (i: number) => 710 - 550 * items[i].value / scale;
    const range = upper ? `0 – ${upper} ${unit}`.trim() : unit;
    if (range) {
      rule(36, 64, 64, 12, p.accent, 1);
      text(range, 124, 70, 46, 830, p.muted, "left");
    }
    for (let i = 0; i <= 4; i++) {
      rule(36, 710 - 137.5 * i, 928, i ? 3 : 5, p.muted, i ? 0.18 : 0.54);
    }
    if (style === "line") {
      // Trace the actual polyline, not a spline that could invent extrema.
      const d = new Path2D();
      d.moveTo(x(0), y(0));
      for (let i = 1; i < n; i++) d.lineTo(x(i), y(i));
      ctx.save();
      const clip = new Path2D();
      clip.rect(0, 0, x(0) + (x(n - 1) - x(0)) * time, 1000);
      ctx.clip(clip);
      stroke(d, p.accent, 13);
      d.lineTo(x(n - 1), 710);
      d.lineTo(x(0), 710);
      d.closePath();
      fill(d, p.accent, 0.12);
      ctx.restore();
      for (let i = 0; i < n; i++) {
        const dot = new Path2D();
        dot.arc(x(i), y(i), 19, 0, Math.PI * 2);
        stroke(dot, p.background, 16);
        fill(dot, p.accent);
      }
    } else {
      for (let i = 0; i < n; i++) {
        const height = 550 * items[i].value / scale;
        const width = Math.min(116, step * 0.6);
        bar(x(i), 710, height, width, 0.24, true);
        bar(x(i), 710, height * reveal(), width, 1, true);
      }
    }
    // A separate register keeps exact readings clear even at steep reversals.
    items.forEach(({ label, value }, i) => {
      const width = Math.min(step - 16, 2 * Math.min(x(i), 1000 - x(i)) - 32);
      text(String(value), x(i), 790, 76, width);
      const name = label.trim();
      if (n >= 4 && /^[\u3400-\u9fff]{5,}$/.test(name)) {
        const split = Math.ceil(name.length / 2);
        text(name.slice(0, split), x(i), 873, 44, width, p.muted);
        text(name.slice(split), x(i), 926, 44, width, p.muted);
      } else {
        text(name, x(i), 873, 46, width, p.muted);
      }
    });
  }
  function rank() {
    const sorted = [...items].sort((a, b) => b.value - a.value);
    const step = Math.min(320, 928 / n);
    let place = 1;
    sorted.forEach(({ label, value }, i) => {
      if (i && value !== sorted[i - 1].value) place = i + 1;
      const y = 500 + (i - (n - 1) / 2) * step;
      const h = Math.min(62, step * 0.22);
      text(`0${place}`, 36, y - 30, 54, 94, p.muted, "left");
      text(label.trim(), 158, y - 30, 56, 390, p.ink, "left");
      text(`${value} ${unit}`.trim(), 964, y - 30, 64, 388, p.ink, "right");
      const length = 928 * value / scale;
      bar(36, y + 34, 928, h, 0.12);
      bar(36, y + 34, length, h, 0.26);
      bar(36, y + 34, length * reveal(place - 1), h, 1);
    });
  }
  function progress() {
    const { label, value } = items[0];
    const angle = (fraction: number) => (135 + 270 * fraction) * Math.PI / 180;
    function arc(fraction: number, alpha: number) {
      if (fraction <= 0) return;
      const d = new Path2D();
      d.arc(500, 490, 372, angle(0), angle(fraction));
      stroke(d, p.accent, 64, alpha);
    }
    arc(1, 0.14);
    arc(value / scale, 0.3);
    arc(value / scale * reveal(), 1);
    for (let i = 0; i <= 40; i++) {
      const a = angle(i / 40), dx = Math.cos(a), dy = Math.sin(a);
      const tick = new Path2D();
      const end = i % 5 ? 441 : 460;
      tick.moveTo(500 + 424 * dx, 490 + 424 * dy);
      tick.lineTo(500 + end * dx, 490 + end * dy);
      stroke(tick, p.muted, i % 5 ? 4 : 7, i % 5 ? 0.4 : 0.9);
    }
    text(label.trim(), 500, 324, 64, 490, p.muted);
    text(String(value), 500, 490, 194, 620);
    if (unit) text(unit, 500, 654, 66, 400, p.muted);
    text("0", 238, 858, 58, 310, p.muted);
    text(String(upper), 762, 858, 58, 310, p.muted);
  }
  function metrics() {
    items.forEach(({ label, value }, i) => {
      // Three figures use one spanning lead and two equal half-width cells.
      const cell = n === 3 ? i + 1 : i;
      const half = n === 4 || (n === 3 && i > 0);
      const row = half ? Math.floor(cell / 2) : i;
      const x = half ? 260 + (cell % 2) * 480 : 500;
      const y = n === 1 ? 500 : 274 + 452 * row;
      const w = half ? 400 : 872;
      const size = n === 1 ? 230 : half ? 136 : 164;
      text(unit ? `${label.trim()} · ${unit}` : label.trim(), x, y - size * 0.75, 58, w, p.muted);
      text(String(value), x, y + 14, size, w);
      const base = y + size * 0.88;
      rule(x - w / 2, base, w, 14, p.accent, 0.14);
      rule(x - w / 2, base, w * value / scale, 14, p.accent, 0.26);
      rule(x - w / 2, base, w * value / scale * reveal(i), 14, p.accent, 1);
    });
  }
  ctx.save();
  ctx.lineCap = "butt";
  ctx.lineJoin = "round";
  switch (style) {
    case "bars": case "line": plot(); break;
    case "rank": rank(); break;
    case "progress": progress(); break;
    case "metrics": metrics(); break;
  }
  ctx.restore();
}
