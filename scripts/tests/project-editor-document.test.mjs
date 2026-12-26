import assert from "node:assert/strict";
import test from "node:test";
import { loadProjectEditorDocument } from "./svelte-module-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const documentFixture = await loadProjectEditorDocument();
const { ProjectDocument, sameTimeline } = documentFixture;
const plain = (value) => JSON.parse(JSON.stringify(value));

const clip = (id, start, end) => ({ id, material_id: 1, start, end });
const baseTimeline = () => ({
  ...timelineApi.emptyTimeline(),
  clips: [clip("a", 0, 10)],
  danmu: false,
  render_settings: { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" },
});
const overlayItem = (id = "text") => ({
  id, clip_id: "a", start: 1, duration: 3, kind: "text",
  element: { kind: "text", content: "hello", x: 100, y: 100, fontSize: 40, font: "", color: "#fff", rotation: 0, align: "left", bold: false, italic: false, underline: false, strike: false, shadow: false, outline: false },
});
const withOverlay = (timeline) => ({
  ...timeline,
  tracks: [{ id: "t1", kind: "sticker", items: [{ ...overlayItem(), element: { ...overlayItem().element } }] }],
});

function fixture({ preview = false, frameRate = 30, timeline = baseTimeline(), invoke } = {}) {
  const calls = [];
  const alerts = [];
  const inserted = [];
  const doc = new ProjectDocument({
    getProjectId: () => 7,
    isPreview: () => preview,
    confirm: async () => true,
    alert: (message) => alerts.push(message),
    getFrameRate: () => frameRate,
    requestFrameRate: () => calls.push("frameRate"),
    loadMaterialData: (value) => inserted.push(value),
    hasTextDraft: () => false,
    onRemoteReplaced: () => calls.push("remoteReplaced"),
    finishOverlayEditing: () => calls.push("finishOverlayEditing"),
    getResolutionSaving: () => null,
  });
  documentFixture.control.invoke = (...args) =>
    invoke?.(...args) ?? (async () => ({ title: "Clip", timeline: JSON.stringify(doc.timeline) }))();
  doc.project = { title: "Clip" };
  doc.timeline = timeline;
  doc.syncedTimeline = JSON.stringify(timeline);
  doc.title = doc.titleBase = doc.latestTitle = "Clip";
  return { doc, calls, alerts, inserted };
}

test("same timeline compares identity before serialized content", () => {
  const timeline = baseTimeline();
  assert.equal(sameTimeline(timeline, timeline), true);
  assert.equal(sameTimeline(baseTimeline(), baseTimeline()), true);
  assert.equal(sameTimeline(baseTimeline(), { ...baseTimeline(), danmu: true }), false);
});

test("commits form bounded undo and redo steps, keeping output settings out of history", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc, calls, inserted } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  const edited = timelineApi.editOverlay(initial, "text", (item) => ({
    ...item, element: { ...item.element, x: 500 },
  }));
  doc.commit(edited);
  assert.equal(doc.timeline, edited);
  assert.equal(doc.undoStack.length, 1);
  assert.equal(doc.redoStack.length, 0);
  assert.equal(doc.saveState, "pending");
  assert.equal(inserted.at(-1), edited);
  assert.equal(calls.includes("frameRate"), false, "known frame rate is not requested again");

  // Remote output changes are not undoable edits: undo leaves them as they are.
  doc.timeline = { ...edited, danmu: true, render_settings: { ...edited.render_settings, resolution: "1080p" } };
  doc.undo();
  assert.equal(doc.timeline.clips[0].id, "a");
  assert.equal(doc.timeline.danmu, true);
  assert.equal(doc.timeline.render_settings.resolution, "1080p");
  assert.equal(doc.undoStack.length, 0);

  doc.redo();
  assert.equal(timelineApi.findOverlay(doc.timeline, "text").element.x, 500);
  assert.equal(doc.timeline.danmu, true);
  assert.equal(doc.timeline.render_settings.resolution, "1080p");
});

