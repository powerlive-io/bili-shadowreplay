import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

async function loadModule(globals = {}) {
  const source = await readFile(new URL("../../src/lib/danmaku-feed.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context: vm.createContext(globals) });
  await module.link(() => {
    throw new Error("danmaku-feed.ts must be self-contained");
  });
  await module.evaluate();
  return module.namespace;
}

const playing = (now, more = {}) => ({ now, offset: 0, paused: false, atLiveEdge: false, ...more });
const plain = (step) => ({ clear: step.clear, live: step.live, from: step.from });

test("playing on hands over each stretch once; starting catches up", async () => {
  const { createDanmakuFeed } = await loadModule();
  const feed = createDanmakuFeed();
  assert.deepEqual(plain(feed.step(playing(60_000))), { clear: true, live: false, from: 40_000 });
  assert.deepEqual(plain(feed.step(playing(60_200))), { clear: false, live: false, from: 60_000 });
  // At 5× a step moves about a second: still playing on.
  assert.deepEqual(plain(feed.step(playing(61_200))), { clear: false, live: false, from: 60_200 });
});

test("a seek, a changed offset, moving back or far ahead start over, also while paused", async () => {
  const { createDanmakuFeed } = await loadModule();
  const feed = createDanmakuFeed();
  feed.step(playing(10_000));
  // Paused, nothing more is due.
  assert.deepEqual(plain(feed.step(playing(10_000, { paused: true }))), { clear: false, live: false, from: null });
  // A seek while paused: what is on screen there, at once.
  feed.reset();
  assert.deepEqual(plain(feed.step(playing(50_000, { paused: true }))), { clear: true, live: false, from: 30_000 });
  assert.deepEqual(plain(feed.step(playing(50_000, { paused: true }))), { clear: false, live: false, from: null });
  // A changed offset while paused.
  assert.deepEqual(plain(feed.step(playing(53_000, { paused: true, offset: 3000 }))), { clear: true, live: false, from: 33_000 });
  // Back, and far ahead, while playing.
  assert.deepEqual(plain(feed.step(playing(40_000, { offset: 3000 }))), { clear: true, live: false, from: 20_000 });
  assert.deepEqual(plain(feed.step(playing(42_500, { offset: 3000 }))), { clear: true, live: false, from: 22_500 });
  assert.deepEqual(plain(feed.step(playing(44_000, { offset: 3000 }))), { clear: false, live: false, from: 42_500 });
});

test("crossing the live edge starts over both ways", async () => {
  const { createDanmakuFeed } = await loadModule();
  const feed = createDanmakuFeed();
  feed.step(playing(10_000));
  feed.step(playing(10_200));
  // Caught up with live: recorded danmaku go, live ones come as they arrive.
  assert.deepEqual(plain(feed.step(playing(10_400, { atLiveEdge: true }))), { clear: true, live: true, from: null });
  assert.deepEqual(plain(feed.step(playing(10_600, { atLiveEdge: true }))), { clear: false, live: true, from: null });
  // Paused at the live edge, live danmaku still come.
  assert.deepEqual(plain(feed.step(playing(10_600, { atLiveEdge: true, paused: true }))), { clear: false, live: true, from: null });
  // Fallen behind: live danmaku go, recorded ones catch up.
  assert.deepEqual(plain(feed.step(playing(10_800))), { clear: true, live: false, from: -9_200 });
  assert.deepEqual(plain(feed.step(playing(11_000))), { clear: false, live: false, from: 10_800 });
});

test("paused behind the live edge, live danmaku are not drawn", async () => {
  const { createDanmakuFeed } = await loadModule();
  const feed = createDanmakuFeed();
  feed.step(playing(10_000));
  // Nothing recorded is due while paused, and live ones are not drawn either.
  assert.deepEqual(plain(feed.step(playing(10_000, { paused: true }))), { clear: false, live: false, from: null });
  assert.deepEqual(plain(feed.step(playing(10_200))), { clear: false, live: false, from: 10_000 });
});

async function renderingHarness() {
  const document = Object.assign(new EventTarget(), { hidden: false });
  const frames = new Map();
  const timers = new Map();
  let id = 0;
  let now = 0;
  const { startDanmakuRendering, createDanmakuFeed } = await loadModule({
    document,
    performance: { now: () => now },
    requestAnimationFrame: (callback) => (frames.set(++id, callback), id),
    cancelAnimationFrame: (id) => frames.delete(id),
    setTimeout: (callback) => (timers.set(++id, callback), id),
    clearTimeout: (id) => timers.delete(id),
  });
  function flush(callbacks) {
    for (const [id, callback] of [...callbacks]) {
      if (callbacks.delete(id)) callback();
    }
  }
  return {
    startDanmakuRendering,
    createDanmakuFeed,
    frames,
    timers,
    setHidden(hidden) {
      document.hidden = hidden;
      document.dispatchEvent(new Event("visibilitychange"));
    },
    paint: () => flush(frames),
    tick(at) {
      now = at;
      flush(timers);
    },
  };
}

test("hiding cancels rendering; return rebuilds from the current playback time even while paused", async () => {
  const h = await renderingHarness();
  const feed = h.createDanmakuFeed();
  const steps = [];
  let playback = 60_000;
  let cleared = 0;
  h.setHidden(true);
  const rendering = h.startDanmakuRendering(
    () => steps.push(plain(feed.step(playing(playback, { paused: true })))),
    () => {
      cleared++;
      feed.reset();
    },
  );
  assert.equal(h.frames.size, 0);
  h.setHidden(false);
  h.paint();
  assert.equal(rendering.canDrawLive(), true);
  h.tick(200); // The next frame is already queued when the window is hidden.
  assert.equal(h.frames.size, 1);
  h.setHidden(true);
  assert.equal(cleared, 2);
  assert.equal(rendering.canDrawLive(), false);
  assert.equal(h.frames.size + h.timers.size, 0);
  playback = 180_000;
  rendering.request(); // History loading or a resize can request a refresh.
  h.tick(120_000);
  h.paint();
  assert.equal(steps.length, 1);

  h.setHidden(false);
  assert.equal(rendering.canDrawLive(), false);
  h.paint();
  assert.deepEqual(steps[1], { clear: true, live: false, from: 160_000 });
  assert.equal(rendering.canDrawLive(), true);

  rendering.stop();
  assert.equal(h.frames.size + h.timers.size, 0);
  h.setHidden(true);
  h.setHidden(false);
  assert.equal(cleared, 2);
  assert.equal(h.frames.size + h.timers.size, 0);
});

test("occlusion without a visibility event cannot pile up feed steps and suspends live drawing", async () => {
  const h = await renderingHarness();
  const events = [];
  const rendering = h.startDanmakuRendering(() => events.push("draw"), () => events.push("clear"));
  h.paint();
  for (let at = 200; at <= 60_000; at += 200) {
    h.tick(at);
    rendering.request();
  }
  assert.deepEqual(events, ["draw"]);
  assert.equal(h.frames.size, 1);
  assert.equal(rendering.canDrawLive(), false);

  h.paint();
  assert.deepEqual(events, ["draw", "clear", "draw"]);
  assert.equal(rendering.canDrawLive(), true);
  h.tick(60_200);
  h.paint();
  assert.deepEqual(events, ["draw", "clear", "draw", "draw"]);
  rendering.stop();
});
