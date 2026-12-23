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
        if (/\/(ImportVideoDialog|ScreenshotGallery|UploadEditor|UploadSourceDialog)\.svelte$/.test(id)) return "\0dialog";
      },
      load(id) {
        if (id === "\0events") return "export const createEventClient = () => ({ listen: async () => () => {} });";
        if (id === "\0dialog") return `
          export default function Dialog(_, props) {
            if (props.onImported) window.finishImport = props.onImported;
            if (props.onPick) {
              window.pickUpload = props.onPick;
              window.cancelPick = props.onClose;
            }
            if (props.upload) window.openedDraft = props.upload.id;
          }
        `;
        if (id === "\0icons") return { code: "export default new Proxy({}, { get: () => () => {} });", syntheticNamedExports: true };
        if (id === `\0${entry}`) return `
          import { mount } from "svelte";
          import Material from "/src/page/Material.svelte";
          import Clip from "/src/page/Clip.svelte";
          import Upload from "/src/page/Upload.svelte";
          import { requestUpload } from "/src/lib/uploads";
          import { get } from "svelte/store";
          import { commands } from "/src/lib/stores/commands";
          window.requestUpload = requestUpload;
          window.newUpload = () => get(commands).find(command => command.id === "upload:new").run();
          mount({ material: Material, project: Clip, upload: Upload }[window.page], { target: document.body });
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  code = bundle.output.find(file => file.type === "chunk").code;
});

async function materialPage(t, snapshot = videos => videos, page = "material") {
  const { window } = new JSDOM("<!doctype html><body></body>", {
    url: "https://bsr.example", runScripts: "outside-only", pretendToBeVisual: true,
  });
  t.after(() => window.close());
  window.page = page;
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  const videos = ["", "shared #1.jpg", "shared #1.jpg"].map((cover, id) => Object.freeze({
    id, cover, room_id: id === 1 ? "1" : "2", file: `${id}.mp4`, title: `clip ${id}`,
    platform: "imported", length: 5, size: 100, created_at: `2026-01-0${id + 1}`,
  }));
  const list = { material: "get_all_videos", project: "get_projects", upload: "get_uploads" }[page];
  const response = data => ({ ok: true, json: async () => ({ code: 0, data }) });
  window.fetch = async url => {
    if (page === "upload" && url === "/api/get_tasks") return response([]);
    if (page === "upload" && url === "/api/get_accounts") return response({ accounts: [] });
    assert.equal(url, `/api/${list}`);
    return response(snapshot(videos));
  };
  window.eval(code);
  await settle();
  return window;
}

for (const projects of [false, true]) {
  test(`${projects ? "project" : "material"} note saves cannot dismiss a later draft`, async t => {
    const window = await materialPage(t, videos => videos.map(v => ({
      ...v, note: "", updated_at: v.created_at, display_cover: "", duration: 5, clip_count: 1,
    })), projects ? "project" : "material");
    const { document } = window;
    const load = window.fetch;
    const saves = [];
    window.fetch = (url, options) => {
      if (!url.startsWith("/api/update_")) return load(url);
      return new Promise(resolve => saves.push({
        url, args: JSON.parse(options.body),
        finish: () => resolve({ ok: true, json: async () => ({ code: 0, data: null }) }),
      }));
    };
    const edit = index => document.querySelectorAll('button[title="编辑备注"]')[index].click();
    const button = label => [...document.querySelectorAll('[role="dialog"] button')]
      .find(node => node.textContent.trim() === label);
    const field = () => document.querySelector('[role="dialog"] textarea');
    const type = text => {
      field().value = text;
      field().dispatchEvent(new window.Event("input", { bubbles: true }));
    };
    edit(0);
    await settle();
    type(" old ");
    button("保存").click();
    await settle();
    button("取消").click();
    await settle();
    edit(1);
    await settle();
    type("new draft");
    saves[0].finish();
    await settle();
    assert.equal(field()?.value, "new draft");
    assert.equal(saves[0].url, projects ? "/api/update_project_info" : "/api/update_video_note");
    assert.deepEqual(saves[0].args, { id: 2, note: projects ? "old" : " old " });

    button("保存").click();
    const shortcut = new window.KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, bubbles: true, cancelable: true });
    field().dispatchEvent(shortcut);
    assert.equal(shortcut.defaultPrevented, true);
    type("newer draft");
    await settle();
    assert.equal(saves.length, 2);
    assert.deepEqual(saves[1].args, { id: 1, note: "new draft" });
    saves[1].finish();
    await settle();
    assert.equal(field()?.value, "newer draft");
    button("保存").click();
    await settle();
    assert.deepEqual(saves[2].args, { id: 1, note: "newer draft" });
    button("取消").click();
    await settle();
    edit(1);
    await settle();
    type("newer draft");
    assert.equal(button("保存").disabled, true);
    saves[2].finish();
    await settle();
    assert.equal(field()?.value, "newer draft", "same row and text, different editing session");
    assert.equal(button("保存").disabled, false);
    field().dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }));
    await settle();
    saves[3].finish();
    await settle();
    assert.equal(field(), null);
  });
}

test("import completion stays loading through a queued refresh without hiding rows on background sync", async t => {
  const window = await materialPage(t);
  const requests = [];
  window.fetch = url => new Promise(resolve => {
    assert.equal(url, "/api/get_all_videos");
    requests.push(data => resolve({ ok: true, json: async () => ({ code: 0, data }) }));
  });
  window.dispatchEvent(new window.Event("online"));
  await settle();
  assert.equal(window.document.querySelectorAll("tbody tr").length, 3);
  window.finishImport();
  await settle();
  assert.equal(requests.length, 1);
  assert.match(window.document.body.textContent, /加载中/);

  requests[0]([]);
  await settle();
  assert.equal(requests.length, 2);
  assert.match(window.document.body.textContent, /加载中/);
  requests[1]([{ id: 4, file: "imported.mp4", cover: "", room_id: "1", length: 5, size: 100 }]);
  await settle();
  assert.doesNotMatch(window.document.body.textContent, /加载中/);
  assert.match(window.document.body.textContent, /imported\.mp4/);
});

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

test("upload covers share encoded paths but keep each draft's own version", async t => {
  let revision = 0;
  const window = await materialPage(t, videos => videos.map(({ id, cover }) => ({
    id, source: "material", status: "draft", cover: "unused.jpg", display_cover: cover,
    profile: JSON.stringify({ title: `draft ${id}` }), updated_at: `2026-01-0${id + 1}T00:00:0${revision}+08:00`,
  })), "upload");
  const covers = () => [...window.document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('img[alt="封面"]')?.getAttribute("src") ?? "");
  const url = (day, version) => `/output/shared%20%231.jpg?t=2026-01-0${day}T00%3A00%3A0${version}%2B08%3A00`;
  assert.deepEqual(covers(), ["", url(2, 0), url(3, 0)]);

  let encodings = 0;
  window.encodeURIComponent = value => {
    if (value === "shared #1.jpg") encodings++;
    return encodeURIComponent(value);
  };
  revision++;
  window.dispatchEvent(new window.Event("online"));
  await settle();
  assert.deepEqual(covers(), ["", url(2, 1), url(3, 1)]);
  assert.equal(encodings, 1);
});

test("failed upload refreshes keep rows visible but cannot authorize stale drafts or previews", async t => {
  let id = 5;
  const window = await materialPage(t, () => [{
    id, source: "material", source_id: 3, status: "draft", source_state: "material",
    display_cover: "", profile: JSON.stringify({ title: `draft ${id}` }),
  }], "upload");
  const load = window.fetch;
  const alerts = [];
  const calls = [];
  window.alert = message => alerts.push(message);
  window.console.error = () => {};
  window.fetch = async url => {
    calls.push(url);
    if (url === "/api/get_uploads") throw new Error("offline");
    return load(url);
  };
  window.requestUpload("material", 3);
  await settle();
  assert.equal(window.openedDraft, undefined);
  assert.match(window.document.body.textContent, /draft 5/);
  assert.match(alerts[0], /新建投稿失败/);

  window.newUpload();
  await settle();
  await window.pickUpload({ source: "project", item: { id: 7, title: "project" } });
  assert.equal(alerts.length, 2);
  assert.deepEqual(calls, ["/api/get_uploads", "/api/get_uploads"]);

  id = 6;
  window.fetch = load;
  await window.pickUpload({ source: "material", item: { id: 3 } });
  await settle();
  assert.equal(window.openedDraft, 6);
});

test("file previews do not need a successful upload list refresh", async t => {
  const window = await materialPage(t, () => [], "upload");
  const load = window.fetch;
  const calls = [];
  window.console.error = () => {};
  window.fetch = async url => {
    if (url === "/api/get_tasks") return load(url);
    calls.push(url);
    if (url === "/api/get_uploads") throw new Error("offline");
    return { ok: true, json: async () => ({ code: 0, data: { id: 0 } }) };
  };
  window.dispatchEvent(new window.Event("online"));
  await settle();
  window.newUpload();
  await settle();
  await window.pickUpload({ source: "file", file: "recording.mp4" });
  await settle();
  assert.equal(window.openedDraft, 0);
  assert.deepEqual(calls, ["/api/get_uploads", "/api/preview_upload"]);
});

test("cancelled upload previews cannot reopen the editor or report stale failures", async t => {
  const window = await materialPage(t, () => [], "upload");
  const alerts = [];
  const requests = [];
  window.alert = message => alerts.push(message);
  window.fetch = url => new Promise((resolve, reject) => {
    assert.equal(url, "/api/preview_upload");
    requests.push({ finish: () => resolve({ ok: true, json: async () => ({ code: 0, data: { id: 0 } }) }), reject });
  });
  async function openPicker() {
    window.newUpload();
    await settle();
  }
  const pick = () => window.pickUpload({ source: "file", file: "recording.mp4" });
  await openPicker();
  const first = pick();
  window.cancelPick();
  await settle();
  await openPicker();
  const second = pick();
  requests[0].finish();
  await first;
  await settle();
  assert.equal(window.openedDraft, undefined);
  window.cancelPick();
  requests[1].reject(new Error("cancelled preview"));
  await second;
  await settle();
  assert.deepEqual(alerts, []);

  await openPicker();
  const retry = pick();
  requests[2].finish();
  await retry;
  await settle();
  assert.equal(window.openedDraft, 0);
});

test("opening a saved upload supersedes a pending cross-page draft request", async t => {
  const window = await materialPage(t, () => [1, 2].map(id => ({
    id, source: "material", source_id: id, status: "draft", source_state: "material",
    display_cover: "", profile: JSON.stringify({ title: `draft ${id}` }),
  })), "upload");
  const load = window.fetch;
  let finish;
  window.fetch = url => url === "/api/get_uploads"
    ? new Promise(resolve => { finish = () => resolve(load(url)); })
    : load(url);
  window.requestUpload("material", 1);
  await settle();
  window.document.querySelectorAll('button[title="编辑投稿"]')[1].click();
  await settle();
  assert.equal(window.openedDraft, 2);
  finish();
  await settle();
  assert.equal(window.openedDraft, 2);
});

test("material sorting keeps snapshot order for equal keys in both directions", async t => {
  const { document } = await materialPage(t, ([a, b, c]) => [
    { ...a, title: "Beta", created_at: "2026-01-03T00:00:00Z", duration: 2.5 },
    { ...b, title: "alpha", created_at: "2026-01-01T00:00:00Z" },
    { ...c, title: "BETA", created_at: "2026-01-03T08:00:00+08:00", duration: 2.5 },
  ]);
  const files = () => [...document.querySelectorAll("tbody tr")].map(row =>
    row.querySelector('p[title$=".mp4"]').title);
  async function sort(label) {
    [...document.querySelectorAll("button")].find(button => button.textContent.trim() === label).click();
    await settle();
    return files();
  }
  const first = ["0.mp4", "2.mp4", "1.mp4"];
  const last = ["1.mp4", "0.mp4", "2.mp4"];
  assert.deepEqual(files(), first);
  assert.deepEqual(await sort("创建时间"), last);
  assert.deepEqual(await sort("文件名"), last);
  assert.deepEqual(await sort("文件名"), first);
  assert.deepEqual(await sort("时长"), first);
  assert.deepEqual(await sort("时长"), last);
  assert.deepEqual(await sort("大小"), ["0.mp4", "1.mp4", "2.mp4"]);
  assert.deepEqual(await sort("备注"), ["0.mp4", "1.mp4", "2.mp4"]);
  assert.deepEqual(await sort("直播间号"), last);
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

test("a library refresh drops deleted selections without losing other rooms", async t => {
  let removed = null;
  const window = await materialPage(t, videos =>
    videos.map(row => row.id === removed ? { ...row, id: row.id + 10 } : row));
  const { document } = window;
  const rows = () => [...document.querySelectorAll("tbody input[type=checkbox]")];
  const bar = () => document.querySelector('[aria-label="素材批量操作"]');
  rows()[0].click(); // ID 2, room 2
  rows()[1].click(); // ID 1, room 1
  const room = document.querySelector("select");
  room.selectedIndex = 1;
  room.dispatchEvent(new window.Event("change", { bubbles: true }));
  await settle();
  assert.match(bar().textContent, /已选择 2 个素材/);

  removed = 1;
  window.dispatchEvent(new window.Event("online"));
  await settle();
  assert.deepEqual(rows().map(row => row.checked), [false]);
  assert.match(bar().textContent, /已选择 1 个素材/);

  removed = 2;
  window.dispatchEvent(new window.Event("online"));
  await settle();
  assert.equal(bar(), null);
  assert.equal(rows()[0].checked, false, "a returning ID must not restore a stale selection");
});
