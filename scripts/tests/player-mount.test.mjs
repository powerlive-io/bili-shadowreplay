import assert from "node:assert/strict";
import { resolveObjectURL } from "node:buffer";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = await readFile(new URL("../../src/lib/components/Player.svelte", import.meta.url), "utf8");
const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile("Player.ts", script, ts.ScriptTarget.Latest, true);
const fn = name => parsed.statements.find(node =>
  ts.isFunctionDeclaration(node) && node.name?.text === name);
const hook = name => parsed.statements.find(node =>
  ts.isExpressionStatement(node) && ts.isCallExpression(node.expression) &&
  node.expression.expression.getText(parsed) === name).expression.arguments[0].getText(parsed);
const code = ts.transpileModule(`
  ${fn("mountPlayer").getText(parsed)}
  ${fn("load_metadata").getText(parsed)}
  ${fn("createMasterPlaylistUrl").getText(parsed)}
  ${fn("update_stream_list").getText(parsed)}
  ${fn("scheduleReload").getText(parsed)}
  globalThis.mount = ${hook("onMount")};
  globalThis.dispose = ${hook("onDestroy")};
`, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
const settle = () => new Promise(resolve => setImmediate(resolve));

function fixture(attach = async () => {}) {
  const calls = [];
  const video = { parentElement: {} };
  class Player {
    async attach(element) {
      assert.equal(element, video);
      calls.push("attach");
      await attach();
      calls.push("attached");
    }
    async destroy() { calls.push("destroy-player"); }
  }
  class Overlay {
    constructor(player, container, element) {
      assert.equal(container, video.parentElement);
      assert.equal(element, video);
      this.player = player;
      calls.push("overlay");
    }
    async destroy() {
      calls.push("destroy-ui");
      await this.player.destroy();
    }
  }
  const state = {
    lifetime: new AbortController(), shaka_player: undefined, shaka_ui: undefined, video,
    Blob, URL,
    intervals: [1, 2],
    shaka: { Player, ui: { Overlay }, polyfill: { installAll: () => calls.push("polyfill") } },
    init: async () => calls.push("init"),
    log: { error: (...args) => calls.push(["error", ...args]) },
    alert: message => calls.push(["alert", message]),
    danmuStyle: { stop() {} }, cancelDanmuBatch: undefined, floatingOverlay: undefined,
    clearInterval: id => calls.push(["clear-interval", id]),
    // The global page-load event already fired; there is intentionally no event
    // source here. A late mount must initialize entirely from the component hook.
  };
  vm.runInContext(code, vm.createContext(state));
  return { state, calls };
}

test("a component mounted after the page-load event creates, attaches and initializes its own player", async () => {
  const { state, calls } = fixture();
  state.mount();
  await settle();
  assert.deepEqual(calls, ["polyfill", "overlay", "attach", "attached", "init"]);
  // Opt out of Shaka's one-shot auto scan to avoid an early-mount double player.
  assert.doesNotMatch(source, /data-shaka-player|addEventListener\("shaka-ui-loaded"/);
  assert.match(source, /bind:this=\{video\}/);
});

test("unmount during attach destroys the owned player and never initializes detached controls", async () => {
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  const { state, calls } = fixture(() => pending);
  state.mount();
  state.dispose();
  finish();
  await settle();
  assert.equal(state.lifetime.signal.aborted, true);
  assert.equal(calls.includes("init"), false);
  assert.equal(calls.filter(call => call === "destroy-ui").length, 1);
  assert.equal(calls.filter(call => call === "destroy-player").length, 1);
  assert.ok(calls.some(call => Array.isArray(call) && call[0] === "clear-interval"));
  assert.equal(calls.some(call => Array.isArray(call) && call[0] === "alert"), false);
});

test("unmount aborts playlist loading and discards late recorder lists", async () => {
  const { state } = fixture();
  state.fetch = (_, { signal }) => new Promise((_, reject) => {
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  });
  const other = { room_info: { status: true, room_id: "other" } };
  state.invoke = async () => ({ recorders: [other, { room_info: { status: true, room_id: "current" } }] });
  state.room_id = "current";
  await state.update_stream_list();
  assert.deepEqual(state.recorders, [other]);
  const current = state.recorders;
  state.invoke = async () => ({ recorders: [] });
  const metadata = state.load_metadata("playlist.m3u8");
  const refresh = state.update_stream_list();
  state.dispose();
  await assert.rejects(metadata, { name: "AbortError" });
  await refresh;
  assert.equal(state.recorders, current);
});

test("unmount revokes only the owning player's fMP4 master playlist URL", async () => {
  const first = fixture().state;
  const next = fixture().state;
  const media = "https://example.test/hls/playlist.m3u8?live=1";
  const url = first.createMasterPlaylistUrl(media);
  const replacement = next.createMasterPlaylistUrl(media);
  const manifest = resolveObjectURL(url);
  assert.equal(manifest.type, "application/vnd.apple.mpegurl");
  assert.equal((await manifest.text()).split("\n").at(-1), media);

  first.dispose();
  assert.equal(resolveObjectURL(url), undefined);
  assert.ok(resolveObjectURL(replacement));
  next.dispose();
  assert.equal(resolveObjectURL(replacement), undefined);
});

test("outside clicks stop closing the old playback menu after unmount", () => {
  const { state } = fixture();
  const click = fn("init").body.statements.find(node =>
    ts.isExpressionStatement(node) && ts.isCallExpression(node.expression) &&
    node.expression.expression.getText(parsed) === "document.addEventListener" &&
    node.expression.arguments[0].text === "click");
  state.document = new EventTarget();
  state.playbackRateButton = { contains: () => false };
  state.SettingMenu = { contains: () => false, style: { display: "block" } };
  vm.runInContext(ts.transpileModule(click.getText(parsed), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText, state);
  state.document.dispatchEvent(new Event("click"));
  assert.equal(state.SettingMenu.style.display, "none");
  state.dispose();
  state.SettingMenu.style.display = "block";
  state.document.dispatchEvent(new Event("click"));
  assert.equal(state.SettingMenu.style.display, "block");
});

test("delayed reloads belong to the player that scheduled them", () => {
  const timers = new Map();
  let reloads = 0;
  const page = {
    location: { reload() { assert.equal(this, page.location); reloads++; } },
    setTimeout(callback, delay) { timers.set(callback, delay); return callback; },
    clearTimeout(timer) { timers.delete(timer); },
  };
  const first = Object.assign(fixture().state, page);
  first.scheduleReload(3_000);
  first.scheduleReload(1_000);
  assert.deepEqual([...timers.values()], [3_000, 1_000]);
  first.dispose();
  assert.equal(timers.size, 0);

  const next = Object.assign(fixture().state, page);
  first.scheduleReload(3_000); // A late ended event from the old player.
  next.scheduleReload(1_000);
  assert.deepEqual([...timers.values()], [1_000]);
  for (const callback of timers.keys()) callback();
  assert.equal(reloads, 1);
});

test("availability remount creates a fresh player without another global Shaka event", async () => {
  const first = fixture();
  first.state.mount();
  await settle();
  first.state.dispose();
  const second = fixture();
  second.state.mount();
  await settle();
  assert.notEqual(first.state.shaka_player, second.state.shaka_player);
  assert.ok(second.calls.includes("init"));
});

test("attach errors are reported but expected cancellation during unmount is silent", async () => {
  const failed = fixture(async () => { throw new Error("attach failed"); });
  failed.state.mount();
  await settle();
  assert.equal(failed.calls.includes("init"), false);
  assert.ok(failed.calls.some(call => Array.isArray(call) && call[0] === "alert"));

  let reject;
  const pending = new Promise((_, fail) => { reject = fail; });
  const cancelled = fixture(() => pending);
  cancelled.state.mount();
  cancelled.state.dispose();
  reject(new Error("player destroyed"));
  await settle();
  assert.equal(cancelled.calls.some(call => Array.isArray(call) && call[0] === "alert"), false);
});
