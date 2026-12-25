import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const { mergeMaterialSubtitles, recognizeMaterialSubtitles } = await loadLibModule("project-subtitle-generation", [], {
  "./project-timeline": timelineApi,
});
const plain = (value) => JSON.parse(JSON.stringify(value));

const clip = (id, material_id, start, end) => ({ id, material_id, start, end });
const srtTime = (seconds) => {
  const milliseconds = Math.round(seconds * 1000);
  const pad = (value, size = 2) => String(value).padStart(size, "0");
  return `${pad(Math.floor(milliseconds / 3600000))}:${pad(Math.floor(milliseconds / 60000) % 60)}:${pad(Math.floor(milliseconds / 1000) % 60)},${pad(milliseconds % 1000, 3)}`;
};
const srt = (blocks) => blocks
  .map(([start, end, text], index) => `${index + 1}\n${srtTime(start)} --> ${srtTime(end)}\n${text}\n`)
  .join("\n");
const timeline = (clips, subtitles = []) => ({ ...timelineApi.emptyTimeline(), clips, subtitles });

/** Run the two stages as the editor does: recognize, then merge the timeline as it is later. */
async function generate(options) {
  const cues = await recognizeMaterialSubtitles(options);
  return mergeMaterialSubtitles(options.getTimeline(), cues, options.overwrite);
}

// `getTimeline` reads the test's current timeline, as the editor reads its own.
function source({ getTimeline = () => timeline([]), subtitles = {}, recognized = {}, overwrite = false, regenerate = false } = {}) {
  const calls = [];
  const options = {
    overwrite,
    regenerate,
    getTimeline,
    loadSubtitle: async (id) => { calls.push(`load:${id}`); return subtitles[id] ?? ""; },
    recognize: async (id) => { calls.push(`recognize:${id}`); return recognized[id] ?? ""; },
  };
  return { calls, options };
}

test("each needed material is requested once, reusing saved SRTs before recognizing", async () => {
  const t = timeline([clip("a", 1, 0, 10), clip("b", 1, 10, 20), clip("c", 2, 0, 5), clip("d", 2, 5, 10)]);
  const { calls, options } = source({
    getTimeline: () => t,
    subtitles: { 1: srt([[0, 4, "已有一"], [12, 14, "已有二"]]) },
    recognized: { 2: srt([[0, 3, "识别一"], [6, 8, "识别二"]]) },
  });
  const next = await generate(options);
  assert.deepEqual(calls, ["load:1", "load:2", "recognize:2"]);
  assert.deepEqual(plain(next.subtitles.map((s) => [s.clip_id, s.text])), [
    ["a", "已有一"], ["b", "已有二"], ["c", "识别一"], ["d", "识别二"],
  ]);
});

test("materials with subtitled clips are skipped unless overwriting is enabled", async () => {
  const t = timeline([clip("a", 1, 0, 10), clip("b", 1, 10, 20), clip("c", 2, 0, 5)], [
    { id: "s1", clip_id: "a", start: 0, end: 5, text: "手打的" },
    { id: "s2", clip_id: "b", start: 5, end: 8, text: "已有" },
  ]);
  const cues = { 2: srt([[0, 3, "新"]]), 1: srt([[0, 4, "旧一"], [12, 14, "旧二"]]) };
  const getTimeline = () => t;
  const kept = source({ getTimeline, subtitles: cues });
  const next = await generate(kept.options);
  assert.deepEqual(kept.calls, ["load:2"]);
  assert.deepEqual(plain(next.subtitles.map((s) => [s.clip_id, s.text])), [
    ["a", "手打的"], ["b", "已有"], ["c", "新"],
  ]);

  const replaced = source({ getTimeline, subtitles: cues, overwrite: true });
  const overwritten = await generate(replaced.options);
  assert.deepEqual(replaced.calls, ["load:1", "load:2"]);
  assert.deepEqual(plain(overwritten.subtitles.map((s) => [s.clip_id, s.text])), [
    ["a", "旧一"], ["b", "旧二"], ["c", "新"],
  ]);
});

test("regenerating ignores saved SRTs and recognizes every wanted material", async () => {
  const t = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5)]);
  const { calls, options } = source({
    getTimeline: () => t,
    subtitles: { 1: srt([[0, 4, "旧"]]), 2: srt([[0, 3, "旧"]]) },
    recognized: { 1: srt([[0, 4, "新一"]]), 2: srt([[0, 3, "新二"]]) },
    regenerate: true,
  });
  const next = await generate(options);
  assert.deepEqual(calls, ["recognize:1", "recognize:2"]);
  assert.deepEqual(plain(next.subtitles.map((s) => s.text)), ["新一", "新二"]);
});

test("cues overlapping a clip are kept, including partial overlap; touching ones are not", async () => {
  const t = timeline([clip("a", 1, 5, 10)]);
  const cues = srt([[0, 5, "结束时贴边"], [4, 6, "跨越起点"], [6, 9, "内部"], [9, 12, "跨越终点"], [10, 14, "开始时贴边"]]);
  const { options } = source({ getTimeline: () => t, recognized: { 1: cues } });
  const next = await generate(options);
  assert.deepEqual(plain(next.subtitles.map((s) => s.text)), ["跨越起点", "内部", "跨越终点"]);
});

