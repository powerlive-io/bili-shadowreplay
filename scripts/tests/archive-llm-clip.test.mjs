import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { materialTaskFixture } from "./material-task-fixture.mjs";
import { recordingStorage } from "./recording-storage-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const llm = await loadLibModule("llm");
const danmuOffset = await loadLibModule("danmu-offset");

function loadArchiveSummary(invoke) {
  return loadLibModule("archive-summary", [], { "./llm": llm, "./invoker": { invoke } });
}

// One macrotask tick drains every pending microtask, so the run is parked on
// the next unresolved promise (a generateMaterials request) once this settles.
const tick = () => new Promise((resolve) => setImmediate(resolve));

function summary(overrides = {}) {
  return {
    status: "success",
    stage: "",
    highlights_json: JSON.stringify([
      { title: "开场", start_seconds: 10, end_seconds: 70 },
      { title: "连麦", start_seconds: 100, end_seconds: 160 },
      { title: "空段", start_seconds: 200, end_seconds: 200 },
    ]),
    error_message: null,
    ...overrides,
  };
}

async function fixture({ commands = {}, getItem = () => null } = {}) {
  const alerts = [], added = [], removed = [], calls = [];
  const { api, ...tasks } = await materialTaskFixture();
  const archive = { title: "Archive", room_id: "1", live_id: "2", platform: "bilibili", length: 3600 };
  const context = vm.createContext({
    localStorage: { getItem },
    alert: (message) => alerts.push(message),
    // Poll delays resolve immediately so the bounded loop finishes instantly.
    setTimeout: (fn) => { fn(); return 0; },
    window: {
      addEventListener: (...args) => added.push(args),
      removeEventListener: (...args) => removed.push(args),
    },
  });
  const dependencies = {
    "svelte/reactivity": {
      SvelteMap: class {
        #map = new Map();
        get(key) { return this.#map.get(key); }
        set(key, value) { this.#map.set(key, value); }
      },
    },
    "../archives": { archiveKey: (a) => `${a.platform}:${a.room_id}:${a.live_id}` },
    "../archive-summary": await loadArchiveSummary(async (command, args) => {
      calls.push({ command, args });
      const handler = commands[command];
      if (!handler) throw new Error(`unexpected command: ${command}`);
      return handler(args);
    }),
    "../danmu-offset": danmuOffset,
    "../recording-storage": recordingStorage,
    "../material-task": api,
  };
  const source = await readFile(new URL("../../src/lib/components/ArchiveLlmClipButton.svelte", import.meta.url), "utf8");
  const moduleScript = source.match(/<script module lang="ts">([\s\S]*?)<\/script>/)[1];
  const output = ts.transpileModule(`${moduleScript}
    export { llmClipStates as states };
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
    handlers: { generateLlmClips: (options = { danmu: true, renderSettings: { codec: "hevc" }, namePrefix: "" }) =>
      module.namespace.generateLlmClips(archive, options) },
    alerts, calls, added, removed, ...tasks,
    // Registered when a run starts; the same module-level handler is reused.
    unloadHandler: () => added.at(-1)?.[1],
    commandsCalled: (command) => calls.filter((call) => call.command === command),
    state: () => module.namespace.states.get("bilibili:1:2"),
  };
}

function queueSummaries(steps) {
  // Consume in order, then hold the last entry so polls keep seeing it.
  return () => {
    if (steps.length > 1) return steps.shift();
    const last = steps[0];
    return last === undefined ? null : last;
  };
}

// Clips run sequentially: settle the parked request, tick until the next one
// appears, and repeat until the run's completion settles.
async function settleRequests(f, outcome) {
  let handled = 0;
  while (handled < f.requests.length) {
    outcome(f.requests[handled]);
    handled += 1;
    await tick();
  }
}

test("opening and dismissing the confirmation does not start a run", async () => {
  const calls = [];
  const archive = { title: "Archive", length: 3600 };
  const context = vm.createContext({
    $state: value => value, $derived: value => value,
    $props: () => ({ archive, onclose: () => calls.push("close") }),
  });
  const deps = {
    "../page-visibility": { pageVisibility: () => () => true },
    "../project-timeline": { defaultRenderSettings: () => ({ codec: "hevc", bitrate_kbps: 10000 }) },
    "../recording-storage": recordingStorage,
    "./ArchiveLlmClipButton.svelte": { llmClipRunning: () => false, generateLlmClips: (_, options) => calls.push(options) },
  };
  const source = await readFile(new URL("../../src/lib/components/ArchiveLlmClipModal.svelte", import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const module = new vm.SourceTextModule(ts.transpileModule(`${script}
    export { handleKeydown, confirm };
  `, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText, { context });
  await module.link(name => new vm.SyntheticModule(Object.keys(deps[name]), function () {
    for (const [key, value] of Object.entries(deps[name])) this.setExport(key, value);
  }, { context }));
  await module.evaluate();
  assert.deepEqual(calls, []);
  module.namespace.handleKeydown({ key: "Escape", preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(calls, ["close"]);
  module.namespace.confirm();
  assert.deepEqual(JSON.parse(JSON.stringify(calls.slice(1))), [
    { danmu: true, renderSettings: { codec: "hevc", bitrate_kbps: 10000 }, namePrefix: "" }, "close",
  ]);
});

test("summary highlights preserve valid entries in order and ignore malformed ranges", async () => {
  const { parseSummaryHighlights } = await loadArchiveSummary();
  for (const value of [null, undefined, "", "{", "null", "{}"]) {
    assert.deepEqual(parseSummaryHighlights(value), []);
  }
  const full = { title: "First", start_seconds: 5.5, end_seconds: 9, reason: "why", excerpt: "quote" };
  const short = { title: "Second", start_seconds: 0, end_seconds: 1.25 };
  assert.deepEqual(parseSummaryHighlights(JSON.stringify([
    full, null, {}, { ...full, title: 42 }, { ...full, start_seconds: -1 },
    { ...full, end_seconds: "10" }, { ...full, end_seconds: 5 }, { ...full, end_seconds: 5.5 }, short,
  ])), [full, { ...short, reason: "", excerpt: "" }]);
});

test("a damaged summary entry does not block later clips or use up an output number", async () => {
  const highlights_json = JSON.stringify([null, { title: "Valid", start_seconds: 0, end_seconds: 5 }]);
  const f = await fixture({ commands: { get_archive_summary: () => summary({ highlights_json }) } });
  const completion = f.handlers.generateLlmClips({ danmu: false, namePrefix: "clip" });
  await tick();
  assert.equal(f.requests.length, 1);
  assert.equal(f.requests[0].params.output_stem, "clip-01");
  assert.equal(f.requests[0].params.note, "Valid");
  f.requests[0].resolve({ id: 1 });
  await completion;
  assert.equal(f.state().message, "已生成 1/1 个切片");
  assert.deepEqual(f.alerts, []);
});

test("reuses a successful summary and one saved danmu offset for every highlight", async () => {
  let saved = "-2.75";
  const f = await fixture({
    commands: { get_archive_summary: () => summary() },
    getItem: key => key === "local_offset:2" ? saved : null,
  });
  const completion = f.handlers.generateLlmClips();
  await tick();
  assert.equal(f.requests.length, 1);
  assert.deepEqual(f.commandsCalled("generate_archive_summary"), []);
  assert.deepEqual(f.commandsCalled("get_llm_config"), []);

  const first = f.requests[0];
  assert.equal(first.params.note, "开场");
  // Highlights are parsed inside the sandbox realm; round-trip through JSON
  // so the structural comparison does not trip on cross-realm prototypes.
  assert.deepEqual(JSON.parse(JSON.stringify(first.params.ranges)), [{ start: 10, end: 70 }]);
  assert.equal(first.params.danmu, true);
  assert.equal(first.params.fix_encoding, true);
  assert.equal(first.params.output_stem, undefined);
  assert.equal(first.params.local_offset, -2);
  assert.equal(first.params.cover, "");
  assert.equal(first.createProject, false);
  assert.equal(first.merge, false);
  assert.equal(JSON.parse(f.announced[0].metadata).create_project, false);
  assert.equal(JSON.parse(f.announced[0].metadata).merge, false);
  // The second task is not announced until the first one settles.
  assert.deepEqual(f.opened, [first.eventId]);

  saved = "5";
  first.resolve({ id: 1 });
  await tick();
  const second = f.requests[1];
  assert.equal(second.params.local_offset, -2);
  assert.equal(second.params.note, "连麦");
  assert.deepEqual(JSON.parse(JSON.stringify(second.params.ranges)), [{ start: 100, end: 160 }]);
  assert.deepEqual(f.opened, [first.eventId, second.eventId]);
  second.resolve({ id: 2 });
  await completion;

  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已生成 2/2 个切片");
  assert.deepEqual(f.alerts, []);
  assert.deepEqual(f.settled, [first.eventId, second.eventId]);
  // The unload guard is released once the run finishes.
  assert.equal(f.added.length, 1);
  assert.equal(f.removed.length, 1);
});

test("applies confirmed output settings to every highlight and rejects duplicate starts", async () => {
  for (const renderSettings of [undefined, { resolution: "2k", codec: "h264", priority: "quality", bitrate_kbps: 16000 }]) {
    const f = await fixture({ commands: { get_archive_summary: () => summary() } });
    const options = { danmu: false, renderSettings, namePrefix: "连麦精选" };
    const completion = f.handlers.generateLlmClips(options);
    await f.handlers.generateLlmClips(options);
    await tick();
    await settleRequests(f, (request) => request.resolve({ id: 1 }));
    await completion;
    assert.equal(f.commandsCalled("get_archive_summary").length, 1);
    assert.deepEqual(f.requests.map(r => r.params.output_stem), ["连麦精选-01", "连麦精选-02"]);
    for (const { params } of f.requests) {
      assert.equal(params.danmu, false);
      assert.equal(params.fix_encoding, !!renderSettings);
      assert.deepEqual(params.render_settings, renderSettings);
    }
  }
});

test("submits a new summary when none exists and polls until it succeeds", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([
        null,
        { status: "processing", stage: "transcribing" },
        { status: "processing", stage: "summarizing" },
        summary(),
      ]),
      get_llm_config: () => ({ provider: "openai", endpoint: "e", api_key_configured: true, model: "m" }),
      generate_archive_summary: () => ({ id: "task-1" }),
    },
  });
  const completion = f.handlers.generateLlmClips();
  await tick();
  const submits = f.commandsCalled("generate_archive_summary");
  assert.equal(submits.length, 1);
  assert.equal(submits[0].args.force, false);
  assert.equal(f.requests.length, 1);
  await settleRequests(f, (request) => request.resolve({ id: 1 }));
  await completion;
  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已生成 2/2 个切片");
  assert.deepEqual(f.alerts, []);
});

test("reuses an in-flight summary without resubmitting", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([
        { status: "processing", stage: "extracting_audio" },
        summary(),
      ]),
    },
  });
  const completion = f.handlers.generateLlmClips();
  await tick();
  assert.deepEqual(f.commandsCalled("generate_archive_summary"), []);
  assert.deepEqual(f.commandsCalled("get_llm_config"), []);
  await settleRequests(f, (request) => request.resolve({ id: 1 }));
  await completion;
  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已生成 2/2 个切片");
});

test("clip polling skips missing rows, reports progress and stops on a backend failure", async () => {
  const next = queueSummaries([
    { status: "processing" }, null,
    { status: "processing", stage: "queued" },
    { status: "processing", stage: "transcribing" },
    { status: "failed", error_message: "转写失败" },
  ]);
  const { ensureClipSummary, summaryStageText } = await loadArchiveSummary(async (command, args) => {
    assert.equal(command, "get_archive_summary");
    assert.deepEqual(args, { platform: "test", roomId: "1", liveId: "2" });
    return next();
  });
  const events = [];
  await assert.rejects(ensureClipSummary(
    { platform: "test", room_id: "1", live_id: "2" },
    message => events.push(message),
    async ms => events.push(ms),
  ), /转写失败/);
  assert.deepEqual(events, [
    "正在读取 Summary…", 2000, 2000, "正在生成 Summary…", 2000, "正在生成字幕…", 2000,
  ]);
  assert.equal(summaryStageText("queued"), "正在准备总结");
  assert.equal(summaryStageText("transcribing"), "正在生成字幕");
});

test("re-reads instead of failing when the resubmit races a completed summary", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([null, summary()]),
      get_llm_config: () => ({ provider: "ollama", endpoint: "e", api_key_configured: false, model: "m" }),
      generate_archive_summary: () => Promise.reject("该录播已经生成 Summary"),
    },
  });
  const completion = f.handlers.generateLlmClips();
  await tick();
  assert.equal(f.commandsCalled("generate_archive_summary").length, 1);
  assert.equal(f.commandsCalled("get_archive_summary").length, 3, "initial read, conflict check, then poll");
  await settleRequests(f, (request) => request.resolve({ id: 1 }));
  await completion;
  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已生成 2/2 个切片");
  assert.deepEqual(f.alerts, []);
});

test("surfaces the original submit error when no summary ever appears", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([null, null]),
      get_llm_config: () => ({ provider: "ollama", endpoint: "e", api_key_configured: false, model: "m" }),
      generate_archive_summary: () => Promise.reject("生成 Summary 失败：数据库不可用"),
    },
  });
  await f.handlers.generateLlmClips();
  assert.equal(f.state().phase, "failed");
  assert.equal(f.state().message, "生成 Summary 失败：数据库不可用");
  assert.deepEqual(f.alerts, ["智能切片生成失败：生成 Summary 失败：数据库不可用"]);
  assert.deepEqual(f.requests, []);
  assert.equal(f.removed.length, 1);
});

test("accounts cancellations separately from failures", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: () => summary({
        highlights_json: JSON.stringify([
          { title: "开场", start_seconds: 10, end_seconds: 70 },
          { title: "连麦", start_seconds: 100, end_seconds: 160 },
          { title: "合唱", start_seconds: 200, end_seconds: 260 },
        ]),
      }),
    },
  });
  const completion = f.handlers.generateLlmClips();
  await tick();
  const first = f.requests[0];
  first.resolve({ id: 1 });
  await tick();
  const second = f.requests[1];
  // Cancelled from another entry such as the task page: the invoke wrapper
  // prefixes the backend error, so only the tail of the message matches.
  second.reject(new Error("Failed to invoke generate_materials:\n生成素材任务已取消"));
  await tick();
  f.requests[2].reject("encoder unavailable");
  await completion;
  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已生成 1/3 个切片，1 个失败：合唱：encoder unavailable，1 个已取消");
  assert.deepEqual(f.alerts, ["部分切片生成失败：\n合唱：encoder unavailable"]);
  assert.deepEqual(f.settled, [first.eventId, second.eventId, f.requests[2].eventId]);
});

test("a fully cancelled run is reported as done, not failed", async () => {
  const f = await fixture({ commands: { get_archive_summary: () => summary() } });
  const completion = f.handlers.generateLlmClips();
  await tick();
  const first = f.requests[0];
  f.cancelled.add(first.eventId);
  first.reject("生成素材任务失败");
  await tick();
  f.requests[1].reject("生成素材任务已取消");
  await completion;
  assert.equal(f.state().phase, "done");
  assert.equal(f.state().message, "已取消 2/2 个切片的生成");
  assert.deepEqual(f.alerts, []);
});

test("gives up after the polling bound when a summary never settles", async () => {
  const f = await fixture({
    commands: { get_archive_summary: () => summary({ status: "processing", stage: "transcribing" }) },
  });
  await f.handlers.generateLlmClips();
  const reads = f.commandsCalled("get_archive_summary");
  // Initial read plus one poll per attempt: 3600 attempts at 2s = the 2-hour
  // backstop; the backend already fails summaries orphaned by restarts.
  assert.equal(reads.length, 3601);
  assert.equal(f.state().phase, "failed");
  assert.match(f.state().message, /Summary 生成超时/);
  assert.deepEqual(f.requests, []);
});

test("validates the LLM config before submitting a new summary", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([null]),
      get_llm_config: () => ({ provider: "openai", endpoint: "e", api_key_configured: true, model: " " }),
    },
  });
  await f.handlers.generateLlmClips();
  assert.deepEqual(f.commandsCalled("generate_archive_summary"), []);
  assert.equal(f.state().phase, "failed");
  // Frontend-thrown errors carry the Error prefix; backend rejections are strings.
  assert.equal(f.state().message, "Error: 请先在设置中配置 Summary 使用的 LLM 模型");
});

test("cloud summaries require a configured key without reading the key itself", async () => {
  const f = await fixture({
    commands: {
      get_archive_summary: queueSummaries([null]),
      get_llm_config: () => ({ provider: "openai", endpoint: "", api_key_configured: false, model: "m" }),
    },
  });
  await f.handlers.generateLlmClips();
  assert.deepEqual(f.commandsCalled("generate_archive_summary"), []);
  assert.equal(f.state().message, "Error: 请先在设置中配置 LLM API Key");
});

test("warns before unloading only while a run is active", async () => {
  const f = await fixture({ commands: { get_archive_summary: () => summary() } });
  const completion = f.handlers.generateLlmClips();
  await tick();
  assert.equal(f.added.length, 1);
  assert.equal(f.removed.length, 0);
  const activeEvent = { preventDefault() {}, returnValue: undefined };
  f.unloadHandler()(activeEvent);
  assert.match(activeEvent.returnValue, /剩余切片将不会生成/);

  await settleRequests(f, (request) => request.resolve({ id: 1 }));
  await completion;
  assert.equal(f.removed.length, 1);
  const idleEvent = { preventDefault() {}, returnValue: undefined };
  f.unloadHandler()(idleEvent);
  assert.equal(idleEvent.returnValue, undefined);
});
