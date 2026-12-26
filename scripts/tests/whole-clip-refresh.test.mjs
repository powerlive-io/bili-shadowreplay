import assert from "node:assert/strict";
import test from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

test("background archive refreshes keep the mounted list and focused form intact", async t => {
  const entry = "virtual:whole-clip-refresh";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "whole-clip-refresh-fixture", enforce: "pre",
      resolveId(id) {
        if (id === entry) return `\0${entry}`;
        if (id === "./invoker" || id === "../invoker") return "\0mock-invoker";
      },
      load(id) {
        if (id === "\0mock-invoker") return `
          export const invoke = cmd => window.invoke(cmd);
          export const get_static_url = async () => "";
          export const listen = async () => () => {};
        `;
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import Modal from "/src/lib/components/GenerateWholeClipModal.svelte";
          const view = mount(Modal, { target: document.body, intro: false,
            props: { showModal: true, archive: window.archive, roomId: window.archive.room_id } });
          window.cleanup = () => unmount(view);
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } },
  });

  const { window: w } = new JSDOM("", { runScripts: "outside-only", pretendToBeVisual: true });
  t.after(async () => { try { await w.cleanup?.(); } finally { w.close(); } });
  const doc = w.document;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  let request = Promise.withResolvers();
  w.invoke = command => {
    assert.equal(command, "get_archives_by_parent_id");
    return request.promise;
  };
  w.archive = { platform: "bilibili", room_id: "1", parent_id: "group", live_id: "1",
    title: "First", created_at: "2026-01-01", length: 60, size: 1024 };
  const second = { ...w.archive, live_id: "2", title: "Second", created_at: "2026-01-02", length: 90, size: 2048 };
  w.eval(bundle.output.find(file => file.type === "chunk").code);
  await settle();
  assert.match(doc.body.textContent, /加载中/);
  request.resolve([second, w.archive]);
  await settle();

  const row = doc.querySelector('[aria-label="选择片段 1"]');
  const name = doc.querySelector('[aria-label="输出文件名"]');
  const reencode = [...doc.querySelectorAll("label")].find(el => el.textContent.trim() === "重新编码").control;
  const button = label => [...doc.querySelectorAll("button")].find(el => el.textContent.trim() === label);
  const submit = button("开始合成");
  const secondRow = doc.querySelector('[aria-label="选择片段 2"]');
  const order = input => input.nextElementSibling.textContent.trim();
  row.click();
  await settle();
  assert.equal(row.checked, false);
  assert.equal(order(secondRow), "1");
  assert.match(doc.body.textContent, /已选 1 个片段 · 总时长 00:01:30 · 总大小 2.00 KiB/);
  row.click();
  await settle();
  row.dispatchEvent(new w.Event("change", { bubbles: true }));
  await settle();
  assert.equal(order(row), "2");
  assert.equal(order(secondRow), "1");
  assert.match(doc.body.textContent, /已选 2 个片段 · 总时长 00:02:30 · 总大小 3.00 KiB/);
  name.focus();

  request = Promise.withResolvers();
  w.dispatchEvent(new w.Event("online")); // Resync, holding the new snapshot in flight.
  await settle();
  assert.ok(row.isConnected, "removing the list collapses the scrollable body");
  assert.equal(doc.activeElement, name);
  assert.equal(reencode.disabled, false);
  assert.equal(submit.disabled, true, "wait for current availability before submitting");
  name.value = "custom.mp4";
  name.dispatchEvent(new w.Event("input", { bubbles: true }));

  t.mock.method(w.console, "error", () => {}, { times: 1 });
  request.reject(new Error("offline"));
  await settle();
  assert.match(doc.querySelector('[role="alert"]').textContent, /offline/);
  assert.ok(row.isConnected);
  assert.equal(doc.activeElement, name);
  assert.equal(submit.disabled, true, "a failed refresh cannot authorize a stale selection");

  request = Promise.withResolvers();
  w.dispatchEvent(new w.Event("online"));
  request.resolve([w.archive, { ...second, storage_available: false }]);
  await settle();
  assert.ok(row.isConnected);
  assert.equal(doc.activeElement, name);
  assert.equal(name.value, "custom.mp4");
  assert.equal(doc.querySelector('[aria-label="选择片段 2"]').checked, false);
  assert.equal(secondRow.disabled, true);
  assert.equal(order(row), "1");
  assert.match(doc.body.textContent, /已选 1 个片段 · 总时长 00:01:00 · 总大小 1.00 KiB/);
  assert.match(doc.querySelector('[role="alert"]').textContent, /部分已选片段/);
  assert.equal(submit.disabled, false);

  request = Promise.withResolvers();
  w.dispatchEvent(new w.Event("online"));
  await settle();
  button("取消全选").click();
  request.resolve([second, w.archive]);
  await settle();
  assert.equal(row.checked, false, "refresh must honor changes made while the request was pending");
  assert.equal(secondRow.disabled, false);
  assert.equal(secondRow.checked, false, "restored storage does not reselect a clip");
  assert.equal(doc.querySelector('[role="alert"]'), null);
  assert.equal(submit.disabled, true);
  button("全选").click();
  await settle();
  assert.equal(row.checked, true);
  assert.equal(secondRow.checked, true);
  assert.equal(order(row), "1");
  assert.equal(order(secondRow), "2");
  assert.equal(submit.disabled, false);
});
