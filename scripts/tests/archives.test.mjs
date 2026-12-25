import assert from "node:assert/strict";
import test from "node:test";
import { recordingStorage } from "./recording-storage-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

function loadModule(
  invoke = async () => [],
  get_static_url = async (base, path) => `/${base}/${path}`,
  getStorageInitializationStatus = async () => ({ loading: false, error: null }),
) {
  return loadLibModule("archives", [], {
    "./invoker": { invoke, get_static_url },
    "./recording-storage": recordingStorage,
    "./storage-initialization": { getStorageInitializationStatus },
  });
}

const room = { platform: "bilibili", room_id: "123" };
const record = (index, props = {}) => ({
  ...room, live_id: String(index).padStart(4, "0"), parent_id: "parent",
  title: `record ${index}`, created_at: new Date(index * 1000).toISOString(),
  length: index, size: index * 1000, cover: null, ...props,
});

test("room filters and calendar labels share a platform-scoped key across recordings", async () => {
  const { archiveRoomKey, archiveKey } = await loadModule();
  assert.equal(archiveRoomKey(room), "bilibili:123");
  assert.equal(archiveRoomKey(record(1)), archiveRoomKey(record(2)));
  assert.notEqual(archiveRoomKey(room), archiveRoomKey(record(1, { platform: "douyin" })));
  assert.equal(archiveKey(record(1)), "bilibili:123:0001");
});

test("archive covers skip unavailable storage and pass raw legacy paths to the resolver", async () => {
  const unavailable = record(1, { storage_available: false, cover: "stale" });
  const legacy = record(2, { platform: "tiktok", room_id: "@room name", live_id: "a#b" });
  const calls = [];
  const api = await loadModule(async () => [unavailable, legacy], async (base, path) => {
    calls.push([base, path]);
    return "resolved";
  });
  const rows = await api.loadRoomArchives(null);
  assert.deepEqual(calls, [["cache", "tiktok/@room name/a#b/cover.jpg"]]);
  assert.equal(rows[0].cover, "");
  assert.equal(rows[1].cover, "resolved");
  assert.equal(unavailable.cover, "stale");
});

test("room archives load beyond 100 entries and hydrate covers without changing API rows", async () => {
  const rows = Array.from({ length: 237 }, (_, index) => record(index));
  const requests = [];
  const api = await loadModule(async (command, args) => {
    assert.equal(command, "get_archives");
    requests.push({ ...args });
    return rows.slice(args.offset, args.offset + args.limit);
  });
  const result = await api.loadRoomArchives(room);
  assert.deepEqual(requests, [0, 100, 200].map((offset) => ({ platform: "bilibili", roomId: "123", offset, limit: 100 })));
  assert.equal(result.length, 237);
  assert.equal(result[236].cover, "/cache/bilibili/123/0236/cover.jpg");
  assert.equal(rows[236].cover, null);
});

test("the first archive page is visible while the next page is still pending", { timeout: 2000 }, async () => {
  const rows = Array.from({ length: 101 }, (_, index) => record(index));
  let release;
  const lastPage = new Promise(resolve => { release = resolve; });
  const api = await loadModule(async (_command, { offset }) => offset ? lastPage : rows.slice(0, 100));
  let published;
  const firstPage = new Promise(resolve => { published = resolve; });
  const pending = api.loadRoomArchives(room, { onProgress: published });
  const preview = await firstPage;
  assert.equal(preview.length, 100);
  release(rows.slice(100));
  assert.equal((await pending).length, 101);
  assert.equal(preview.length, 100);
});

test("closing during a page request prevents later requests and cover work", async () => {
  let active = true;
  let calls = 0;
  const api = await loadModule(async () => {
    calls++;
    active = false;
    return Array.from({ length: 100 }, (_, index) => record(index));
  });
  const result = await api.loadRoomArchives(room, { active: () => active });
  assert.equal(calls, 1);
  assert.equal(result.length, 0);
});

test("a server repeating the same full page cannot create duplicates or an endless fetch", async () => {
  let calls = 0;
  const api = await loadModule(async () => {
    calls++;
    return Array.from({ length: 100 }, (_, index) => record(index));
  });
  assert.equal((await api.loadRoomArchives(room)).length, 100);
  assert.equal(calls, 2);
});

test("only a caller that needs wall-clock coverage opts in on every archive page", async () => {
  const requested = [];
  const rows = Array.from({ length: 102 }, (_, index) => record(index));
  const api = await loadModule(async (_command, args) => {
    requested.push(args.includeTiming);
    return rows.slice(args.offset, args.offset + args.limit);
  });
  await api.loadRoomArchives(null);
  await api.loadRoomArchives(room, { includeTiming: true });
  assert.deepEqual(requested, [undefined, undefined, true, true]);
});

test("open archive actions follow the latest exact record or clear a vanished target", async () => {
  const { archiveKey, findArchive } = await loadModule();
  const key = archiveKey(record(1));
  const others = [record(1, { platform: "douyin" }), record(1, { room_id: "456" }), record(2)];
  const refreshed = record(1, { storage_available: false });
  assert.equal(findArchive([...others, refreshed], key), refreshed);
  assert.equal(findArchive(others, key), null);
  assert.equal(findArchive([refreshed], null), null);
});

