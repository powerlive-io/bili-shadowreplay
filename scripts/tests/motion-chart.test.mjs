import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test, { after } from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const stories = JSON.parse(await readFile(new URL("../../src-tauri/crates/native-overlay/src/graphic-stories.json", import.meta.url)));
const { validChart, drawChart } = await loadLibModule("components/project/motion-chart", [], {
  "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json": stories,
});
const items = (...values) => values.map((value, i) => ({ label: `X${i}`, value }));
const styles = { bars: [2, 6], line: [2, 6], rank: [2, 6], progress: [1, 1], metrics: [1, 4] };

test("chart schema is closed, bounded by style, and counts Unicode code points", () => {
  for (const [style, [min, max]] of Object.entries(styles)) {
    for (let n = 0; n <= 7; n++) {
      assert.equal(validChart({ style, items: items(...Array(n).fill(0)) }), min <= n && n <= max);
    }
  }
  const chart = { style: "metrics", items: items(0.29, 99999) };
  assert.ok(validChart({ ...chart, max: 99999, unit: "" }));
  assert.ok(validChart({ ...chart, items: [{ label: "🌙".repeat(8), value: 0.01 }], unit: "🌙".repeat(4) }));
  for (const bad of [null, {}, { ...chart, extra: 1 }, { ...chart, style: "pie" },
    { ...chart, items: [null] }, { ...chart, items: [{ ...chart.items[0], extra: 1 }] },
    { ...chart, items: Array(2) }, { ...chart, unit: "12345" }, { ...chart, unit: "a\n" },
    { ...chart, unit: null }, { ...chart, max: 99998 }]) assert.equal(validChart(bad), false);
  for (const label of ["", "  ", "123456789", "a\u2028", "a\t", "\ud800", 4]) {
    assert.equal(validChart({ ...chart, items: [{ label, value: 1 }] }), false);
  }
  for (const bad of [-1, NaN, Infinity, 0.001, 99999.01, null, "2"]) {
    assert.equal(validChart({ ...chart, items: items(bad) }), false);
    assert.equal(validChart({ ...chart, items: items(0), max: bad }), false);
  }
  assert.equal(validChart({ ...chart, items: items(0), max: 0 }), false);
  assert.equal(validChart({ style: "progress", items: items(100.01) }), false);
  assert.ok(validChart({ style: "progress", items: items(100.01), max: 100.01 }));
});

// Record authored Canvas primitives, without depending on a browser or font rasterizer.
const original = globalThis.Path2D;
globalThis.Path2D = class {
  ops = [];
  moveTo(...args) { this.ops.push(["M", ...args]); }
  lineTo(...args) { this.ops.push(["L", ...args]); }
  quadraticCurveTo(...args) { this.ops.push(["Q", ...args]); }
  closePath() { this.ops.push(["Z"]); }
  rect(...args) { this.ops.push(["rect", ...args]); }
  arc(...args) { this.ops.push(["arc", ...args]); }
};
after(() => {
  if (original) globalThis.Path2D = original;
  else delete globalThis.Path2D;
});

function frame(chart, t, theme = "orbit") {
  const marks = [], text = [], stack = [];
  const ctx = {
    globalAlpha: 0.75, x: 0, y: 0, scaleX: 1, angle: 0,
    save() { stack.push({ ...this }); },
    restore() { Object.assign(this, stack.pop()); },
    translate(x, y) { this.x += x; this.y += y; },
    scale(x) { this.scaleX *= x; },
    rotate(a) { this.angle += a; },
    clip(d) { marks.push(["clip", ...d.ops]); },
    stroke(d) { marks.push(["stroke", this.strokeStyle, this.globalAlpha, ...d.ops]); },
    fill(d) { marks.push(["fill", this.fillStyle, this.globalAlpha, ...d.ops]); },
    fillRect(...args) { marks.push(["rect", this.fillStyle, this.globalAlpha, ...args]); },
    measureText(s) { return { width: [...s].length * parseFloat(this.font.slice(5)) }; },
    fillText(s) { text.push([s, this.x, this.y, this.scaleX, this.fillStyle, this.globalAlpha]); },
  };
  drawChart(ctx, chart, t, theme);
  assert.equal(stack.length, 0);
  assert.deepEqual([ctx.globalAlpha, ctx.x, ctx.y, ctx.scaleX, ctx.angle], [0.75, 0, 0, 1, 0]);
  assert.ok([...marks, ...text].flat(Infinity).every(x => typeof x !== "number" || Number.isFinite(x)));
  return { marks, text };
}

