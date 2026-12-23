import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

const settle = () => new Promise(resolve => setImmediate(resolve));

let code;
before(async () => {
  const entry = "virtual:material-list";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "material-list-fixture", enforce: "pre",
      resolveId(id, importer) {
        if (id === entry) return `\0${id}`;
        if (id === "./events" && importer?.endsWith("/invoker.ts")) return "\0events";
        if (id === "lucide-svelte" || id === "flowbite-svelte-icons") return "\0icons";
        if (/\/(ImportVideoDialog|ScreenshotGallery)\.svelte$/.test(id)) return "\0dialog";
      },
      load(id) {
        if (id === "\0events") return "export const createEventClient = () => ({ listen: async () => () => {} });";
        if (id === "\0dialog") return "export default function Dialog() {}";
        if (id === "\0icons") return { code: "export default new Proxy({}, { get: () => () => {} });", syntheticNamedExports: true };
        if (id === `\0${entry}`) return `
          import { mount } from "svelte";
          import Material from "/src/page/Material.svelte";
          mount(Material, { target: document.body });
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  code = bundle.output.find(file => file.type === "chunk").code;
});

async function materialPage(t) {
  const { window } = new JSDOM("<!doctype html><body></body>", {
    url: "https://bsr.example", runScripts: "outside-only", pretendToBeVisual: true,
  });
  t.after(() => window.close());
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  const videos = ["", "shared #1.jpg", "shared #1.jpg"].map((cover, id) => Object.freeze({
    id, cover, room_id: id === 1 ? "1" : "2", file: `${id}.mp4`, title: `clip ${id}`,
    platform: "imported", length: 5, size: 100, created_at: `2026-01-0${id + 1}`,
  }));
  window.fetch = async url => {
    assert.equal(url, "/api/get_all_videos");
    return { ok: true, json: async () => ({ code: 0, data: videos }) };
  };
  window.eval(code);
  await settle();
  return window;
}

test("material covers skip empty paths and recover on the next list refresh", async t => {
  const window = await materialPage(t);
  const covers = () => [...window.document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('img[alt="封面"]')?.getAttribute("src") ?? "");
  const shared = "/output/shared%20%231.jpg";
  assert.deepEqual(covers(), [shared, shared, ""]);
  assert.deepEqual([...window.document.querySelectorAll("select option")].map(o => o.textContent),
    ["所有直播间", "1", "2"]);

  window.document.querySelector('img[alt="封面"]').dispatchEvent(new window.Event("error"));
  await settle();
  assert.deepEqual(covers(), ["", shared, ""]);
  window.dispatchEvent(new window.Event("online"));
  await settle();
  assert.deepEqual(covers(), [shared, shared, ""]);
});

test("material select-all reflects and toggles only rows in the current room filter", async t => {
  const window = await materialPage(t);
  const room = window.document.querySelector("select");
  const header = () => window.document.querySelector("thead input[type=checkbox]");
  const rows = () => [...window.document.querySelectorAll("tbody input[type=checkbox]")];
  async function filter(index) {
    room.selectedIndex = index;
    room.dispatchEvent(new window.Event("change", { bubbles: true }));
    await settle();
  }

  rows()[0].click(); // One selection in room 2, as many as there are rows in room 1.
  await settle();
  assert.equal(header().indeterminate, true);
  await filter(1);
  assert.equal(header().checked, false);
  assert.equal(header().indeterminate, false);
  header().click();
  await settle();
  assert.equal(header().checked, true);
  assert.equal(rows()[0].checked, true);

  await filter(2);
  assert.equal(header().indeterminate, true);
  header().click();
  await settle();
  assert.equal(header().checked, true);
  assert.equal(header().indeterminate, false);
  header().click();
  await settle();
  assert.deepEqual(rows().map(row => row.checked), [false, false]);
  await filter(0);
  assert.deepEqual(rows().map(row => row.checked), [false, true, false]);
  assert.equal(header().indeterminate, true);
});
