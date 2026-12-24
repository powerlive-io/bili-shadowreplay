/// <reference lib="es2022.intl" />
import { themes } from "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json";

export interface Sequence {
  style: "compare" | "timeline" | "steps" | "profile" | "replay";
  items: { label: string; detail: string }[];
}

function validText(value: string, limit: number) {
  return typeof value === "string" && value.length <= limit * 2 && !!value.trim()
    && !/[\p{Cc}\p{Cs}\u2028\u2029]/u.test(value) && Array.from(value).length <= limit;
}

export function validSequence(sequence: Sequence): boolean {
  if (!sequence || Object.keys(sequence).length !== 2 || !Array.isArray(sequence.items)) return false;
  const n = sequence.items.length;
  switch (sequence.style) {
    case "profile": if (n !== 1) return false; break;
    case "compare": if (n !== 2) return false; break;
    case "steps": case "timeline": case "replay": if (n < 2 || n > 4) return false; break;
    default: return false;
  }
  for (const item of sequence.items) {
    if (!item || Object.keys(item).length !== 2 || !validText(item.label, 8) || !validText(item.detail, 16)) return false;
  }
  return true;
}

// Match cover/motion/sequence.rs: choose the break before measuring fonts so
// preview and export never disagree about how many rows to reserve.
const graphemes = typeof Intl.Segmenter === "function" ? new Intl.Segmenter("zh") : null;
function rows(text: string) {
  const chars = graphemes ? Array.from(graphemes.segment(text), part => part.segment) : Array.from(text);
  if (chars.length <= 8) return [text];
  let best = Infinity, at = 8;
  for (let i = chars.length - 8; i <= 8; i++) {
    const a = chars[i - 1], b = chars[i];
    const penalty = "，。；：、！？）】》”.!?,:".includes(b) || "（【《“".includes(a) ? 100
      : /[a-z0-9]/i.test(a) && /[a-z0-9]/i.test(b) ? 10 : "，。；：、！？ ".includes(a) ? 0 : 3;
    const score = penalty + Math.abs(i - Math.ceil(chars.length / 2));
    if (score < best) { best = score; at = i; }
  }
  return [chars.slice(0, at).join("").trim(), chars.slice(at).join("").trim()];
}

function ease(value: number) {
  const u = Math.max(0, Math.min(1, value));
  return u * u * (3 - 2 * u);
}

type Point = [number, number];

