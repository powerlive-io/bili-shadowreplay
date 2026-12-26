import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { insertClips } from "../../src/lib/project-timeline.ts";

async function handlers(path, names) {
  const source = await readFile(new URL(path, import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const parsed = ts.createSourceFile(path, script, ts.ScriptTarget.Latest, true);
  const functions = parsed.statements.filter((node) => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
  assert.equal(functions.length, names.length);
  return ts.transpileModule(functions.map((node) => node.getText(parsed)).join("\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
}

// Exercise the real handlers; only the surrounding UI state and I/O are mocked.
const editorCode = await handlers("../../src/lib/components/project/ProjectEditor.svelte", [
  "addMaterialAtPlayhead", "addMaterialAtTime", "addMaterial", "addVideoOverlay", "addSticker",
]);
const timelineCode = await handlers("../../src/lib/components/project/ProjectTimeline.svelte", ["dragOver", "drop"]);
const plain = (value) => JSON.parse(JSON.stringify(value));

test("editing new overlay text replaces the audio selection; clearing another track preserves it", async () => {
  const code = await handlers("../../src/lib/components/project/ProjectEditor.svelte", [
    "select", "selectAudio", "selectOverlay", "startEditing",
  ]);
  const state = {
    selection: null, selectedOverlay: null, editingOverlayId: null,
    timeline: {}, player: null, editContent: "", editSelectAll: false,
    finishEditing() {}, findOverlay: () => ({ kind: "text", element: { content: "text" } }),
    placeOverlays: () => [],
    doc: { startOverlayTextEdit() {}, timeline: {} },
  };
  vm.runInContext(code, vm.createContext(state));
  state.selectAudio("sound");
  assert.deepEqual(plain(state.selection), { kind: "audio", id: "sound" });
  state.startEditing("caption", true);
  state.selectAudio(null);
  assert.deepEqual(plain(state.selection), { kind: "overlay", id: "caption" });
  assert.equal(state.editingOverlayId, "caption");
});

function editor() {
  const additions = [], overlays = [], selections = [];
  const state = {
    doc: { destroyed: false },
    time: 1,
    mainLength: 20,
    timeline: { clips: [{ id: "base", start: 0, end: 20 }] },
    frameRate: 30,
    insertClips,
    invoke: async () => "",
    commit(next) {
      state.timeline = next;
      additions.push(next.clips.at(-1).material_id);
    },
    selectClip: (id) => selections.push(id),
    MIN_OVERLAY_DURATION: 0.1,
    loadMaterial: async () => ({ duration: 8, url: "material.mp4" }),
    probeAspect: async () => 16 / 9,
    filledElement: (aspect) => ({ aspect }),
    canAddOverlay: () => true,
    outputDimensions: { width: 1920, height: 1080 },
    ELEMENT_SPACE: { width: 1920, height: 1080 },
    insertOverlay: (...args) => overlays.push(plain(args)),
  };
  vm.runInContext(editorCode, vm.createContext(state));
  return { state, additions, overlays, selections };
}

test("dropping on existing picture overlays at pointer time, not the playhead, without cutting the main clip", async () => {
  const { state, additions, overlays } = editor();
  const before = plain(state.timeline);
  await state.addMaterialAtTime(42, 7.25);
  assert.deepEqual(additions, []);
  assert.equal(overlays.length, 1);
  assert.equal(overlays[0][0].material_id, 42);
  assert.deepEqual(overlays[0][0].element, { aspect: 16 / 9 });
  assert.equal(overlays[0][1], 7.25);
  assert.equal(overlays[0][2], 8);
  assert.deepEqual(plain(state.timeline), before);
});

test("drops at the main end and on an empty project append instead of creating an unanchored overlay", async () => {
  const { state, additions, overlays } = editor();
  await state.addMaterialAtTime(42, 20);
  state.timeline = { clips: [] };
  state.mainLength = 0;
  await state.addMaterialAtTime(43, 0);
  assert.deepEqual(additions, [42, 43]);
  assert.deepEqual(overlays, []);
});

test("the plus button still uses the playhead and treats its last minimum span as append", async () => {
  const { state, additions, overlays } = editor();
  state.time = 4;
  await state.addMaterialAtPlayhead(42);
  assert.equal(overlays[0][1], 4);
  state.time = 19.95;
  await state.addMaterialAtPlayhead(43);
  assert.deepEqual(additions, [43]);
});

test("a pending material drop uses the current main track after asynchronous loading", async () => {
  const { state, additions, overlays } = editor();
  state.probeAspect = async () => {
    state.timeline = { clips: [] };
    state.mainLength = 0;
    return 16 / 9;
  };
  await state.addMaterialAtTime(42, 7);
  assert.deepEqual(additions, [42]);
  assert.deepEqual(overlays, []);
});

function pauseCall(state, name) {
  const started = Promise.withResolvers();
  const result = Promise.withResolvers();
  state[name] = (...args) => {
    started.resolve(plain(args));
    return result.promise;
  };
  return { started: started.promise, resolve: result.resolve, reject: result.reject };
}

for (const [track, drop] of [
  ["main", (state) => state.addMaterialAtTime(42, 7)],
  ["video", (state) => state.addVideoOverlay(42, 7, { track: 0 })],
]) {
  test(`closing the editor during a ${track} track aspect probe discards the drop`, async () => {
    const { state, additions, overlays } = editor();
    const probe = pauseCall(state, "probeAspect");
    const pending = drop(state);
    await probe.started;
    state.doc.destroyed = true;
    probe.resolve(16 / 9);
    await pending;
    assert.deepEqual(additions, []);
    assert.deepEqual(overlays, []);
  });
}

for (const outcome of ["resolve", "reject"]) {
  test(`closing the editor ignores a pending sticker load (${outcome})`, async () => {
    const { state, overlays } = editor();
    const aspect = pauseCall(state, "loadStickerAspect");
    const alerts = [];
    Object.assign(state, {
      stickerUrls: new Map(),
      overlayStart: () => 1, elementsAt: () => [], ELEMENT_MIDDLE: {}, OVERLAY_DURATION: 3,
      newSticker: () => ({}), calloutName: () => null, alert: (message) => alerts.push(message),
    });
    const pending = state.addSticker({ src: "sticker.png", ref: "sticker" });
    await aspect.started;
    state.doc.destroyed = true;
    if (outcome === "resolve") aspect.resolve(1);
    else aspect.reject(new Error("missing sticker"));
    await pending;
    assert.deepEqual({ overlays, alerts }, { overlays: [], alerts: [] });
  });
}

test("closing the editor during subtitle loading prevents the append and selection", async () => {
  const { state, additions, selections } = editor();
  const subtitles = pauseCall(state, "invoke");
  const pending = state.addMaterial(42);
  assert.deepEqual(await subtitles.started, ["get_video_subtitle", { id: 42 }]);
  state.doc.destroyed = true;
  subtitles.resolve("");
  await pending;
  assert.deepEqual({ additions, selections }, { additions: [], selections: [] });
});

test("an unrelated edit during subtitle loading survives the append", async () => {
  const { state, additions, selections } = editor();
  const subtitles = pauseCall(state, "invoke");
  const pending = state.addMaterial(42);
  await subtitles.started;
  state.timeline = { ...state.timeline, danmu: true };
  subtitles.resolve("");
  await pending;
  assert.equal(state.timeline.danmu, true);
  assert.deepEqual(additions, [42]);
  assert.deepEqual(selections, [state.timeline.clips[1].id]);
});

function dropFixture() {
  const drops = [];
  const state = {
    MATERIAL_DRAG_TYPE: "application/x-bsr-material",
    mainLength: 20,
    latestStart: 19.9,
    time: 1,
    materialDropTime: null,
    snapTime: null,
    timeAt: (x) => x,
    clipEdges: () => [0, 20],
    snap: (value) => value,
    onDropMaterial: (...args) => drops.push(args),
  };
  vm.runInContext(timelineCode, vm.createContext(state));
  const event = (x, id = "42") => ({
    clientX: x,
    shiftKey: false,
    dataTransfer: { types: [state.MATERIAL_DRAG_TYPE], getData: () => id },
    preventDefault() {},
  });
  return { state, drops, event };
}

test("timeline drag-over previews the pointer time and the drop forwards it unchanged", () => {
  const { state, drops, event } = dropFixture();
  state.dragOver(event(7.25));
  assert.equal(state.materialDropTime, 7.25);
  state.drop(event(7.25));
  assert.deepEqual(drops, [[42, 7.25]]);
  assert.equal(state.materialDropTime, null);
  assert.equal(state.snapTime, null);
});

test("drop markers clamp to the append point and malformed materials are ignored", () => {
  const { state, drops, event } = dropFixture();
  state.dragOver(event(25));
  assert.equal(state.materialDropTime, 20);
  state.drop(event(25));
  assert.deepEqual(drops, [[42, 20]]);
  for (const id of ["", "invalid", "-1", "Infinity"]) {
    state.drop(event(4, id));
  }
  assert.equal(drops.length, 1);
});
