import assert from "node:assert/strict";
import test, { after } from "node:test";
import stories from "../../src-tauri/crates/native-overlay/src/graphic-stories.json" with { type: "json" };
import { loadLibModule } from "./ts-module-fixture.mjs";

const { validRoute, drawRoute } = await loadLibModule("components/project/motion-route", [], {
  "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json": stories,
});

const start = { x: 100, y: 100 }, bend = { x: 300, y: 100 }, end = { x: 300, y: 700 };
const route = { points: [start, bend, end], curve: "straight" };

test("route checks wire fields, Unicode scalar count, coordinates and a full increasing time map", () => {
  assert.ok(validRoute({ points: [{ x: 40, y: 960, label: "🛰一二三四五六七" }, end] }));
  assert.ok(validRoute({ points: Array(8).fill(start), marker: "dot", glow: false, trail: false }));
  for (const change of [
    { points: [] }, { points: [start] }, { points: Array(9).fill(start) }, { points: [start, null] },
    { curve: "arc" }, { marker: "square" }, { glow: null }, { trail: 1 }, { url: "" },
  ]) assert.equal(validRoute({ ...route, ...change }), false);
  for (const change of [
    { x: NaN }, { y: 39.99 }, { x: 961 }, { x: "60" }, { extra: 0 }, { at: 0.5 },
    { label: "" }, { label: " \t" }, { label: "a\nb" }, { label: "a\u2028b" }, { label: "12345678🛰" },
  ]) assert.equal(validRoute({ points: [start, { ...end, ...change }] }), false);
  for (const times of [[0, 0, 1], [0, 0.5, 0.9], [0.1, 0.5, 1], [0, undefined, 1], [0, 2, 1]]) {
    assert.equal(validRoute({ points: times.map(at => ({ ...start, at })) }), false);
  }
});

// Capture public drawing commands rather than exporting test-only geometry APIs.
const original = globalThis.Path2D;
globalThis.Path2D = class {
  coords = [];
  moveTo(x, y) { this.coords.push([x, y]); }
  lineTo(x, y) { this.coords.push([x, y]); }
  arc() {}
  roundRect() {}
  closePath() {}
};
after(() => {
  if (original) globalThis.Path2D = original;
  else delete globalThis.Path2D;
});

function frame(spec, t, theme = "orbit", panel = false) {
  const result = { lines: [], labels: [], colors: [] };
  const gradient = () => ({ addColorStop() {} });
  const ctx = {
    globalAlpha: 0.75,
    save() {}, restore() {}, fill() {}, setLineDash() {},
    createRadialGradient: gradient, createLinearGradient: gradient,
    stroke(path) {
      if (path.coords.length > 1) result.lines.push(path.coords);
      result.colors.push(this.strokeStyle);
    },
    measureText(label) {
      result.labelSize = parseFloat(this.font.slice(5));
      return { width: label.length * result.labelSize };
    },
    fillText(label, x, y) { result.labels.push([label, x, y]); },
    translate(x, y) { result.head = [x, y]; },
    rotate(angle) { result.angle = angle; },
  };
  drawRoute(ctx, spec, t, theme, panel);
  return result;
}

test("short recording callouts use larger labels and reserve room at both edges", () => {
  const path = { points: [{ x: 40, y: 40, label: "遇敌" }, { x: 960, y: 960, label: "探路" }] };
  const inset = frame(path, 0.5, "orbit", true);
  assert.ok(inset.labelSize > frame(path, 0.5).labelSize);
  for (const [, x, y] of inset.labels) assert.ok(x >= 96 && x <= 904 && y >= 54 && y <= 946);
  assert.deepEqual(inset.labels, frame(path, 1, "orbit", true).labels);
});

test("seeking uses distance, keeps the highlighted prefix attached and preserves timed stops", () => {
  const mid = frame(route, 0.5);
  assert.deepEqual(mid.head, [300, 300]);
  assert.equal(mid.angle, Math.PI / 2);
  assert.deepEqual(mid.lines.at(-1).at(-1), mid.head);
  const timed = { points: [start, bend, bend, end].map((p, i) => ({ ...p, at: [0, 0.5, 0.75, 1][i] })) };
  assert.deepEqual(frame(timed, 1).head, [300, 700]);
  assert.deepEqual(frame(timed, 0.65).head, [300, 100]);
  assert.deepEqual(frame(timed, 0.25).head, [200, 100]);
  assert.deepEqual(frame(timed, 0).head, [100, 100]);
  assert.deepEqual(frame(route, 0.5), mid);
});

test("smooth geometry stays bounded with stable labels at edges, across themes and marker styles", () => {
  const points = [[40, 40], [960, 41], [959, 42], [40, 960]].map(([x, y]) => ({ x, y, label: "一二三四五六七八" }));
  for (const [theme, marker] of [["paper", "arrow"], ["orbit", "packet"], ["signal", "dot"]]) {
    const spec = { points, marker, trail: false, glow: false };
    const { labels, lines, colors } = frame(spec, 1, theme);
    assert.ok(colors.includes(stories.themes[theme].accent));
    assert.deepEqual(lines[0], lines[1]);
    for (const [x, y] of lines[0]) assert.ok(x >= 40 && x <= 960 && y >= 40 && y <= 960);
    assert.deepEqual(labels, frame(spec, 0, theme).labels);
    assert.equal(labels.length, points.length);
    for (const [, x, y] of labels) assert.ok(x >= 194 && x <= 806 && y >= 42 && y <= 958);
  }
});