test("history is bounded and a no-op commit restores the original timeline", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  doc.commit(initial);
  assert.equal(doc.timeline, initial);
  assert.equal(doc.undoStack.length, 0, "an unchanged edit adds no undo step");
  for (let index = 0; index < 105; index++) {
    doc.commit({ ...doc.timeline, danmu: index % 2 === 0 });
  }
  assert.equal(doc.undoStack.length, 100);
});

test("rapid edits in a run make one undo step after the overlay edit delay", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  doc.editInRun(timelineApi.editOverlay(initial, "text", (item) => ({ ...item, element: { ...item.element, x: 100 } })));
  t.mock.timers.tick(300);
  doc.editInRun(timelineApi.editOverlay(doc.timeline, "text", (item) => ({ ...item, element: { ...item.element, x: 200 } })));
  assert.equal(doc.overlayEditBefore, initial);
  assert.equal(doc.undoStack.length, 0);
  t.mock.timers.tick(399);
  assert.equal(doc.undoStack.length, 0);
  t.mock.timers.tick(1);
  assert.equal(doc.undoStack.length, 1);
  assert.equal(doc.overlayEditBefore, null);
  doc.undo();
  assert.equal(timelineApi.findOverlay(doc.timeline, "text").element.x, 100);
});

test("a commit during an open run closes the run as its own undo step", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  doc.editInRun(timelineApi.editOverlay(initial, "text", (item) => ({ ...item, element: { ...item.element, x: 200 } })));
  const afterRun = doc.timeline;
  doc.commit({ ...doc.timeline, danmu: true });
  assert.equal(doc.undoStack.length, 2);
  assert.equal(doc.undoStack[0], initial);
  assert.equal(doc.undoStack[1], afterRun);
});

test("overlay drag previews one edit, commits on end and restores the item on cancel", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  doc.beginOverlayDrag();
  assert.ok(doc.gestureFinished, "the save base waits for the drag");
  assert.equal(doc.hasTimelineDraft(), true);
  doc.timeline = timelineApi.editOverlay(doc.timeline, "text", (item) => ({ ...item, element: { ...item.element, x: 600 } }));
  doc.endOverlayDrag("text", false);
  assert.equal(doc.gestureFinished, null);
  assert.equal(doc.undoStack.length, 1);
  assert.equal(timelineApi.findOverlay(doc.timeline, "text").element.x, 600);

  doc.beginOverlayDrag();
  doc.timeline = timelineApi.editOverlay(doc.timeline, "text", (item) => ({ ...item, element: { ...item.element, x: 900 } }));
  doc.endOverlayDrag("text", true);
  assert.equal(doc.gestureFinished, null);
  assert.equal(timelineApi.findOverlay(doc.timeline, "text").element.x, 600);
  assert.equal(doc.undoStack.length, 1, "a cancelled drag adds no history");
  assert.equal(JSON.stringify(doc.undoStack[0]), JSON.stringify(initial));
});

test("a gesture release returns a no-op drag to the original timeline identity", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  doc.beginOverlayDrag();
  const restored = { ...initial };
  doc.commitGesture(restored, initial);
  assert.equal(doc.timeline, initial);
  assert.equal(doc.undoStack.length, 0);
  doc.endOverlayDrag("text", false);
});

