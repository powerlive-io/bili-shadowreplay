import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

const settle = () => new Promise(resolve => setImmediate(resolve));

let code;
before(async () => {
  const entry = "virtual:upload-source";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "upload-source-fixture", enforce: "pre",
      resolveId(id) { if ([entry, "../../invoker", "@tauri-apps/plugin-dialog", "lucide-svelte"].includes(id)) return `\0${id}`; },
      load(id) {
        if (id === "\0lucide-svelte") return `
          const icon = () => {};
          export { icon as Clapperboard, icon as FileVideo, icon as Film, icon as FolderOpen,
            icon as Loader2, icon as RefreshCw, icon as Search, icon as X };
        `;
        if (id === "\0@tauri-apps/plugin-dialog") return "export const open = window.openDialog;";
        if (id === "\0../../invoker") return "export const TAURI_ENV = !!window.openDialog, invoke = window.invoke, withOutputCovers = async rows => rows;";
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
  code = bundle.output.find(file => file.type === "chunk").code;
});

async function picker(t, { openDialog, invoke = async () => [] } = {}) {
  const { window } = new JSDOM("<!doctype html><body></body>", {
    url: "https://bsr.example", runScripts: "outside-only",
  });
  t.after(() => window.close());
  const picked = [], alerts = [];
  window.pick = async pick => picked.push(pick.source === "file" ? pick.file : [pick.source, pick.item.id]);
  window.alert = message => alerts.push(message);
  window.openDialog = openDialog;
  window.invoke = invoke;
  window.eval(code);
  const button = text => [...window.document.querySelectorAll("button")].find(b => b.textContent.trim() === text);
  button("视频文件").click();
  await settle();
  return { window, button, picked, alerts };
}

for (const [tab, source] of [["素材", "material"], ["切片", "project"]]) {
  test(`${source} picks must be visible in the current search results`, async t => {
    const { window, button, picked } = await picker(t, {
      invoke: async () => ["First", "Second"].map((title, id) => ({
        id, title, file: `${title}.mp4`, note: "", duration: 5, clip_count: 1,
      })),
    });
    button(tab).click();
    await settle();
    const input = window.document.querySelector('input[placeholder="搜索标题或备注"]');
    const search = async value => {
      input.value = value;
      input.dispatchEvent(new window.Event("input", { bubbles: true }));
      await settle();
    };
    const first = () => window.document.querySelector('span[title="First"]').closest("button");
    first().click();
    await settle();
    assert.equal(button("下一步").disabled, false);
    for (const query of ["second", "no matches"]) {
      await search(query);
      assert.equal(button("下一步").disabled, true);
      button("下一步").click();
      assert.deepEqual(picked, []);
    }
    await search("");
    assert.equal(first().getAttribute("aria-pressed"), "true");
    button("下一步").click();
    assert.deepEqual(picked, [[source, 0]]);
  });
}

test("closing the picker silences pending source and desktop picker errors", async t => {
  let failList, failDialog;
  const { button, alerts } = await picker(t, {
    invoke: command => command === "get_projects" ? new Promise((_, reject) => { failList = reject; }) : [],
    openDialog: () => new Promise((_, reject) => { failDialog = reject; }),
  });
  button("选择文件").click();
  button("取消").click();
  failList(new Error("offline"));
  failDialog(new Error("busy"));
  await settle();
  assert.deepEqual(alerts, []);
});

test("desktop picker errors remain visible and a late selection skips file size lookup", async t => {
  const calls = [];
  let finish;
  const { button, alerts } = await picker(t, {
    invoke: async command => { calls.push(command); return []; },
    openDialog: () => new Promise((resolve, reject) => { finish = { resolve, reject }; }),
  });
  button("选择文件").click();
  finish.reject(new Error("busy"));
  await settle();
  assert.match(alerts.pop(), /选择文件失败.*busy/);
  button("选择文件").click();
  button("取消").click();
  finish.resolve("late.mp4");
  await settle();
  assert.ok(!calls.includes("get_file_size"));
  assert.deepEqual(alerts, []);
});

test("a delayed desktop file size belongs only to its selection", async t => {
  const sizes = [];
  const { window, button, picked } = await picker(t, {
    openDialog: async () => "recording.mp4",
    invoke: command => command === "get_file_size"
      ? new Promise(resolve => sizes.push(resolve))
      : [],
  });
  button("选择文件").click();
  await settle();
  button("重新选择").click();
  await settle();
  sizes[1](2048);
  await settle();
  sizes[0](1024);
  await settle();
  assert.match(window.document.body.textContent, /2 KB/);
  button("下一步").click();
  assert.deepEqual(picked, ["recording.mp4"]);
});

test("a web upload draft can only use a completed file selection", async t => {
  const { window, button, picked, alerts } = await picker(t);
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
