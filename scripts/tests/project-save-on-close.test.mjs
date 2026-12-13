import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile("ProjectEditor.ts", script, ts.ScriptTarget.Latest, true);
const names = ["handleCloseRequested", "handleBeforeUnload", "saveAll", "saveInfo", "writeTitle", "receiveTitle",
  "hasTimelineDraft", "applyProjectView", "refreshProject", "flushSave", "saveTimelineSnapshot"];
const handlers = parsed.statements.filter((node) => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
assert.equal(handlers.length, names.length);
const code = ts.transpileModule(handlers.map((node) => node.getText(parsed)).join("\n"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText;

const timelineSource = await readFile(new URL("../../src/lib/project-timeline.ts", import.meta.url), "utf8");
const timelineApi = {};
vm.runInNewContext(ts.transpileModule(timelineSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText, { exports: timelineApi });

function fixture({ realTimeline = false } = {}) {
  const alerts = [];
  const state = vm.createContext({
    saveTimer: null, saving: null, saveState: "pending", saveError: "", resolutionSaving: null,
    timeline: { clips: [] }, syncedTimeline: "{}", parseTimeline: JSON.parse,
    projectId: 1, project: { title: "old" }, title: "new", titleBase: "old", latestTitle: "old",
    titleSaving: null, titleWrites: 0, projectRefresh: { schedule() {} },
    previewingTimeline: false, editingOverlayId: null, set_title: async () => {},
    endEdit() {}, finishEditing() {}, settleOverlayEdit() {},
    alert: (message) => alerts.push(message),
  });
  vm.runInContext(code, state);
  if (realTimeline) Object.assign(state, timelineApi, { frameRate: 30, loadMaterialData() {} });
  else state.applyProjectView = () => false;
  // Tauri awaits the handler before deciding whether to destroy the window.
  async function requestClose() {
    let prevented = false;
    await state.handleCloseRequested({ preventDefault() { prevented = true; } });
    return !prevented;
  }
  return { state, requestClose, alerts };
}

test("web unload only warns for unsaved edits or in-flight writes", () => {
  function blocked(overrides) {
    const { state } = fixture();
    Object.assign(state, { title: "old", saveState: "saved" }, overrides);
    const event = { preventDefault() { this.prevented = true; } };
    state.handleBeforeUnload(event);
    return Boolean(event.prevented && event.returnValue);
  }
  assert.equal(blocked({}), false);
  for (const change of [
    { title: "draft" }, { titleSaving: Promise.resolve() }, { saveState: "pending" },
    { saveState: "error" }, { saving: Promise.resolve() }, { resolutionSaving: Promise.resolve() },
    { previewingTimeline: true },
    { editingOverlayId: "text", stage: { editedText: () => "composing" }, editContent: "old" },
  ]) assert.equal(blocked(change), true);
});

test("a clean window adopts a trim without writing it back; conflicts leave the draft and save base intact", async () => {
  const { state } = fixture({ realTimeline: true });
  const base = { ...state.emptyTimeline(), clips: [{ id: "a", material_id: 1, start: 0, end: 10 }] };
  const remote = { ...base, clips: [{ ...base.clips[0], end: 8.01 }] };
  state.timeline = { ...base, subtitle_style: { fontName: "room default" } };
  state.syncedTimeline = JSON.stringify(base);
  state.undoStack = state.redoStack = [base];
  state.saveState = "saved";
  state.title = state.titleBase;
  state.invoke = async () => ({ title: "old", timeline: JSON.stringify(remote) });
  await state.refreshProject();
  assert.equal(state.timeline.clips[0].end, 8.01);
  assert.equal(state.saveState, "saved");
  assert.equal(state.undoStack.length + state.redoStack.length, 0);
  const synced = state.syncedTimeline;
  const draft = state.timeline = state.trimClip(state.timeline, "a", "end", 7, 10);
  state.saveState = "pending";
  remote.clips[0].end = 6;
  await state.refreshProject();
  assert.equal(state.timeline, draft);
  assert.equal(state.syncedTimeline, synced);
  assert.equal(state.saveState, "error");
  assert.match(state.saveError, /时间轴已在其他窗口修改/);
  state.invoke = async (name, args) => {
    assert.equal(name, "update_project_timeline");
    assert.equal(args.base.clips[0].end, 8.01);
    assert.equal(args.timeline, draft);
    throw new Error("stale write");
  };
  await assert.rejects(state.flushSave(), /stale write/);
});

test("a conflicting desktop draft can be closed only after explicit discard", async () => {
  const { state, requestClose } = fixture();
  state.title = state.titleBase;
  state.invoke = async () => { throw new Error("时间轴已在其他窗口修改。"); };
  state.confirm = async () => false;
  assert.equal(await requestClose(), false);
  assert.equal(state.saveState, "error");
  state.confirm = async () => true;
  assert.equal(await requestClose(), true);
  assert.equal(state.saveTimer, null);
});

for (const command of ["update_project_timeline", "update_project_info"]) {
  test(`a failed ${command} keeps the editor open and a second close retries it`, async () => {
    const { state, requestClose, alerts } = fixture();
    const writes = [];
    state.invoke = async (name) => {
      writes.push(name);
      if (name === command) throw new Error("write failed");
    };
    assert.equal(await requestClose(), false);
    assert.equal(alerts.length, 1);
    assert.match(alerts[0], /write failed/);
    assert.equal(state.saveState, command === "update_project_timeline" ? "error" : "saved");
    writes.length = 0;
    state.invoke = async (name) => { writes.push(name); };
    assert.equal(await requestClose(), true);
    assert.deepEqual(writes, [command]);
  });
}

test("closing shares an in-flight timeline write and waits for edits made during it", async () => {
  const { state, requestClose } = fixture();
  state.title = state.project.title;
  const first = Promise.withResolvers();
  const snapshots = [];
  state.invoke = async (_, { timeline }) => {
    snapshots.push(timeline);
    if (snapshots.length === 1) await first.promise;
  };
  const initial = state.timeline;
  const autosave = state.flushSave();
  const close = requestClose();
  state.timeline = { clips: [{ id: "new clip" }] };
  state.saveState = "pending";
  first.resolve();
  assert.equal(await close, true);
  await autosave;
  assert.deepEqual(snapshots, [initial, state.timeline]);
  assert.equal(state.saveState, "saved");
});

test("a pending output settings failure vetoes the close without a second alert", async () => {
  const { state, requestClose, alerts } = fixture();
  const resolution = Promise.withResolvers();
  state.resolutionSaving = resolution.promise;
  const close = requestClose();
  resolution.resolve(false);
  assert.equal(await close, false);
  assert.deepEqual(alerts, []);
});

test("an untouched window follows a remote rename and does not write on close", async () => {
  const { state, requestClose } = fixture();
  state.title = state.titleBase;
  state.saveState = "saved";
  state.invoke = async (command) => {
    assert.equal(command, "get_project");
    return { title: "remote" };
  };
  await state.refreshProject();
  assert.equal(state.title, "remote");
  assert.equal(await requestClose(), true);
});

test("a conflicting rename preserves the draft and requires consent for each new remote title", async () => {
  const { state, requestClose } = fixture();
  state.saveState = "saved";
  let remote = "other";
  const bases = [];
  state.invoke = async (cmd, args) => {
    if (cmd === "get_project") return { title: remote };
    assert.equal(cmd, "update_project_info");
    bases.push(args.expectedTitle);
    if (remote !== args.expectedTitle) return remote;
    remote = args.title;
    return null;
  };
  await state.refreshProject();
  assert.equal(state.title, "new");
  state.confirm = () => false;
  assert.equal(await requestClose(), false);
  assert.equal(remote, "other");
  assert.equal(state.title, "new");
  let prompts = 0;
  state.confirm = () => {
    if (++prompts === 1) remote = "third";
    return true;
  };
  assert.equal(await requestClose(), true);
  assert.equal(remote, "new");
  assert.equal(prompts, 2);
  assert.deepEqual(bases, ["old", "old", "other", "third"]);
});

test("blur and close share a title write, drain later edits, and ignore a stale refresh", async () => {
  const { state, requestClose } = fixture();
  state.saveState = "saved";
  const ack = Promise.withResolvers(), read = Promise.withResolvers();
  const writes = [];
  state.invoke = async (cmd, args) => {
    if (cmd === "get_project") return read.promise;
    writes.push([args.expectedTitle, args.title]);
    if (writes.length === 1) await ack.promise;
    return null;
  };
  const blur = state.saveInfo();
  const refresh = state.refreshProject();
  state.title = "old"; // A genuine edit back while the first save is running.
  const close = requestClose();
  ack.resolve();
  await blur;
  assert.equal(await close, true);
  read.resolve({ title: "new" });
  await refresh;
  assert.equal(state.title, "old");
  assert.deepEqual(writes, [["old", "new"], ["new", "old"]]);
});

for (const source of ["refresh", "in-flight conflict"]) {
  test(`undoing a title draft adopts the rename from ${source} before saveAll returns`, async () => {
    const { state } = fixture();
    state.saveState = "saved";
    const reply = Promise.withResolvers();
    const calls = [];
    state.invoke = async (cmd) => {
      calls.push(cmd);
      return cmd === "get_project" ? { title: "remote" } : reply.promise;
    };
    let blur;
    if (source === "refresh") await state.refreshProject();
    else blur = state.saveInfo();
    assert.equal(state.title, "new");
    state.title = "old";
    const flush = state.saveAll();
    reply.resolve("remote");
    await Promise.all([blur, flush]);
    assert.equal(state.title, "remote");
    assert.equal(state.titleBase, "remote");
    assert.deepEqual(calls, [source === "refresh" ? "get_project" : "update_project_info"]);
  });
}