test("sorting works across the full archive collection with stable ties and no mutation", async () => {
  const api = await loadModule();
  const rows = [record(3, { title: "b" }), record(1, { title: "A" }), record(2, { title: "a" })];
  const ids = (items) => Array.from(items, (item) => item.live_id);
  assert.deepEqual(ids(api.sortArchives(rows, "title", "asc")), ["0001", "0002", "0003"]);
  assert.deepEqual(ids(api.sortArchives(rows, "length", "desc")), ["0003", "0002", "0001"]);
  assert.deepEqual(ids(api.sortArchives(rows, "created_at", "asc")), ["0001", "0002", "0003"]);
  assert.deepEqual(ids(rows), ["0003", "0001", "0002"]);
  assert.notEqual(api.archiveKey(rows[0]), api.archiveKey({ ...rows[0], platform: "douyin" }));
});

test("room totals span every archive page and include the ongoing recording only once", async () => {
  const rows = Array.from({ length: 237 }, (_, index) => record(index));
  const api = await loadModule(async (_command, args) => rows.slice(args.offset, args.offset + args.limit));
  const archives = await api.loadRoomArchives(room);
  const current = { ...rows[236], length: rows[236].length + 60, size: rows[236].size + 5_000_000 };
  const totals = api.summarizeRoomArchives(archives, room, current);
  const length = rows.reduce((sum, item) => sum + item.length, 0);
  const size = rows.reduce((sum, item) => sum + item.size, 0);
  assert.deepEqual({ ...totals }, { count: 237, length: length + 60, size: size + 5_000_000 });
  assert.deepEqual({ ...api.summarizeRoomArchives([...archives, archives[236]], room, rows[236]) }, { count: 237, length, size });
  assert.equal(archives[236].length, rows[236].length);
});

test("room totals scope by platform and room, recover current recordings missing from an older snapshot, and handle empty rooms", async () => {
  const api = await loadModule();
  const rows = [record(1), record(2, { platform: "douyin" }), record(3, { room_id: "other" })];
  assert.deepEqual({ ...api.summarizeRoomArchives(rows, room, record(4)) }, { count: 2, length: 5, size: 5_000 });
  assert.deepEqual({ ...api.summarizeRoomArchives(rows, room, record(4, { platform: "douyin" })) }, { count: 1, length: 1, size: 1_000 });
  assert.deepEqual({ ...api.summarizeRoomArchives([], room) }, { count: 0, length: 0, size: 0 });
  assert.deepEqual({ ...api.summarizeRoomArchives([record(1, { length: NaN, size: -1 })], room) }, { count: 1, length: 0, size: 0 });
});

test("archive list lifecycle gates timing, streams only the first snapshot, and settles loading through initialization", async () => {
  let status = { loading: true, error: null };
  const requests = [];
  const rows = Array.from({ length: 101 }, (_, index) => record(index));
  let release;
  let secondPage = new Promise(resolve => { release = resolve; });
  const api = await loadModule(async (_command, args) => {
    requests.push({ includeTiming: Boolean(args.includeTiming), offset: args.offset });
    if (args.offset === 100) return secondPage;
    return rows.slice(args.offset, args.offset + args.limit);
  }, undefined, async () => status);
  const state = { archives: [], loading: false, loadError: "stale error" };
  const pending = api.loadArchiveList(state, "calendar", () => true, room);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(requests, [{ includeTiming: false, offset: 0 }, { includeTiming: false, offset: 100 }]);
  assert.equal(state.archives.length, 100, "the first complete page is visible while the rest is pending");
  assert.equal(state.loadError, "stale error", "errors clear only after the full snapshot arrives");
  release(rows.slice(100));
  await pending;
  assert.equal(state.archives.length, 101);
  assert.equal(state.loading, true, "loading follows the in-progress startup catalog");
  assert.equal(state.loadError, "");

  status = { loading: false, error: null };
  secondPage = new Promise(resolve => { release = resolve; });
  const ready = api.loadArchiveList(state, "calendar", () => true, room);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(requests, [
    { includeTiming: false, offset: 0 }, { includeTiming: false, offset: 100 },
    { includeTiming: true, offset: 0 }, { includeTiming: true, offset: 100 },
  ]);
  assert.equal(state.loading, true, "keep loading through the actual archive snapshot");
  assert.equal(state.archives.length, 101, "an existing list is not replaced by partial pages");
  release(rows.slice(100, 101));
  await ready;
  assert.equal(state.loading, false, "loading settles once the ready snapshot arrives");
  assert.equal(state.archives.length, 101);
});

test("archive list lifecycle ignores stale work and reports storage errors without loading records", async () => {
  let status = { loading: false, error: null };
  let release;
  let requestStarted;
  let archiveReads = 0;
  const started = new Promise(resolve => { requestStarted = resolve; });
  const firstResponse = new Promise(resolve => { release = resolve; });
  const api = await loadModule(async () => {
    archiveReads++;
    if (archiveReads === 1) {
      requestStarted();
      return await firstResponse;
    }
    return [record(3)];
  }, undefined, async () => status);
  const state = { archives: [record(1)], loading: false, loadError: "previous error" };
  let active = true;
  const stale = api.loadArchiveList(state, "list", () => active, room);
  await started;
  active = false;
  const beforeRelease = { ...state, archives: [...state.archives] };
  release([record(2)]);
  await stale;
  assert.deepEqual(state, beforeRelease, "a stale response cannot touch archives, loading or the last error");
  assert.equal(state.loading, true, "loading was raised for the request and kept because it is no longer active");
  assert.match(state.loadError, /previous error/);
  assert.deepEqual(state.archives.map(item => item.live_id), ["0001"]);

  status = { loading: false, error: "catalog unavailable" };
  const readsBeforeError = archiveReads;
  await api.loadArchiveList(state, "list", () => true, room);
  assert.equal(archiveReads, readsBeforeError, "failed storage status must not read archives");
  assert.equal(state.loading, false);
  assert.match(state.loadError, /catalog unavailable/);
});