/** All five scenes are sampled in transparent 1000×1000 local space. */
export function drawSequence(ctx: CanvasRenderingContext2D, sequence: Sequence, t: number, theme: string) {
  if (!validSequence(sequence) || !Number.isFinite(t) || !Object.prototype.hasOwnProperty.call(themes, theme)) return;
  const { ink, muted, accent, background } = themes[theme as keyof typeof themes];
  const { items } = sequence, n = items.length;
  const opacity = ctx.globalAlpha;
  t = Math.max(0, Math.min(1, t));

  function local(x: number, y: number, angle = 0) {
    ctx.save();
    ctx.translate(x, y);
    if (angle) ctx.rotate(angle);
  }
  function mark(shape: Path2D | string, color: string, width = 0, alpha = 1) {
    const path = typeof shape === "string" ? new Path2D(shape) : shape;
    ctx.globalAlpha = opacity * alpha;
    if (width) {
      ctx.lineWidth = width;
      ctx.strokeStyle = color;
      ctx.stroke(path);
    } else {
      ctx.fillStyle = color;
      ctx.fill(path);
    }
  }
  function circle(x: number, y: number, r: number, color: string, width = 0, alpha = 1) {
    const p = new Path2D();
    p.arc(x, y, r, 0, 2 * Math.PI);
    mark(p, color, width, alpha);
  }
  function line(a: Point, b: Point, color: string, width: number, alpha = 1) {
    const p = new Path2D();
    p.moveTo(...a);
    p.lineTo(...b);
    mark(p, color, width, alpha);
  }
  function text(value: string, x: number, y: number, size: number, width: number, color: string, bold: boolean, alpha = 1) {
    ctx.font = `${bold ? "bold" : "normal"} ${size}px "PingFang SC","Microsoft YaHei","Noto Sans CJK SC",sans-serif`;
    const scale = Math.min(1, width / ctx.measureText(value).width);
    local(x, y);
    ctx.scale(scale, scale);
    ctx.globalAlpha = opacity * alpha;
    ctx.fillStyle = color;
    ctx.fillText(value, 0, 0);
    ctx.restore();
  }
  function caption(i: number, x: number, y: number, width: number, title: number, detail: number, reveal: number) {
    // Upcoming events should still be legible when playback is paused.
    const alpha = 0.72 + 0.28 * reveal;
    const item = items[i];
    const copy = item.detail.trim();
    const lines = width >= 16 * detail ? [copy] : rows(copy);
    text(item.label.trim(), x, y, title, width, ink, true, alpha);
    lines.forEach((row, j) => text(row, x, y + title * 0.64 + detail * (0.82 + j * 1.25), detail, width, muted, false, alpha));
  }

  // Two opposite dies close on a split seam. Their negative-space letters
  // remain distinguishable even without colour.
  function compare() {
    const close = ease(t / 0.48);
    for (let i = 0; i < 2; i++) {
      const sign = i ? 1 : -1, color = i ? ink : accent;
      const x = 500 + sign * (244 + 40 * (1 - close));
      local(x, 350);
      circle(0, 0, 142, color);
      circle(0, 0, 129, background, 4);
      mark(i ? "M-50 -78H11C75 -78 80 -19 49 -5C93 12 76 78 12 78H-50ZM-12 -47V-17H9C34 -17 34 -47 9 -47ZM-12 13V47H14C43 47 43 13 14 13Z"
        : "M-81 75L-24 -75H24L81 75H38L28 44H-28L-38 75ZM-18 12H18L0 -40Z", background);
      ctx.rotate(sign * (1 - ease(t / 0.85)) * 1.8);
      mark("M-160 0A160 160 0 0 1 0 -160M160 0A160 160 0 0 1 0 160", color, 8);
      circle(160, -18, 5, color);
      circle(-160, 18, 5, color);
      ctx.restore();
      caption(i, x, 604 - 24 * close, 408, 76, 48, close);
    }
    local(500, 350);
    ctx.scale(1, 0.12 + 0.88 * ease((t - 0.28) / 0.45));
    mark("M48 -176L-60 19H-10L-48 176L60 -28H10Z", accent);
    ctx.restore();
  }

  // The moving read head visits each clock in input order; the rail is
  // ordinal, not a claim about the duration between events.
  function timeline() {
    const margin = n === 2 ? 256 : n === 3 ? 200 : 140;
    const head = 60 + 880 * t;
    for (let k = 0; k <= 44; k++) {
      const x = 60 + 20 * k, r = k % 5 ? 9 : 22;
      line([x, 500 - r], [x, 500 + r], muted, 3, 0.5);
    }
    line([60, 500], [940, 500], muted, 4);
    line([60, 500], [head, 500], accent, 8);
    circle(head, 500, 12, accent);
    items.forEach((_, i) => {
      const x = margin + (1000 - 2 * margin) * i / (n - 1);
      const side = i % 2 ? 1 : -1, labelX = Math.max(208, Math.min(792, x));
      const u = ease((head - x + 110) / 180), color = head >= x ? accent : ink;
      const end = 500 + side * 140;
      line([x, 500], [x, end], muted, 3);
      line([x, end], [labelX, end], muted, 3);
      circle(labelX, end, 7, color);
      circle(x, 500, 53, background);
      circle(x, 500, 53, color, 7);
      local(x, 500, Math.PI * (u - 1));
      mark("M0 -33V0L22 13", color, 8);
      circle(0, 0, 6, color);
      ctx.restore();
      caption(i, labelX, (side < 0 ? 180 : 704) - side * (1 - u) * 16, 380, 56, 44, u);
    });
  }

  // A continuous accordion ribbon. Draw the backs first, then the numbered
  // folds so the diagonals disappear under the next face.
  function steps() {
    const y = (i: number) => 500 + (i - (n - 1) / 2) * 218;
    const travel = t * n;
    for (let i = 0; i < n - 1; i++) {
      local(180, y(i));
      mark("M-112 -50L112 120V268L-112 98Z", muted, 0, 0.16 + 0.36 * ease(travel - i));
      ctx.restore();
    }
    items.forEach((_, i) => {
      const u = ease(travel - i), active = i === Math.min(n - 1, Math.floor(travel));
      local(180, y(i));
      mark("M-112 -50L112 -98V50L-112 98Z", active ? accent : ink);
      mark("M-96 -30L96 -71M-96 71L96 30", background, 3, 0.45);
      text(`0${i + 1}`, 0, 0, 76, 144, background, true);
      ctx.restore();
      ctx.textAlign = "left";
      caption(i, 340 + (1 - u) * 32, y(i) - 32, 608, 64, 38, u);
      ctx.textAlign = "center";
    });
  }

  function profile() {
    local(500, 318);
    circle(0, 0, 224, accent);
    circle(0, 0, 242, muted, 3);
    local(0, 0, 1.6 * ease(t) - 1.9);
    mark("M-264 0A264 264 0 0 1 0 -264M264 0A264 264 0 0 1 0 264", accent, 8);
    for (const side of [-1, 1]) {
      local(264 * side, 0);
      mark("M0 -40Q4 -5 34 0Q4 5 0 40Q-4 5 -34 0Q-4 -5 0 -40Z", ink);
      ctx.restore();
    }
    ctx.restore();
    // Cut-paper side portrait with an over-ear headset and a boom mic.
    mark("M-159 158Q-147 119 -71 92L-69 41C-156 -31 -106 -160 1 -157Q91 -157 99 -57L126 -13L101 -6L96 41Q93 61 71 60L34 54L34 99Q115 120 136 178A224 224 0 0 1 -159 158Z", background);
    mark("M-98 104L-62 86L40 111L67 131L16 122L43 160Z", ink);
    mark("M-93 -29C-119 -201 54 -206 71 -115", ink, 14);
    circle(-72, -12, 52, background);
    circle(-72, -12, 43, ink);
    circle(-72, -12, 26, background);
    circle(-72, -12, 12, accent);
    mark("M-45 12Q-24 85 81 83", ink, 7);
    mark("M78 83H108", background, 18);
    mark("M60 -47H85", accent, 7);
    ctx.restore();
    const u = ease((t - 0.1) / 0.55);
    line([500 - 90 * u, 608], [500 + 90 * u, 608], accent, 8);
    caption(0, 500, 748 - 32 * u, 872, 104, 54, u);
  }

  function replay() {
    // A camera finder encloses an abstract arena, not a game screenshot.
    mark("M62 348V272H138M862 272H938V348M938 652V728H862M138 728H62V652", accent, 8);
    mark("M96 404L194 306H806L904 404V596L806 694H194L96 596Z", muted, 0, 0.09);
    for (let k = -4; k <= 4; k++) line([500 + k * 76, 338], [500 + k * 76, 662], muted, 2, 0.18);
    for (let k = -2; k <= 2; k++) line([112, 500 + k * 50], [888, 500 + k * 50], muted, 2, 0.18);
    mark("M148 440L198 390H252V434H200V460H148ZM852 560L802 610H748V566H800V540H852ZM336 606V558H414V606ZM664 394V442H586V394Z", muted, 0, 0.42);
    circle(500, 500, 80, muted, 3, 0.6);
    mark("M500 462L538 500L500 538L462 500Z", muted, 4);
    const points: Point[] = n === 2 ? [[264, 372], [736, 628]]
      : n === 3 ? [[264, 372], [736, 372], [500, 628]]
        : [[264, 372], [736, 372], [264, 628], [736, 628]];
    const progress = t * (n - 1);
    let target = points[0];
    for (let i = 1; i < n; i++) {
      const [x, y] = points[i - 1], [dx, dy] = points[i];
      const u = ease(progress - i + 1);
      line([x, y], [dx, dy], muted, 6, 0.45);
      if (u > 0) {
        target = [x + (dx - x) * u, y + (dy - y) * u];
        line([x, y], target, accent, 8);
      }
    }
    points.forEach(([x, y], i) => {
      const color = progress >= i ? accent : ink;
      const end = y < 500 ? 264 : 736;
      line([x, y], [x, end], color, 3);
      circle(x, end, 6, color);
      circle(x, y, 38, color);
      text(String(i + 1), x, y, 46, 58, background, true);
      caption(i, x, y < 500 ? 80 : 812, 416, 56, 44, ease(progress - i + 1));
    });
    local(...target);
    circle(0, 0, 57, accent, 5);
    mark("M0 -76V-48M0 76V48M-76 0H-48M76 0H48", accent, 6);
    ctx.restore();
  }

  ctx.save();
  ctx.lineJoin = ctx.lineCap = "round";
  ctx.textBaseline = "middle";
  ctx.textAlign = "center";
  switch (sequence.style) {
    case "compare": compare(); break;
    case "timeline": timeline(); break;
    case "steps": steps(); break;
    case "profile": profile(); break;
    case "replay": replay(); break;
  }
  ctx.restore();
}
