import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const ranges = await loadLibModule("archive-ranges");
const player = await readFile(new URL("../../src/lib/components/Player.svelte", import.meta.url), "utf8");
const script = player.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile("Player.ts", script, ts.ScriptTarget.Latest, true);

function playerRangeShortcuts(initial = {}) {
  const helpers = parsed.statements.filter(node => ts.isFunctionDeclaration(node) &&
    ["getCurrentRange", "saveRanges", "appendRange", "mergeSelectionRanges", "toggleRangeActivation"].includes(node.name?.text));
  let handler;
  function visit(node) {
    if (ts.isCallExpression(node) && node.expression.getText(parsed) === "document.addEventListener" && node.arguments[0]?.text === "keydown") {
      handler = node.arguments[1];
    }
    ts.forEachChild(node, visit);
  }
  visit(parsed);
  assert.ok(handler);
  const saved = new Map();
  const video = { currentTime: initial.currentTime ?? 0, paused: true, play() {}, pause() {} };
  const state = vm.createContext({
    ...ranges,
    video, live_id: "live", shortcutsBlocked: false,
    ranges: initial.ranges ?? [], selected_range_index: initial.selected ?? -1,
    get_total: () => initial.total ?? 100,
    localStorage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) },
    console: { log() {} },
  });
  const code = ts.transpileModule(`${helpers.map(node => node.getText(parsed)).join("\n")}\nglobalThis.keydown = ${handler.getText(parsed)};`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText.replace(/^export /gm, "");
  vm.runInContext(code, state);
  const press = async (key, extra = {}) => {
    await state.keydown({ key, target: { tagName: "DIV", closest: () => null }, preventDefault() {}, ...extra });
  };
  return {
    state, saved, video, press,
    range: () => structuredClone(state.ranges[state.selected_range_index]),
  };
}

test("range merge treats 0.1 s gaps as adjacent and omits the activation flag", () => {
  const merged = ranges.mergeOverlappingRanges([
    { start: 5, end: 10, activated: false },
    { start: 1, end: 3, activated: true },
    { start: 3.1, end: 4 },
  ]);
  assert.deepEqual(structuredClone(merged), [{ start: 1, end: 4 }, { start: 5, end: 10, activated: false }]);
  assert.equal(ranges.isRangeActive(merged[0]), true);
  assert.deepEqual(structuredClone(ranges.mergeOverlappingRanges([{ start: 1, end: 2 }])), [{ start: 1, end: 2 }]);
  assert.deepEqual(structuredClone(ranges.mergeOverlappingRanges([])), []);
});

test("new ranges snap to 10 ms and clamp to the media bounds", () => {
  assert.equal(ranges.snapRangeTime(1.239), 1.24);
  assert.deepEqual({ ...ranges.rangeStartingAt(20, 100) }, { start: 20, end: 30, activated: true });
  assert.deepEqual({ ...ranges.rangeStartingAt(95, 100) }, { start: 95, end: 100, activated: true });
  assert.deepEqual({ ...ranges.rangeStartingAt(120, 100) }, { start: 90, end: 100, activated: true });
  assert.deepEqual({ ...ranges.rangeEndingAt(25) }, { start: 15, end: 25, activated: true });
  assert.deepEqual({ ...ranges.rangeEndingAt(3) }, { start: 0, end: 3, activated: true });
  assert.deepEqual({ ...ranges.rangeFromTimeToEnd(12.5, 100) }, { start: 12.5, end: 100, activated: true });
});

test("range deletion selects the next range and clamps at the end", () => {
  const list = [{ start: 0, end: 1 }, { start: 2, end: 3 }, { start: 4, end: 5 }];
  assert.deepEqual(structuredClone(ranges.removeRangeAt(list, 1)), { ranges: [list[0], list[2]], selectedIndex: 1 });
  assert.deepEqual(structuredClone(ranges.removeRangeAt(list, 2)), { ranges: [list[0], list[1]], selectedIndex: 1 });
  assert.deepEqual(structuredClone(ranges.removeRangeAt([list[0]], 0)), { ranges: [], selectedIndex: -1 });
});

test("range cycling wraps both directions and starts forward from no selection", () => {
  assert.equal(ranges.cycleRangeIndex(-1, 3, false), 0);
  assert.equal(ranges.cycleRangeIndex(2, 3, false), 0);
  assert.equal(ranges.cycleRangeIndex(-1, 3, true), 2);
  assert.equal(ranges.cycleRangeIndex(0, 3, true), 2);
  assert.equal(ranges.cycleRangeIndex(1, 3, true), 0);
  assert.equal(ranges.cycleRangeIndex(0, 0, false), -1);
});

test("player bracket shortcuts create and adjust ranges with persisted selection", async () => {
  const player = playerRangeShortcuts({ currentTime: 20.004, total: 100 });
  await player.press("[");
  assert.deepEqual(player.range(), { start: 20, end: 30, activated: true });
  assert.deepEqual(JSON.parse(player.saved.get("live_ranges")), [{ start: 20, end: 30, activated: true }]);
  assert.equal(player.saved.get("live_currentRangeIndex"), "0");

  // Existing selection: [ moves the start, ] moves the end.
  player.video.currentTime = 25.006;
  await player.press("[");
  assert.deepEqual(player.range(), { start: 25.01, end: 30, activated: true });
  player.video.currentTime = 28.999;
  await player.press("]");
  assert.deepEqual(player.range(), { start: 25.01, end: 29, activated: true });

  // Moving the start past the end creates a tail-clamped range instead.
  player.video.currentTime = 40;
  await player.press("[");
  assert.deepEqual(player.range(), { start: 40, end: 50, activated: true });
  assert.equal(player.state.selected_range_index, 1);
});

test("player N, delete, cycle, Enter, Escape and clear share selection rules", async () => {
  const player = playerRangeShortcuts({ currentTime: 10, total: 100 });
  await player.press("N");
  assert.deepEqual(player.range(), { start: 10, end: 100, activated: true });
  player.video.currentTime = 60;
  await player.press("n");
  assert.equal(player.state.ranges.length, 2);
  assert.deepEqual(player.range(), { start: 60, end: 100, activated: true });

  await player.press("t");
  assert.equal(player.state.selected_range_index, 0);
  await player.press("Tab", { shiftKey: true });
  assert.equal(player.state.selected_range_index, 1);
  await player.press("Backspace");
  assert.equal(player.state.ranges.length, 1);
  assert.equal(player.state.selected_range_index, 0);
  await player.press("d");
  assert.equal(player.state.ranges.length, 0);
  assert.equal(player.state.selected_range_index, -1);
  assert.equal(player.saved.get("live_currentRangeIndex"), "-1");

  player.state.ranges = [
    { start: 0, end: 5, activated: false },
    { start: 5.05, end: 10, activated: true },
  ];
  player.state.selected_range_index = 1;
  await player.press("Enter");
  assert.deepEqual(structuredClone(player.state.ranges), [{ start: 0, end: 10 }]);
  assert.equal(player.state.selected_range_index, -1);

  await player.press("Escape");
  assert.equal(player.state.selected_range_index, -1);
  await player.press("c");
  assert.equal(player.state.ranges.length, 0);
  assert.equal(player.saved.get("live_ranges"), "[]");
});