test("clips are filled from the timeline as edited during recognition, adding new clips too", async () => {
  let t = timeline([clip("a", 1, 0, 10)]);
  const { options } = source({ getTimeline: () => t, recognized: { 1: srt([[0, 4, "台词"]]) } });
  const pending = generate(options);
  // User edits while recognition is still running.
  t = timeline([clip("a", 1, 0, 10), clip("b", 1, 10, 20)], [
    { id: "typed", clip_id: "b", start: 5, end: 8, text: "期间手打" },
  ]);
  const next = await pending;
  assert.deepEqual(plain(next.subtitles.map((s) => [s.clip_id, s.text])), [
    ["b", "期间手打"], ["a", "台词"],
  ]);
});

test("an edit arriving as recognition resolves is merged, not overwritten", async () => {
  let state;
  const { commits } = await editor({
    recognize: async () => {
      const result = Promise.resolve(srt([[0, 4, "台词"]]));
      // Runs as soon as recognition resolves, before the editor commits.
      result.then(() => {
        state.timeline = timeline([clip("a", 1, 0, 10), clip("b", 1, 10, 20)], [
          { id: "typed", clip_id: "b", start: 5, end: 8, text: "刚手打" },
        ]);
      });
      return result;
    },
    expose: (value) => { state = value; },
  });
  assert.equal(commits.length, 1);
  assert.deepEqual(plain(commits[0].subtitles.map((s) => [s.clip_id, s.text])), [
    ["b", "刚手打"], ["a", "台词"],
  ]);
});

test("a failed recognition rejects and leaves the timeline untouched", async () => {
  const t = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5)]);
  const { calls, options } = source({ getTimeline: () => t, subtitles: { 1: srt([[0, 4, "旧"]]) } });
  options.recognize = async (id) => {
    calls.push(`recognize:${id}`);
    throw new Error("network");
  };
  await assert.rejects(() => generate(options), /network/);
  assert.deepEqual(calls, ["load:1", "load:2", "recognize:2"]);
  assert.equal(t.subtitles.length, 0);
});

// Run the component's actual handler with only its bindings and I/O mocked.
async function editor({ recognize, existing = [], overwrite = false, expose = () => {} }) {
  const component = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
  const parsed = ts.createSourceFile("ProjectEditor.ts", component.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
  const handler = parsed.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === "generateSubtitles");
  const { outputText } = ts.transpileModule(handler.getText(parsed), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  });
  const commits = [];
  const tasks = [];
  const errors = [];
  let events = 0;
  const state = {
    showAiModal: true, aiRunning: false, aiOverwrite: overwrite, aiRegenerate: false,
    aiPowerLive: false, aiContext: "", aiMergedHotwords: [], aiSentenceLength: 10,
    MAX_HOTWORDS: 100, clampSentenceLength: (value) => value,
    timeline: timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5)], existing),
    recognizeMaterialSubtitles, mergeMaterialSubtitles,
    generateEventId: () => `subtitle-${++events}`,
    announceTask(task) { tasks.push(`announce:${task.id}`); },
    openTaskCenter(id) { tasks.push(`open:${id}`); },
    settleTask(id) { tasks.push(`settle:${id}`); },
    invoke: async (command) => {
      assert.equal(command, "get_video_subtitle");
      return "";
    },
    generateVideoSubtitle: recognize,
    commit(next) { commits.push(next); },
    alert(message) { errors.push(message); },
  };
  expose(state);
  vm.runInContext(outputText, vm.createContext(state));
  await state.generateSubtitles();
  return { state, commits, tasks, errors };
}

test("the editor commits the filled timeline once and announces every recognized material", async () => {
  const recognized = [];
  const { state, commits, tasks, errors } = await editor({
    recognize: async ({ id }) => {
      recognized.push(id);
      return id === 1 ? srt([[0, 4, "一"]]) : srt([[0, 3, "二"]]);
    },
  });
  assert.deepEqual(recognized, [1, 2]);
  assert.deepEqual(tasks, [
    "announce:subtitle-1", "open:subtitle-1", "settle:subtitle-1",
    "announce:subtitle-2", "open:subtitle-2", "settle:subtitle-2",
  ]);
  assert.equal(commits.length, 1);
  assert.deepEqual(plain(commits[0].subtitles.map((s) => [s.clip_id, s.text])), [["a", "一"], ["b", "二"]]);
  assert.deepEqual(errors, []);
  assert.equal(state.aiRunning, false);
  assert.equal(state.showAiModal, false);
});

test("a failure in the editor settles the task, skips the commit and reports it", async () => {
  const { state, commits, tasks, errors } = await editor({
    recognize: async () => { throw new Error("boom"); },
  });
  assert.equal(commits.length, 0);
  assert.deepEqual(tasks, ["announce:subtitle-1", "open:subtitle-1", "settle:subtitle-1"]);
  assert.deepEqual(errors, ["生成字幕失败：Error: boom"]);
  assert.equal(state.aiRunning, false);
});

test("subtitles typed before recognition are kept and only unsubtitled clips are filled", async () => {
  const existing = [{ id: "typed", clip_id: "a", start: 1, end: 2, text: "手打" }];
  const recognized = [];
  const { commits } = await editor({
    existing,
    recognize: async ({ id }) => {
      recognized.push(id);
      return srt([[0, 3, "材料"]]);
    },
  });
  assert.deepEqual(recognized, [2]);
  assert.equal(commits.length, 1);
  assert.deepEqual(plain(commits[0].subtitles.map((s) => [s.clip_id, s.text])), [["a", "手打"], ["b", "材料"]]);
});
