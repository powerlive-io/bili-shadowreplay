import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timeFormat = await loadLibModule("time-format");
const name = "录播截图_17_a_b_c_1-02.345.png";

async function fixture(t, { desktop = false, save, pick } = {}) {
  const video = { readyState: 2, videoWidth: 1920, videoHeight: 1080, currentTime: 62.345 };
  let captured;
  const canvas = {
    getContext: () => ({ drawImage(frame) {
      assert.equal(frame, video);
      captured = frame.currentTime;
    } }),
    toBlob: t.mock.fn((done, type) => {
      assert.equal(type, "image/png");
      done(new Blob([String(captured)], { type }));
    }),
  };
  const link = { click: t.mock.fn() };
  globalThis.document = { createElement: tag => {
    if (tag === "canvas") return canvas;
    assert.equal(tag, "a");
    return link;
  } };
  globalThis.HTMLMediaElement = { HAVE_CURRENT_DATA: 2 };
  globalThis.window = { showSaveFilePicker: pick };
  t.after(() => {
    delete globalThis.document;
    delete globalThis.HTMLMediaElement;
    delete globalThis.window;
  });
  const write = t.mock.fn();
  const { saveRecordingScreenshot } = await loadLibModule("recording-screenshot", [], {
    "./time-format": timeFormat, "./web-endpoint": { TAURI_ENV: desktop },
    "@tauri-apps/plugin-dialog": { save }, "@tauri-apps/plugin-fs": { writeFile: write },
  });
  return { video, canvas, link, write, run: () => saveRecordingScreenshot(video, "17", "a/b:c") };
}

test("desktop writes the click-time, full-size frame to the path chosen by the user", async t => {
  const path = "/chosen folder/我的封面.png";
  const f = await fixture(t, { desktop: true, save(options) {
    assert.equal(options.defaultPath, name);
    assert.deepEqual(options.filters[0].extensions, ["png"]);
    f.video.currentTime += 10; // playback continues while the dialog is open
    return path;
  } });
  await f.run();
  assert.deepEqual([f.canvas.width, f.canvas.height], [1920, 1080]);
  assert.deepEqual(f.write.mock.calls[0].arguments, [path, new TextEncoder().encode("62.345")]);
});

test("web opens the picker in the click, then writes and closes the selected file", async t => {
  const chunks = [];
  let picked = false, closed = false;
  const f = await fixture(t, { pick(options) {
    assert.equal(options.suggestedName, name);
    picked = true;
    return { createWritable: () => new WritableStream({
      write(bytes) { chunks.push(bytes); }, close() { closed = true; },
    }) };
  } });
  const saving = f.run();
  assert.ok(picked, "no await before invoking the picker");
  await saving;
  assert.equal(Buffer.concat(chunks).toString(), "62.345");
  assert.ok(closed);
});

for (const desktop of [true, false]) {
  test(`cancelling the ${desktop ? "desktop" : "web"} dialog does not write or download`, async t => {
    const f = await fixture(t, { desktop, save: () => null,
      pick: () => { throw new DOMException("cancelled", "AbortError"); } });
    await f.run();
    assert.equal(f.canvas.toBlob.mock.callCount(), 0);
    assert.equal(f.write.mock.callCount(), 0);
    assert.equal(f.link.click.mock.callCount(), 0);
  });
}

test("without a web picker, download a named PNG and release its URL afterwards", async t => {
  const f = await fixture(t);
  const revoke = t.mock.method(URL, "revokeObjectURL");
  const timer = t.mock.method(globalThis, "setTimeout", () => {});
  await f.run();
  assert.equal(f.link.download, name);
  assert.equal(f.link.click.mock.callCount(), 1);
  assert.equal((await fetch(f.link.href)).headers.get("content-type"), "image/png");
  timer.mock.calls[0].arguments[0]();
  assert.deepEqual(revoke.mock.calls[0].arguments, [f.link.href]);
});

test("seeking, unloaded or audio-only media never opens a save dialog", async t => {
  const f = await fixture(t, { pick: assert.fail });
  for (const patch of [{ seeking: true }, { seeking: false, readyState: 1 }, { readyState: 4, videoWidth: 0 }]) {
    Object.assign(f.video, patch);
    await assert.rejects(f.run(), /没有可截取的视频画面/);
  }
});

test("PNG encoding failures don't create a writable file", async t => {
  const f = await fixture(t, { pick: () => ({ createWritable: assert.fail }) });
  f.canvas.toBlob.mock.mockImplementation(done => done(null));
  await assert.rejects(f.run(), /无法生成 PNG/);
});
