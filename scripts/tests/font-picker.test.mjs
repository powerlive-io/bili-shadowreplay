import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { handleFontPickerKeydown } = await loadLibModule("font-picker");

const fonts = [{ family: "A" }, { family: "B" }, { family: "C" }];

function press(key, { active = 0, filtered = fonts, open = true } = {}) {
  const calls = [];
  let prevented = false;
  let stopped = false;
  const event = {
    key,
    preventDefault: () => (prevented = true),
    stopPropagation: () => (stopped = true),
  };
  handleFontPickerKeydown(event, {
    active,
    filtered,
    open,
    show: () => calls.push("show"),
    close: () => calls.push("close"),
    move: (index) => calls.push(`move:${index}`),
    choose: (font) => calls.push(`choose:${font.family}`),
  });
  return { calls, prevented, stopped };
}

test("font picker arrows open a closed list and clamp movement", () => {
  assert.deepEqual(press("ArrowDown", { open: false }), { calls: ["show"], prevented: true, stopped: false });
  assert.deepEqual(press("ArrowDown", { active: 0 }), { calls: ["move:1"], prevented: true, stopped: false });
  assert.deepEqual(press("ArrowUp", { active: 2 }), { calls: ["move:1"], prevented: true, stopped: false });
  assert.deepEqual(press("ArrowDown", { active: 2 }), { calls: ["move:2"], prevented: true, stopped: false });
  assert.deepEqual(press("ArrowUp", { active: 0 }), { calls: ["move:0"], prevented: true, stopped: false });
  assert.deepEqual(press("ArrowDown", { active: 0, filtered: [] }), { calls: ["move:0"], prevented: true, stopped: false });
});

test("font picker Enter chooses only an available open option", () => {
  assert.deepEqual(press("Enter", { active: 1 }), { calls: ["choose:B"], prevented: true, stopped: false });
  assert.deepEqual(press("Enter", { active: 1, open: false }), { calls: [], prevented: false, stopped: false });
  assert.deepEqual(press("Enter", { active: 3 }), { calls: [], prevented: false, stopped: false });
  assert.deepEqual(press("Enter", { active: -1 }), { calls: [], prevented: false, stopped: false });
});

test("font picker Escape closes without propagating and Tab closes without preventing", () => {
  assert.deepEqual(press("Escape"), { calls: ["close"], prevented: true, stopped: true });
  assert.deepEqual(press("Escape", { open: false }), { calls: [], prevented: false, stopped: false });
  assert.deepEqual(press("Tab"), { calls: ["close"], prevented: false, stopped: false });
  assert.deepEqual(press("Tab", { open: false }), { calls: ["close"], prevented: false, stopped: false });
});

test("font picker leaves unrelated keys alone", () => {
  assert.deepEqual(press("a"), { calls: [], prevented: false, stopped: false });
  assert.deepEqual(press("Home"), { calls: [], prevented: false, stopped: false });
});
