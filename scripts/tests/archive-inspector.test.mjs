import assert from "node:assert/strict";
import test from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

test("preview follows the breakpoint until the user chooses an inspector state", async t => {
  const entry = "virtual:preview";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "preview-fixture", enforce: "pre",
      resolveId(id) {
        if (id === entry || id === "socket.io-client") return `\0${id}`;
        if (id === "./lib/components/Player.svelte") return "\0mock-player";
      },
      load(id) {
        if (id === "\0mock-player") return "export default () => ({ canSaveScreenshot: () => false });";
        if (id === "\0socket.io-client") return "export const io = () => ({ on() {}, onAny() {} });";
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import Preview from "/src/AppLive.svelte";
          const preview = mount(Preview, { target: document.body });
          window.cleanup = () => unmount(preview);
        `;
      },
    }],
    build: { write: false, minify: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  const { window: w } = new JSDOM("<body></body>", {
    url: "https://bsr.example/index_live.html?platform=bilibili&room_id=17&live_id=123",
    runScripts: "outside-only", pretendToBeVisual: true,
  });
  t.after(async () => { try { await w.cleanup?.(); } finally { w.close(); } });
  w.localStorage.setItem("endpoint", w.location.origin);
  w.fetch = async url => ({
    ok: true, json: async () => ({ code: 0, data: url.endsWith("/get_archive") ? { title: "Preview" } : [] }),
  });
  const media = Object.assign(new w.EventTarget(), { matches: false });
  w.matchMedia = () => media;
  w.eval(bundle.output.find(file => file.type === "chunk").code);
  const settle = () => new Promise(resolve => setImmediate(resolve));
  await settle();

  const toggle = w.document.querySelector('button[aria-label="收起素材检查器"]');
  assert.ok(toggle, "wide previews start with the inspector open");
  async function resize(compact, open) {
    media.matches = compact;
    media.dispatchEvent(new w.Event("change"));
    await settle();
    assert.equal(w.document.querySelector(".preview-workspace").classList.contains("compact"), compact);
    assert.equal(toggle.getAttribute("aria-pressed"), String(open));
    assert.equal(!!w.document.querySelector('aside[aria-label="素材检查器"]'), open);
  }

  await resize(true, false);
  await resize(false, true);
  toggle.click(); // Close in a wide window, then shrink and restore it.
  await resize(true, false);
  await resize(false, false);
  await resize(true, false);
  toggle.click(); // Open in a narrow window, then maximize and restore it.
  await resize(false, true);
  await resize(true, true);
});
