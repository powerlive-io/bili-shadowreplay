import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import { JSDOM } from "jsdom";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { estimateFrameDuration, frameStepSeconds, tsFrameDuration } = await loadLibModule("archive-frame-step");

const presets = await readFile(new URL("../../src/lib/playback-rates.ts", import.meta.url), "utf8");
const player = await readFile(new URL("../../src/lib/components/Player.svelte", import.meta.url), "utf8");
const script = player.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile("Player.ts", script, ts.ScriptTarget.Latest, true);
const methods = parsed.statements.filter(node => ts.isFunctionDeclaration(node) &&
  ["setPlaybackRate", "setDanmuOffset", "initVolume", "syncVolume", "setVolume", "toggleMute"].includes(node.name?.text));
// Exercise the actual player methods with stand-ins for media and storage.
const code = ts.transpileModule(`${presets}\n${methods.map(node => node.getText(parsed)).join("\n")}`, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText.replace(/^export /gm, "");

function fixture(video = { playbackRate: 1 }) {
  const context = vm.createContext({ video, playback_rate: 1 });
  vm.runInContext(code, context);
  return {
    context,
    rates: vm.runInContext("Array.from(PLAYBACK_RATES)", context),
    set: (rate) => {
      context.rate = rate;
      vm.runInContext("setPlaybackRate(rate)", context);
    },
  };
}

test("archive playback keeps the historical speed presets", () => {
  assert.deepEqual(Array.from(fixture().rates), [0.5, 1, 1.5, 2, 5]);
});

test("every speed preset updates the media element and the exposed state", () => {
  const f = fixture();
  for (const rate of [...f.rates, 1]) {
    f.set(rate);
    assert.equal(f.context.video.playbackRate, rate);
    assert.equal(f.context.playback_rate, rate);
  }
});

test("unsupported rates leave playback unchanged", () => {
  const f = fixture();
  f.set(2);
  for (const rate of [0, -1, NaN, Infinity, 1.25, "2"]) {
    f.set(rate);
    assert.equal(f.context.video.playbackRate, 2);
    assert.equal(f.context.playback_rate, 2);
  }
});

test("speed changes before the video is ready are harmless", () => {
  const f = fixture(null);
  f.set(2);
  assert.equal(f.context.playback_rate, 1);
});

function volumeFixture(t, saved) {
  const { window } = new JSDOM("<video muted></video>", { url: "https://app.test" });
  t.after(() => window.close());
  const video = window.document.querySelector("video");
  video.volume = 0.6;
  video.muted = true;
  if (saved !== null) window.localStorage.setItem("volume:42", saved);
  const state = vm.createContext({
    video, room_id: "42", localStorage: window.localStorage,
    volume: video.volume, muted: video.muted, last_nonzero_volume: 0.6,
  });
  vm.runInContext(code, state);
  state.initVolume();
  return { state, video, window };
}

test("invalid room volume cannot interrupt initialization or unmute the player", t => {
  for (const saved of [null, "", "broken", "Infinity", "-Infinity"]) {
    const { state, video } = volumeFixture(t, saved);
    state.setVolume(NaN);
    assert.equal(video.volume, 0.6);
    assert.equal(state.volume, 0.6);
    assert.equal(video.muted, true);
    assert.equal(state.muted, true);
    assert.equal(state.last_nonzero_volume, 0.6);
  }
});

test("restored, slider and native volume changes share clamping and mute recovery", t => {
  const { state, video, window } = volumeFixture(t, "1.2");
  assert.equal(state.volume, 1);
  assert.equal(video.muted, false);
  video.volume = 0.35;
  video.dispatchEvent(new window.Event("volumechange"));
  assert.equal(window.localStorage.getItem("volume:42"), "0.35");
  state.setVolume(-1);
  assert.equal(video.volume, 0);
  state.toggleMute();
  assert.equal(state.volume, 0.35);
  assert.equal(video.volume, 0.35);
  state.toggleMute();
  assert.equal(state.muted, true);
  state.setVolume(0.25);
  assert.equal(video.muted, false);
  assert.equal(state.volume, 0.25);
});

test("player offsets stay precise during playback and restore by live ID in whole seconds", async () => {
  const { readDanmuOffset, saveDanmuOffset } = await loadLibModule("danmu-offset");
  const saved = new Map();
  const localStorage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const state = vm.createContext({ localStorage, saveDanmuOffset, live_id: "live", local_offset: 0 });
  vm.runInContext(code, state);
  state.setDanmuOffset(-2.75);
  for (const invalid of [NaN, Infinity, -Infinity]) state.setDanmuOffset(invalid);
  assert.equal(state.local_offset, -2.75);
  assert.equal(saved.get("local_offset:live"), "-2.75");
  assert.equal(readDanmuOffset(localStorage, "live"), -2);
  assert.equal(readDanmuOffset(localStorage, "other"), 0);
});

test("the first A press disables an implicitly active merged range and the second restores it", async () => {
  const { isRangeActive, mergeOverlappingRanges } = await loadLibModule("archive-ranges");
  const helpers = parsed.statements.filter(node => ts.isFunctionDeclaration(node) &&
    ["getCurrentRange", "toggleRangeActivation", "saveRanges"].includes(node.name?.text));
  const saved = new Map();
  const state = vm.createContext({
    isRangeActive, live_id: "live", selected_range_index: 0,
    localStorage: { setItem: (key, value) => saved.set(key, value) },
  });
  vm.runInContext(ts.transpileModule(helpers.map(node => node.getText(parsed)).join("\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText, state);
  const merged = mergeOverlappingRanges([{ start: 1, end: 4 }, { start: 3, end: 8 }])[0];
  state.ranges = [merged];
  assert.equal(isRangeActive(merged), true);
  const keydown = playerKeydown(state);
  for (const active of [false, true]) {
    await keydown({ key: "a", target: { tagName: "DIV", closest: () => null }, preventDefault() {} });
    assert.equal(isRangeActive(merged), active);
    assert.deepEqual(JSON.parse(saved.get("live_ranges")), [{ start: 1, end: 8, activated: active }]);
  }
});

function playerKeydown(bindings = {}) {
  let handler;
  function visit(node) {
    if (
      ts.isCallExpression(node) &&
      node.expression.getText(parsed) === "document.addEventListener" &&
      node.arguments[0]?.text === "keydown"
    ) {
      handler = node.arguments[1];
    }
    ts.forEachChild(node, visit);
  }
  visit(parsed);
  assert.ok(handler);
  const handlerCode = ts.transpileModule(`const keydown = ${handler.getText(parsed)}`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  return vm.runInNewContext(`${handlerCode}\nkeydown`, { shortcutsBlocked: false, ...bindings });
}

test("player shortcuts do not steal keyboard events from settings buttons", async () => {
  const keydown = playerKeydown();
  const target = { tagName: "BUTTON", closest: selector => selector.split(", ").includes("button") };
  for (const key of ["Tab", "Enter", " ", "[", "]", "Backspace", "s"]) {
    await keydown({ key, target, preventDefault: assert.fail });
  }
});

test("focus returned to shortcut help allows frame stepping and screenshots but keeps button keys", async t => {
  const saveScreenshot = t.mock.fn();
  const handleSeekKey = t.mock.fn();
  const keydown = playerKeydown({ saveScreenshot, handleSeekKey });
  const target = { tagName: "BUTTON", closest: selector => ["button", "[data-preview-shortcuts]"].includes(selector) };
  for (const key of ["Tab", "Enter", " ", "Delete"]) {
    await keydown({ key, target, preventDefault: assert.fail });
  }
  await keydown({ key: "s", target, preventDefault() {} });
  await keydown({ key: "ArrowRight", shiftKey: true, target });
  assert.equal(saveScreenshot.mock.callCount(), 1);
  assert.equal(handleSeekKey.mock.callCount(), 1);
});

test("only a plain S in the preview invokes the screenshot action once", async t => {
  const saveScreenshot = t.mock.fn();
  const keydown = playerKeydown({ saveScreenshot });
  const target = { tagName: "DIV", closest: () => null };
  const event = { key: "s", target, preventDefault() {} };
  await keydown(event);
  for (const prop of ["repeat", "isComposing", "shiftKey", "metaKey", "ctrlKey", "altKey", "defaultPrevented"]) {
    await keydown({ ...event, [prop]: true, preventDefault: assert.fail });
  }
  for (const tagName of ["INPUT", "TEXTAREA", "SELECT"]) {
    await keydown({ ...event, target: { ...target, tagName }, preventDefault: assert.fail });
  }
  await playerKeydown({ saveScreenshot, shortcutsBlocked: true })(event);
  assert.equal(saveScreenshot.mock.callCount(), 1);
});

test("preview arrow keys use one bounded seek, pausing only for frame steps", () => {
  const functions = parsed.statements.filter(node => ts.isFunctionDeclaration(node) &&
    ["seek", "handleSeekKey", "inspectFrameTiming"].includes(node.name?.text));
  const video = { currentTime: 2, videoWidth: 640, readyState: 4, paused: false,
    pause() { this.paused = true; } };
  let frameRate = 60;
  const context = vm.createContext({
    video, frameStepSeconds, tsFrameDuration, initialFrameDuration: undefined, recentSegmentTimings: [],
    measuredFrameDuration: 1 / 25, shortcutsBlocked: false,
    shaka_player: {
      seekRange: () => ({ start: 1, end: 10 }),
      getVariantTracks: () => [{ active: true, frameRate }],
    },
  });
  vm.runInContext(ts.transpileModule(functions.map(node => node.getText(parsed)).join("\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText.replace(/^export /gm, ""), context);
  function press(key, shiftKey, bounds = [], repeat = false) {
    const event = { key, shiftKey, repeat, preventDefault() { this.defaultPrevented = true; } };
    context.handleSeekKey(event, ...bounds);
    context.handleSeekKey(event); // Same event bubbles from timeline to document.
  }
  press("ArrowRight", false);
  assert.equal(video.currentTime, 5);
  assert.equal(video.paused, false);
  press("ArrowLeft", true, [7, 9]); // The playhead is outside the zoomed timeline.
  assert.equal(video.currentTime, 5 - 1 / 60);
  assert.equal(video.paused, true);
  press("ArrowLeft", true, [], true);
  assert.equal(video.currentTime, 5 - 1 / 60);
  frameRate = NaN;
  press("ArrowRight", true);
  assert.equal(video.currentTime, 5 - 1 / 60 + 1 / 25);
  press("ArrowRight", false, [4, 6], true); // Plain arrows still repeat.
  assert.equal(video.currentTime, 6);
  video.currentTime = 1;
  press("ArrowLeft", true);
  assert.equal(video.currentTime, 1);
  video.videoWidth = 0;
  press("ArrowRight", true);
  assert.equal(video.currentTime, 1);
  context.shortcutsBlocked = true;
  press("ArrowRight", false);
  assert.equal(video.currentTime, 1);

  // Cold start: playback never produced a compositor callback. As in a 60 fps
  // TS with three B-frames, the first two PES are four frames apart.
  context.shortcutsBlocked = false;
  context.measuredFrameDuration = undefined;
  frameRate = 15;
  video.paused = true;
  video.videoWidth = 640;
  context.shaka = {
    net: { NetworkingEngine: { RequestType: { SEGMENT: 1 } } },
    util: { TsParser: class {
      static probe() { return true; }
      parse() { return this; }
      getVideoData() { return [0, 4, 2, 1, 3, 8, 6, 5, 7].map(i => ({ pts: i * 1500 })); }
    } },
  };
  context.inspectFrameTiming(1, { data: new ArrayBuffer(0) });
  // A prefetched 25 fps segment must not change the step at the playhead.
  context.shaka.util.TsParser.prototype.getVideoData = () => [0, 1, 2, 3].map(i => ({ pts: i * 3600 }));
  context.inspectFrameTiming(1, { data: new ArrayBuffer(0) }, {
    segment: { getStartTime: () => 2, getEndTime: () => 4 },
  });
  press("ArrowRight", true);
  assert.equal(video.currentTime, 1 + 1 / 60);
  press("ArrowLeft", true);
  assert.equal(video.currentTime, 1);
  video.currentTime = 2;
  press("ArrowRight", true);
  assert.equal(video.currentTime, 2 + 1 / 25);
});

test("frame step ignores startup gaps and a TS rate inferred from non-adjacent frames", () => {
  const measured = estimateFrameDuration([0.2, 0.1, 1/60, 1/60, 2/60, 1/60, 1/60]);
  assert.equal(measured, 1 / 60);
  assert.equal(frameStepSeconds(15, measured), 1 / 60);
  assert.equal(frameStepSeconds(60, 1 / 30), 1 / 60);
  assert.equal(frameStepSeconds(60000 / 1001, 0.017), 1001 / 60000);
  assert.equal(frameStepSeconds(undefined, 1 / 25), 1 / 25);
  assert.equal(frameStepSeconds(0), 1 / 30);
});
