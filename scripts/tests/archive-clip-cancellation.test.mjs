import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { materialTaskFixture } from "./material-task-fixture.mjs";
import { recordingStorage } from "./recording-storage-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const danmuOffset = await loadLibModule("danmu-offset");
const archiveRanges = await loadLibModule("archive-ranges");

async function fixture({ variant = "primary", withCallback = true, localOffset, savedOffset = null,
  ranges = [{ start: 0, end: 10 }] } = {}) {
  const alerts = [], failures = [], generated = [];
  const { api, ...tasks } = await materialTaskFixture();
  const context = vm.createContext({
    $state: (value) => value,
    $derived: (value) => value,
    $bindable: (value) => value,
    $props: () => ({
      archive: { title: "Archive", room_id: "1", live_id: "2", platform: "bilibili" },
      ranges,
      variant,
      localOffset,
      ...(withCallback ? { onGenerated: (video) => generated.push(video) } : {}),
      onFailed: (message) => failures.push(message),
    }),
    localStorage: { getItem: key => key === "local_offset:2" ? savedOffset : null },
    alert: (message) => alerts.push(message),
  });
  const dependencies = {
    "../archive-ranges": archiveRanges,
    "../danmu-offset": danmuOffset,
    "../recording-storage": recordingStorage,
    svelte: { onMount() {}, onDestroy() {} },
    "lucide-svelte": { Scissors() {} },
    "../project-timeline": {
      defaultRenderSettings: () => ({ codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" }),
    },
    "../material-task": api,
  };
  // Run the component's actual async handler with plain fixture state; no DOM
  // or reactive rendering is needed to reproduce the RPC completion orders.
  const source = await readFile(new URL("../../src/lib/components/ArchiveClipButton.svelte", import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const output = ts.transpileModule(`${script}
    export { generateClip };
    export function configure(settings, danmu, encode = true) {
      renderSettings = settings; embedDanmu = danmu; reencode = encode;
    }
  `, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
  const module = new vm.SourceTextModule(output, { context });
  const linked = new Map();
  await module.link((name) => {
    const exports = dependencies[name];
    if (!linked.has(name)) {
      linked.set(name, new vm.SyntheticModule(Object.keys(exports), function () {
        for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
      }, { context }));
    }
    return linked.get(name);
  });
  await module.evaluate();
  return {
    handlers: module.namespace, alerts, failures, generated, ...tasks,
  };
}

async function startClip(f) {
  const count = f.requests.length;
  const completion = f.handlers.generateClip();
  await Promise.resolve();
  assert.equal(f.requests.length, count + 1);
  return { completion, request: f.requests.at(-1) };
}

test("task metadata mirrors generation options but never retains cover data", async () => {
  const f = await materialTaskFixture();
  const params = { cover: "data:image/png;base64,AAAA", ranges: [{ start: 0, end: 3 }, { start: 5, end: 8 }] };
  const completion = f.api.runMaterialTask(params, {
    createProject: true, merge: true, onGenerated() {}, onFailed: assert.fail,
  });
  const [request] = f.requests;
  assert.equal(request.params.cover, "data:image/png;base64,AAAA");
  assert.equal(request.createProject, true);
  assert.equal(request.merge, true);
  assert.deepEqual(JSON.parse(f.announced[0].metadata), {
    params: { ...params, cover: "" }, create_project: true, merge: true,
  });
  request.resolve({ id: 1 });
  await completion;
  assert.deepEqual(f.settled, [request.eventId]);
});

test("clipping includes ranges without an activation flag and skips explicitly inactive ranges", async () => {
  const ranges = [
    { start: 0, end: 10 },
    { start: 10, end: 20, activated: false },
    { start: 20, end: 30, activated: true },
  ];
  const f = await fixture({ ranges });
  const { completion, request } = await startClip(f);
  assert.deepEqual(request.params.ranges, [ranges[0], ranges[2]]);
  request.resolve({ id: 1 });
  await completion;
});

test("manual clips restore whole offset seconds unless explicitly overridden, including zero", async () => {
  for (const [savedOffset, localOffset, expected] of [
    [null, undefined, 0], ["bad", undefined, 0], ["-2.75", undefined, -2], ["4", 0, 0],
  ]) {
    const f = await fixture({ savedOffset, localOffset });
    const { completion, request } = await startClip(f);
    assert.equal(request.params.local_offset, expected);
    assert.equal(JSON.parse(f.announced[0].metadata).params.local_offset, expected);
    request.resolve({ id: 1 });
    await completion;
  }
});

test("a started clip is announced, highlighted, and settled with its result", async () => {
  const f = await fixture();
  const { completion, request } = await startClip(f);
  assert.equal(f.announced.length, 1);
  assert.equal(f.announced[0].id, request.eventId);
  assert.equal(f.announced[0].task_type, "generate_materials");
  // The cover is a data URL the task list never needs.
  assert.equal(JSON.parse(f.announced[0].metadata).params.cover, "");
  assert.equal(request.params.render_settings, undefined);
  assert.equal(request.params.fix_encoding, false);
  assert.equal(JSON.parse(f.announced[0].metadata).params.render_settings, undefined);
  assert.deepEqual(f.opened, [request.eventId]);
  assert.deepEqual(f.settled, []);

  request.resolve({ id: 1 });
  await completion;
  assert.deepEqual(f.generated, [{ id: 1 }]);
  assert.deepEqual(f.settled, [request.eventId]);
  assert.deepEqual(f.alerts, []);
});

test("a summary highlight generates its material without a completion callback", async () => {
  const f = await fixture({ variant: "compact", withCallback: false });
  const { completion, request } = await startClip(f);
  assert.deepEqual(f.settled, []);
  request.resolve({ id: 1 });
  await completion;
  assert.deepEqual(f.settled, [request.eventId]);
  assert.deepEqual(f.alerts, []);
});

test("material settings are submitted independently of danmaku and snapshotted per task", async () => {
  const f = await fixture();
  const settings = { codec: "h264", priority: "quality", bitrate_kbps: 16000, resolution: "2k" };
  f.handlers.configure(settings, false);
  const first = await startClip(f);
  assert.deepEqual(JSON.parse(JSON.stringify(first.request.params.render_settings)), settings);
  assert.equal(first.request.params.danmu, false);
  settings.codec = "hevc";
  settings.priority = "speed";
  settings.bitrate_kbps = 6000;
  settings.resolution = "4k";
  f.handlers.configure(settings, true);
  const second = await startClip(f);
  assert.deepEqual(JSON.parse(JSON.stringify(second.request.params.render_settings)), settings);
  assert.equal(second.request.params.danmu, true);
  assert.equal(first.request.params.render_settings.codec, "h264");
  assert.equal(first.request.params.render_settings.priority, "quality");
  assert.equal(first.request.params.render_settings.bitrate_kbps, 16000);
  assert.equal(first.request.params.render_settings.resolution, "2k");
  first.request.resolve({ id: 1 });
  second.request.resolve({ id: 2 });
  await Promise.all([first.completion, second.completion]);
});

test("embedded danmaku forces encoding and external danmaku restores the optional choice", async () => {
  const f = await fixture();
  const settings = { codec: "h264", priority: "quality", bitrate_kbps: 16000, resolution: "2k" };
  for (const encode of [false, true]) {
    for (const danmu of [false, true, false]) {
      f.handlers.configure(settings, danmu, encode);
      const { completion, request } = await startClip(f);
      assert.equal(request.params.fix_encoding, danmu || encode);
      assert.deepEqual(
        JSON.parse(JSON.stringify(request.params)).render_settings,
        danmu || encode ? settings : undefined,
      );
      request.resolve({ id: 1 });
      await completion;
    }
  }
});

test("clips can be generated while another is still running", async () => {
  const f = await fixture();
  const first = await startClip(f);
  const second = await startClip(f);
  assert.notEqual(first.request.eventId, second.request.eventId);
  assert.deepEqual(f.opened, [first.request.eventId, second.request.eventId]);

  second.request.resolve({ id: 2 });
  await second.completion;
  first.request.resolve({ id: 1 });
  await first.completion;
  assert.deepEqual(f.generated, [{ id: 2 }, { id: 1 }]);
  assert.deepEqual(f.settled, [second.request.eventId, first.request.eventId]);
});

test("a clip cancelled from the task center fails silently whatever the backend reports", async () => {
  const f = await fixture();
  const { completion, request } = await startClip(f);
  f.cancelled.add(request.eventId);
  request.reject("生成素材任务失败");
  await completion;
  assert.equal(f.cancelled.has(request.eventId), false);
  assert.deepEqual(f.alerts, []);
  assert.deepEqual(f.failures, []);
  assert.deepEqual(f.settled, [request.eventId]);
});

for (const variant of ["primary", "compact"]) {
  test(`task-page cancellation of a ${variant} clip is silent`, async () => {
    // Raw backend rejection and the desktop/web invoke wrappers carry the same
    // terminal cancellation message, with different Error prefixes.
    for (const error of [
      "生成素材任务已取消",
      new Error("Failed to invoke generate_materials:\n生成素材任务已取消"),
      new Error("Failed to invoke generate_materials:\nError: 生成素材任务已取消"),
    ]) {
      const f = await fixture({ variant });
      const { completion, request } = await startClip(f);
      request.reject(error);
      await completion;
      assert.deepEqual(f.alerts, []);
      assert.deepEqual(f.failures, []);
      assert.deepEqual(f.settled, [request.eventId]);
    }
  });
}

test("a real failure alerts and reports once", async () => {
  const f = await fixture();
  const { completion, request } = await startClip(f);
  request.reject("encoder unavailable");
  await completion;
  assert.deepEqual(f.alerts, ["素材生成失败：encoder unavailable"]);
  assert.deepEqual(f.failures, ["encoder unavailable"]);
  assert.deepEqual(f.settled, [request.eventId]);
});
