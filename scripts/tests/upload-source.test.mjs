import assert from "node:assert/strict";
import test from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

const settle = () => new Promise(resolve => setImmediate(resolve));

test("a web upload draft can only use a completed file selection", async t => {
  const entry = "virtual:upload-source";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "upload-source-fixture", enforce: "pre",
      resolveId(id) { if ([entry, "../../invoker", "lucide-svelte"].includes(id)) return `\0${id}`; },
      load(id) {
        if (id === "\0lucide-svelte") return `
          const icon = () => {};
          export { icon as Clapperboard, icon as FileVideo, icon as Film, icon as FolderOpen,
            icon as Loader2, icon as RefreshCw, icon as Search, icon as X };
        `;
        if (id === "\0../../invoker") return "export const TAURI_ENV = false, invoke = async () => [], withOutputCovers = async rows => rows;";
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import Dialog from "/src/lib/components/upload/UploadSourceDialog.svelte";
          const dialog = mount(Dialog, {
            target: document.body,
            props: { onPick: window.pick, onClose: () => unmount(dialog) },
          });
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  const { window } = new JSDOM("<!doctype html><body></body>", {
    url: "https://bsr.example", runScripts: "outside-only",
  });
  t.after(() => window.close());
  const picked = [], alerts = [];
  window.pick = async pick => picked.push(pick.file);
  window.alert = message => alerts.push(message);
  let request;
  window.XMLHttpRequest = class {
    upload = new window.EventTarget();
    open() {}
    send() { request = this; }
    abort() { this.aborted = true; this.onabort(); }
    finish(filePath) {
      this.status = 200;
      this.response = { code: 0, data: { filePath } };
      this.onload();
    }
  };
  window.eval(bundle.output.find(file => file.type === "chunk").code);
  const button = text => [...window.document.querySelectorAll("button")].find(b => b.textContent.trim() === text);
  button("视频文件").click();
  await settle();
  const input = window.document.querySelector('input[type="file"]');
  function select(name) {
    Object.defineProperty(input, "files", { configurable: true, value: [new window.File(["video"], name)] });
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
    return request;
  }

  select("first.mp4").finish("/first.mp4");
  await settle();
  assert.equal(button("下一步").disabled, false);
  const retry = select("second.mp4");
  retry.upload.dispatchEvent(new window.ProgressEvent("progress", { lengthComputable: true, loaded: 3, total: 4 }));
  await settle();
  assert.match(window.document.body.textContent, /上传中 75%/);
  assert.equal(button("下一步").disabled, true);
  button("下一步").click();
  assert.deepEqual(picked, []);
  retry.onerror();
  await settle();
  assert.match(alerts.pop(), /网络错误/);
  button("下一步").click();
  await settle();
  assert.deepEqual(picked, ["/first.mp4"]);

  select("second.mp4").finish("/second.mp4");
  await settle();
  button("下一步").click();
  await settle();
  assert.deepEqual(picked, ["/first.mp4", "/second.mp4"]);
  const pending = select("third.mp4");
  button("取消").click();
  await settle();
  assert.equal(pending.aborted, true);
  assert.deepEqual(alerts, []);
});
