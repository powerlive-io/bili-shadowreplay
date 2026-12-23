import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const settle = () => new Promise(resolve => setImmediate(resolve));

async function fixture(nativeWindow) {
  return loadLibModule("window-chrome", ["svelte/store"], {
    "@tauri-apps/api/window": { getCurrentWindow: () => nativeWindow ?? assert.fail("native call on web") },
    "@tauri-apps/plugin-os": { platform: () => "macos" },
    "./invoker": { TAURI_ENV: Boolean(nativeWindow) },
  });
}

test("web previews never read native window state", async () => {
  const { watchWindowResize, windowState } = await fixture();
  const stop = watchWindowResize(assert.fail, assert.fail);
  const unsubscribe = windowState.subscribe(state => {
    assert.equal(state.fullscreen, false);
    assert.equal(state.maximized, false);
  });
  stop();
  unsubscribe();
});

test("a late resize registration is cleaned up once and cannot refresh a closed preview", async () => {
  const registration = Promise.withResolvers();
  let resize, reads = 0, cleanups = 0;
  const { watchWindowResize } = await fixture({
    onResized(callback) { resize = callback; return registration.promise; },
  });
  const stop = watchWindowResize(() => reads++, assert.fail);
  assert.equal(reads, 1);
  stop();
  resize();
  registration.resolve(() => cleanups++);
  await settle();
  stop();
  assert.equal(cleanups, 1);
  assert.equal(reads, 1);
});

test("only an active preview reports a failed resize registration", async () => {
  const errors = [];
  const { watchWindowResize } = await fixture({
    onResized: async () => { throw new Error("unavailable"); },
  });
  const watch = () => watchWindowResize(() => {}, error => errors.push(error.message));
  const stop = watch();
  watch()();
  await settle();
  assert.deepEqual(errors, ["unavailable"]);
  stop();
});

test("older native reads cannot overwrite a newer resize or a reopened window store", async () => {
  const reads = [], states = [];
  let resize, cleanups = 0;
  const { windowState } = await fixture({
    async onResized(callback) { resize = callback; return () => cleanups++; },
    isMaximized: async () => false,
    isFullscreen() {
      const read = Promise.withResolvers();
      reads.push(read);
      return read.promise;
    },
  });
  const subscribe = () => windowState.subscribe(state => states.push(state.fullscreen));
  const stop = subscribe();
  resize();
  reads[1].resolve(true);
  await settle();
  reads[0].resolve(false);
  await settle();
  assert.deepEqual(states, [false, true]);
  resize();
  stop();
  const close = subscribe();
  reads[3].resolve(true);
  await settle();
  reads[2].resolve(false);
  await settle();
  assert.equal(states.at(-1), true);
  close();
  assert.equal(cleanups, 2);
});