test("flushSave serializes writes, waits for gestures and drains edits made during a write", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const writes = [];
  const firstGate = Promise.withResolvers();
  const secondGate = Promise.withResolvers();
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") {
        writes.push(plain(args));
        if (writes.length === 1) await firstGate.promise;
        if (writes.length === 2) await secondGate.promise;
        return { title: "Clip", timeline: JSON.stringify(args.timeline) };
      }
      return null;
    },
  });
  const edited = { ...doc.timeline, clips: [{ ...doc.timeline.clips[0], end: 8 }] };
  doc.commit(edited);
  const snapshot = doc.timeline;
  const flushing = doc.flushSave();
  await Promise.resolve();
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0].timeline, plain(snapshot));
  assert.equal(writes[0].base.clips[0].end, 10, "a write sends the last saved base");

  // An edit while the write is in flight must be written after it, not lost.
  doc.timeline = { ...doc.timeline, clips: [{ ...doc.timeline.clips[0], end: 7 }] };
  doc.saveState = "pending";
  firstGate.resolve();
  for (let i = 0; i < 10 && writes.length < 2; i++) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(writes.length, 2, "one write at a time, then the newer edit");
  assert.equal(writes[1].timeline.clips[0].end, 7);
  secondGate.resolve();
  await flushing;
  assert.equal(doc.saveState, "saved");
});

test("flushSave waits for a pointer gesture before writing the timeline", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const writes = [];
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") writes.push(args);
      return { title: "Clip", timeline: JSON.stringify(args.timeline) };
    },
  });
  doc.beginOverlayDrag();
  doc.timeline = { ...doc.timeline, danmu: true };
  doc.saveState = "pending";
  const flushing = doc.flushSave();
  await Promise.resolve();
  assert.equal(writes.length, 0, "no write while the drag is open");
  doc.timeline = { ...doc.timeline, danmu: false };
  doc.endOverlayDrag("text", false);
  await flushing;
  assert.equal(writes.length, 1);
  assert.equal(writes[0].timeline.danmu, false);
});

test("a failed save keeps the error and stays retryable", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let attempts = 0;
  const { doc } = fixture({
    invoke: async (command, args) => {
      if (command === "update_project_timeline") {
        if (++attempts === 1) throw new Error("disk full");
        return { title: "Clip", timeline: JSON.stringify(args.timeline) };
      }
      return null;
    },
  });
  doc.commit({ ...doc.timeline, danmu: true });
  await assert.rejects(() => doc.flushSave(), /disk full/);
  assert.equal(doc.saveState, "error");
  assert.match(doc.saveError, /disk full/);
  await doc.flushSave();
  assert.equal(doc.saveState, "saved");
  assert.equal(attempts, 2);
});

test("preview playback never schedules or writes saves", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ preview: true });
  doc.commit({ ...doc.timeline, danmu: true });
  assert.equal(doc.saveState, "saved");
  assert.equal(doc.hasScheduledSave, false);
});

test("typing a subtitle saves live but its edit is one undo step when it ends", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const timeline = {
    ...baseTimeline(),
    subtitles: [{ id: "s", clip_id: "a", start: 1, end: 2, text: "a" }],
  };
  const { doc } = fixture({ timeline });
  const initial = doc.timeline;
  doc.beginEdit();
  doc.timeline = timelineApi.updateSubtitleText(doc.timeline, "s", "ab");
  doc.scheduleSave();
  assert.equal(doc.undoStack.length, 0, "typing does not commit each keystroke");
  assert.equal(doc.saveState, "pending");
  doc.endEdit();
  assert.equal(doc.undoStack.length, 1);
  assert.equal(doc.undoStack[0], initial);
  doc.undo();
  assert.equal(doc.timeline.subtitles[0].text, "a");
});

test("taking and replacing overlay runs preserves the timeline before a newly added item", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { doc } = fixture({ timeline: withOverlay(baseTimeline()) });
  const initial = doc.timeline;
  const added = {
    ...initial,
    tracks: [{ id: "t1", kind: "sticker", items: [...initial.tracks[0].items, { ...initial.tracks[0].items[0], id: "new" }] }],
  };
  doc.replaceOverlayRun(added);
  assert.equal(doc.overlayEditBefore, initial);
  assert.equal(doc.timeline, added);
  const before = doc.takeOverlayRun();
  assert.equal(before, initial);
  assert.equal(doc.overlayEditBefore, null);
  assert.equal(doc.timeline, added, "taking a run leaves the preview timeline alone");
});
