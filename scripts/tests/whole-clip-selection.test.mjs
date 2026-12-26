import assert from "node:assert/strict";
import test from "node:test";
import { recordingStorage } from "./recording-storage-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { buildWholeClipSnapshot, selectAllAvailable, toggleWholeClipSelection } =
  await loadLibModule("whole-clip-selection", [], { "./recording-storage": recordingStorage });

const first = { live_id: "first", created_at: "2026-01-01" };
const second = { live_id: "second", created_at: "2026-01-02" };
const third = { live_id: "third", created_at: "2026-01-03" };

test("refresh keeps manual order, drops missing and unavailable IDs, and never adds new ones", () => {
  const gone = { live_id: "gone", created_at: "2026-01-04" };
  const initial = buildWholeClipSnapshot([third, first, gone, second], null);
  assert.deepEqual(initial.snapshot.selectedLiveIds, ["first", "second", "third", "gone"]);
  assert.equal(initial.selectionReduced, false);

  const previous = { ...initial.snapshot, selectedLiveIds: ["third", "second", "gone", "first"] };
  const offline = { ...second, storage_available: false };
  const added = { live_id: "new", created_at: "2026-01-04" };
  const updated = { ...first, length: 120 };
  const { snapshot, selectionReduced } = buildWholeClipSnapshot([added, third, offline, updated], previous);
  assert.deepEqual(snapshot.rows, [updated, offline, third, added]);
  assert.equal(snapshot.available.get("first"), updated);
  assert.deepEqual(snapshot.selectedLiveIds, ["third", "first"]);
  assert.equal(selectionReduced, true);
  assert.deepEqual(previous.selectedLiveIds, ["third", "second", "gone", "first"]);
  assert.deepEqual(selectAllAvailable(snapshot.available), ["first", "third", "new"]);
});

test("an empty selection stays empty; checking appends available IDs once and rechecking moves them last", () => {
  const empty = buildWholeClipSnapshot([], null).snapshot;
  const { snapshot, selectionReduced } = buildWholeClipSnapshot([first, second, { ...third, storage_available: false }], empty);
  assert.deepEqual(snapshot.selectedLiveIds, []);
  assert.equal(selectionReduced, false);
  const toggle = (id, checked) => {
    snapshot.selectedLiveIds = toggleWholeClipSelection(snapshot, id, checked);
  };
  toggle("first", true);
  toggle("second", true);
  toggle("third", true);
  toggle("first", true);
  assert.deepEqual(snapshot.selectedLiveIds, ["first", "second"]);
  toggle("first", false);
  toggle("first", true);
  assert.deepEqual(snapshot.selectedLiveIds, ["second", "first"]);
});