test("all themes seek deterministically; only marks animate, not readings or layout", () => {
  for (const [style, [, n]] of Object.entries(styles)) {
    const chart = { style, items: items(...[75.25, 0, 7, 89, 40, 8].slice(0, n)), unit: "秒" };
    for (const [theme, palette] of Object.entries(stories.themes)) {
      const end = frame(chart, 1, theme);
      const mid = frame(chart, 0.5, theme);
      const start = frame(chart, 0, theme);
      assert.deepEqual(mid.text, end.text);
      assert.deepEqual(start.text, end.text);
      assert.ok(end.text.some(([s]) => s.includes("75.25")));
      assert.ok(end.marks.some(([, color]) => color === palette.accent));
      assert.notDeepEqual(mid.marks, end.marks);
      assert.notDeepEqual(start.marks, mid.marks);
      assert.deepEqual(frame(chart, 2, theme), end);
      assert.deepEqual(frame(chart, -1, theme), start);
    }
    const zero = frame({ style, items: items(...Array(n).fill(0)) }, 1);
    assert.ok(zero.text.every(([s]) => s !== "0 – 1"));
  }
});

test("rank is stable with competition ties and never changes input order", () => {
  const chart = { style: "rank", items: items(4, 10, 10) };
  const { text, marks } = frame(chart, 0.5);
  assert.deepEqual(text.map(([s]) => s), ["01", "X1", "10", "01", "X2", "10", "03", "X0", "4"]);
  const fills = marks.filter(([kind, , alpha]) => kind === "fill" && alpha === 0.75);
  assert.deepEqual(fills[0], fills[1]);
  assert.deepEqual(chart.items, items(4, 10, 10));
});

test("a comparison never reverses its ranking partway through a long take", () => {
  for (const t of [0.1, 0.25, 0.5, 1]) {
    const { marks } = frame({ style: "bars", items: items(120, 180, 150), max: 200 }, t);
    const heights = marks.filter(([kind, , alpha]) => kind === "fill" && alpha === 0.75)
      .map(mark => mark.slice(3).find(([op]) => op === "Q")[1]);
    assert.equal(heights.length, 3);
    assert.ok(Math.abs(heights[1] / heights[0] - 1.5) < 1e-8);
    assert.ok(Math.abs(heights[2] / heights[0] - 1.25) < 1e-8);
  }
});

test("true zero lengths, declared scale and exact progress sweeps", () => {
  const bars = frame({ style: "bars", items: items(0, 50), max: 100 }, 1);
  const fills = bars.marks.filter(([kind, , alpha]) => kind === "fill" && alpha === 0.75);
  assert.equal(fills.length, 1);
  assert.equal(fills[0].slice(3).find(([op]) => op === "Q")[1], 275);
  const line = frame({ style: "line", items: items(0, 50), max: 100 }, 1);
  const trace = line.marks.find(([kind]) => kind === "stroke");
  assert.deepEqual(trace.slice(3), [["M", 200, 710], ["L", 800, 435]]);
  for (const [value, max, ratio] of [[25, undefined, 0.25], [25, 50, 0.5], [200, 200, 1]]) {
    const { marks } = frame({ style: "progress", items: items(value), max }, 1);
    const [, , , , start, end] = marks.find(([, , alpha, op]) => alpha === 0.75 && op[0] === "arc")[3];
    assert.ok(Math.abs(end - start - 1.5 * Math.PI * ratio) < 1e-10);
  }
});
