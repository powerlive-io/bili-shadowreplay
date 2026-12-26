import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { compile } from "svelte/compiler";
import { render } from "svelte/server";
import { recordingStorage } from "./recording-storage-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { archiveFilesAvailable, archiveStorageReason } = recordingStorage;
const read = path => readFile(new URL(`../../src/${path}`, import.meta.url), "utf8");
const row = (live_id, storage_available = true) => ({
  live_id, platform: "bilibili", room_id: "room", parent_id: "parent",
  title: `Recording ${live_id}`, length: 60, size: 1024, created_at: "2026-01-01",
  storage_backend_id: `disk-${live_id}`, storage_available,
});
const plain = value => JSON.parse(JSON.stringify(value));
const refreshModule = new vm.SourceTextModule(ts.transpileModule(await read("lib/state-refresh.ts"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText);
await refreshModule.link(() => new vm.SyntheticModule(["listen"], function () {
  this.setExport("listen", async () => () => {});
}));
await refreshModule.evaluate();

async function handlers(path, state) {
  state = {
    storageLoading: false, storageError: "", statsLoaded: false, RECORDS_PER_PAGE: 5,
    createStateRefresh: refreshModule.namespace.createStateRefresh,
    getStorageInitializationStatus: async () => ({ loading: false, error: null }),
    ...state,
  };
  const source = await read(path);
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const parsed = ts.createSourceFile("component.ts", script, ts.ScriptTarget.Latest, true);
  const functions = parsed.statements.filter(ts.isFunctionDeclaration).map(node => node.getText(parsed)).join("\n");
  const archives = await loadLibModule("archives", [], {
    "./invoker": {
      invoke: (...args) => state.invoke?.(...args),
      get_static_url: (...args) => state.get_static_url?.(...args),
    },
    "./recording-storage": recordingStorage,
    "./storage-initialization": {
      getStorageInitializationStatus: (...args) => state.getStorageInitializationStatus(...args),
    },
  });
  state.loadArchiveList = archives.loadArchiveList;
  const context = vm.createContext(Object.assign(state, recordingStorage));
  vm.runInContext(ts.transpileModule(functions, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText, context);
  if (path === "page/Summary.svelte") {
    const refresh = parsed.statements.find(node => ts.isVariableStatement(node)
      && node.declarationList.declarations.some(item => item.name.getText(parsed) === "stateRefresh"));
    vm.runInContext(ts.transpileModule(refresh.getText(parsed), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
    }).outputText, context);
  }
  return state;
}

test("availability is pinned to each archive and only explicit false blocks legacy records", () => {
  assert.equal(archiveFilesAvailable(row("old", false)), false);
  assert.equal(archiveFilesAvailable(row("new")), true);
  assert.equal(archiveFilesAvailable({ storage_backend_id: "removed-but-legacy-response" }), true);
  assert.equal(archiveFilesAvailable({ storage_available: null }), true);
  assert.equal(archiveFilesAvailable(null), false);
  assert.match(archiveStorageReason(row("old", false)), /disk-old/);
  assert.equal(archiveStorageReason({ storage_unavailable_reason: "Unsupported S3 backend" }), "Unsupported S3 backend");
});

test("storage badges distinguish startup previews, unavailable storage and ready rows", async () => {
  const source = await read("lib/components/ArchiveStorageBadge.svelte");
  const module = new vm.SourceTextModule(compile(source, { generate: "server" }).js.code);
  await module.link(async name => {
    const exports = name === "../recording-storage" ? recordingStorage : await import(name);
    return new vm.SyntheticModule(Object.keys(exports), function () {
      for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
    });
  });
  await module.evaluate();
  const show = (archive, props = {}) => render(module.namespace.default, { props: { archive, ...props } }).body;
  const preview = { ...row("scanning", false), storage_initializing: true, storage_unavailable_reason: "正在加载存储目录，仅可查看录播信息" };
  assert.equal(archiveFilesAvailable(preview), false);
  assert.match(show(preview), /ui-badge-accent[^>]*title="正在加载存储目录，仅可查看录播信息"[^>]*>加载中 · 仅可查看/);
  assert.doesNotMatch(show(preview), /ui-badge-danger|存储不可用/);
  assert.match(show(row("old", false)), /ui-badge-danger[^>]*>存储不可用 · 仅记录/);
  assert.match(show(row("old", false)), /disk-old/);
  assert.match(show(row("new")), /存储：disk-new/);
  assert.doesNotMatch(show(row("new")), /已配置|未检测文件/);
  assert.doesNotMatch(show(row("new")), /存储不可用/);
  assert.match(show(row("new"), { showLabel: false }), /disk-new/);
  assert.doesNotMatch(show(row("new"), { showLabel: false }), /存储：/);
  assert.match(show(row("old", false), { showLabel: false }), /存储不可用/);
  assert.match(show({}, { showLabel: false }), /—/);
});

test("recent cards place the identifier before size and archive tables give storage its own column", async () => {
  const summary = await read("page/Summary.svelte");
  const metadata = summary.match(/<p class="mt-1 text-\[11px\] text-fg-muted">([\s\S]*?)<\/p>/)[1];
  assert.match(metadata, /format_date[\s\S]*ArchiveStorageBadge archive=\{record\} showLabel=\{false\}[\s\S]*formatSize\(record.size\)/);
  assert.equal((summary.match(/<ArchiveStorageBadge/g) || []).length, 1);
  const list = await read("lib/components/ArchiveList.svelte");
  assert.match(list, /<th[^>]*>存储<\/th>\s*<th[^>]*>大小<\/th>/);
  const cell = list.match(/<td[^>]*>\s*<ArchiveStorageBadge \{archive\} showLabel=\{false\} \/>\s*<\/td>/);
  assert.ok(cell, "the identifier/status belongs to its own table cell, including compact mode");
});

test("single preview/delete and mixed batch delete never invoke file operations for missing storage", async () => {
  const calls = [];
  const records = [row("available"), row("missing", false)];
  const state = await handlers("lib/components/ArchiveList.svelte", {
    archives: records, selectedArchives: new Set(records.map(item => item.live_id)),
    actionError: "", invoke: async (...args) => calls.push(args),
  });
  await state.playArchive(records[1]);
  assert.match(state.actionError, /disk-missing/);
  await assert.rejects(state.deleteArchive(records[1]), /disk-missing/);
  await assert.rejects(state.deleteSelectedArchives(), /disk-missing/);
  assert.equal(calls.length, 0, "preflight the entire batch before deleting even its available first item");
  assert.equal(state.selectedArchives.size, 2);
  await state.playArchive(records[0]);
  assert.equal(calls[0][0], "open_live");
});

test("whole-clip groups retain missing rows but select and submit only available archives", async () => {
  const rows = [row("one"), row("two", false), row("three", undefined)];
  // Explicitly simulate an older server response without the flag.
  delete rows[2].storage_available;
  const requests = [];
  const state = await handlers("lib/components/GenerateWholeClipModal.svelte", {
    ...await loadLibModule("whole-clip-selection", [], { "./recording-storage": recordingStorage }),
    archive: rows[0], wholeClipArchives: null,
    loadSeq: 0, archiveLoadState: "loading", isSubmitting: false, generationError: "", outputName: "",
    encodeDanmu: false, reencode: false, showModal: true, onGenerated() {},
    get_static_url: async () => "/cover", console,
    invoke: async (command, args) => {
      if (command === "get_archives_by_parent_id") {
        assert.deepEqual(plain(args), { platform: "bilibili", roomId: "room", parentId: "parent" });
        return rows.map(row => ({ ...row }));
      }
      requests.push({ command, args: plain(args) });
    },
  });
  await state.loadWholeClipArchives("bilibili", "room", "parent");
  assert.equal(state.wholeClipArchives.rows.length, 3);
  assert.deepEqual(plain(state.wholeClipArchives.selectedLiveIds), ["one", "three"]);
  state.selectAll();
  assert.deepEqual(plain(state.wholeClipArchives.selectedLiveIds), ["one", "three"]);
  state.handleSelectionChange({ currentTarget: { checked: true } }, "two");
  assert.deepEqual(plain(state.wholeClipArchives.selectedLiveIds), ["one", "three"]);
  state.wholeClipArchives.selectedLiveIds = ["one", "two"];
  await state.generateWholeClip();
  assert.equal(requests.length, 0);
  assert.match(state.generationError, /存储不可用/);
  state.wholeClipArchives.selectedLiveIds = ["three", "removed"];
  await state.generateWholeClip();
  assert.equal(requests.length, 0);
  state.selectAll();
  await state.generateWholeClip();
  assert.deepEqual(requests[0].args.selectedLiveIds, ["one", "three"]);
  state.wholeClipArchives.selectedLiveIds = ["three", "one"];
  state.outputName = "custom.mp4";
  rows[2].storage_available = false;
  await state.loadWholeClipArchives("bilibili", "room", "parent");
  assert.deepEqual(plain(state.wholeClipArchives.selectedLiveIds), ["one"]);
  assert.equal(state.outputName, "custom.mp4");
  assert.match(state.generationError, /部分已选片段/);
});

test("saved summaries/subtitles remain readable while generation and highlight clips are blocked", async () => {
  const requests = [];
  const archive = row("missing", false);
  const invoke = async (command) => {
    requests.push(command);
    return { status: "success", summary_markdown: "Saved summary", subtitle_srt: "Saved subtitle" };
  };
  const state = await handlers("lib/components/ArchiveSummaryModal.svelte", {
    ...await loadLibModule("archive-summary", [], {
      "./llm": await loadLibModule("llm"), "./invoker": { invoke },
    }),
    archive, actionLoading: false, loading: false, error: "", summary: null, pollTimer: null,
    session: { platform: archive.platform, roomId: archive.room_id, liveId: archive.live_id },
    invoke,
    onUpdated() {},
  });
  await state.loadSummary(state.session);
  assert.equal(state.summary.summary_markdown, "Saved summary");
  assert.equal(state.summary.subtitle_srt, "Saved subtitle");
  await state.generate(false);
  await state.generate(true);
  assert.deepEqual(requests, ["get_archive_summary"]);
  const clip = await handlers("lib/components/ArchiveClipButton.svelte", {
    archive, disabled: false, activeRanges: [{ start: 0, end: 10 }], showConfirm: false,
  });
  clip.openConfirm();
  await clip.generateClip();
  assert.equal(clip.showConfirm, false);
});

test("direct preview waits for archive metadata and hides every file surface on explicit unavailability", async () => {
  const source = await read("AppLive.svelte");
  const unavailableBranch = source.indexOf("{:else if !archiveFilesAvailable(archive)}");
  const workspace = source.indexOf('<div class="preview-workspace"');
  assert.ok(unavailableBranch > 0 && workspace > unavailableBranch);
  assert.match(source.slice(unavailableBranch, workspace), /\{:else\}/);
  for (const component of ["<Player", "<ArchiveTimeline", "<ArchiveInspector"]) {
    assert.ok(source.indexOf(component) > workspace);
  }
  const state = await handlers("AppLive.svelte", {
    archive: row("initial"), archiveError: "", disposed: false, platform: "bilibili", room_id: "room", live_id: "missing",
    invoke: async (cmd, args) => {
      assert.equal(cmd, "get_archive");
      assert.deepEqual(plain(args), { platform: "bilibili", roomId: "room", liveId: "missing" });
      return row("missing", false);
    }, set_title() {},
  });
  await state.refreshArchive();
  assert.equal(archiveFilesAvailable(state.archive), false);
  state.invoke = async () => { throw new Error("offline"); };
  await state.refreshArchive();
  assert.equal(state.archive, null, "do not keep a stale player mounted after a failed metadata reload");
  assert.match(state.archiveError, /offline/);
});

test("dashboard refresh updates old rows after backend removal even when newest live ID is unchanged", async () => {
  const state = await handlers("page/Summary.svelte", {
    summary: {}, total: 0, online: 0, disk_usage: 0, account_count: 0,
    total_length: 0, today_record_count: 0, offset: 2, hasMore: false,
    recent_records: [row("latest"), row("old")],
    get_static_url: async () => "/cover",
    invoke: async command => {
      assert.notEqual(command, "get_disk_info", "host telemetry must not block the summary");
      if (command === "get_recorder_list") return { count: 0, recorders: [] };
      if (command === "get_recent_record") return [row("latest"), row("old", false)];
      return 0;
    },
  });
  await state.update_summary();
  assert.equal(state.recent_records[1].storage_available, false);
  assert.equal(state.recent_records[1].cover, "");
  assert.equal(state.recent_records[0].live_id, "latest");
});

test("dashboard refresh reopens exhausted pagination when new rows displace old ones", async () => {
  const rows = [row("new"), row("latest"), row("old")];
  const state = await handlers("page/Summary.svelte", {
    summary: {}, total: 0, online: 0, disk_usage: 0, account_count: 0,
    total_length: 0, today_record_count: 0, offset: 2, hasMore: false,
    hasNewRecords: false, loading: false, RECORDS_PER_PAGE: 2,
    recent_records: [row("latest"), row("old")],
    get_static_url: async () => "/cover",
    invoke: async (command, args) => {
      if (command === "get_recorder_list") return { count: 0, recorders: [] };
      if (command === "get_recent_record") return rows.slice(args.offset, args.offset + args.limit);
      return 0;
    },
  });
  await state.update_summary();
  assert.equal(state.hasMore, true);
  assert.equal(state.offset, 2);
  assert.deepEqual(plain(state.recent_records.map(item => item.live_id)), ["new", "latest"]);
  await state.loadMoreRecords();
  assert.deepEqual(plain(state.recent_records.map(item => item.live_id)), ["new", "latest", "old"]);
  assert.equal(state.hasMore, false);

  rows.length = 0;
  await state.update_summary();
  assert.equal(state.recent_records.length, 0);
  rows.push(row("after-empty"));
  await state.update_summary();
  assert.equal(state.recent_records[0].live_id, "after-empty");
});

test("dashboard shows the current partial scan and stats, then refreshes after cutover", async () => {
  const requests = [];
  let initializing = true;
  const state = await handlers("page/Summary.svelte", {
    summary: {}, total: 0, online: 0, disk_usage: 0, account_count: 0,
    total_length: 0, today_record_count: 0, offset: 0, hasMore: true,
    hasNewRecords: false, loading: false, RECORDS_PER_PAGE: 5, recent_records: [],
    getStorageInitializationStatus: async () => ({ loading: initializing, error: null }),
    get_static_url: async () => "/cover",
    invoke: async command => {
      requests.push(command);
      if (command === "get_recorder_list") return { count: 2, recorders: [{ room_info: { status: true } }] };
      if (command === "get_account_count") return 3;
      if (command === "get_recent_record") return initializing ? [row("from-remote", false)] : [row("ready")];
      return 60;
    },
  });
  await state.update_summary();
  await state.loadMoreRecords();
  assert.equal(state.storageLoading, true);
  assert.equal(state.total, 2);
  assert.equal(state.account_count, 3);
  assert.equal(state.statsLoaded, true);
  assert.equal(state.disk_usage, 60);
  assert.deepEqual(plain(state.recent_records.map(item => item.live_id)), ["from-remote"]);
  assert.equal(state.recent_records[0].cover, "");
  assert.equal(requests.filter(command => command === "get_recent_record").length, 1);

  initializing = false;
  await state.update_summary();
  assert.equal(state.storageLoading, false);
  assert.equal(state.recent_records[0].live_id, "ready");
  assert.equal(state.disk_usage, 60);
});

test("a failed dashboard record fetch releases loading and permits the next refresh", async () => {
  const state = await handlers("page/Summary.svelte", {
    loading: false, hasMore: true, hasNewRecords: false, offset: 0,
    RECORDS_PER_PAGE: 5, recent_records: [],
    invoke: async () => { throw new Error("offline"); },
    get_static_url: async () => "/cover",
  });
  await assert.rejects(state.loadMoreRecords(), /offline/);
  assert.equal(state.loading, false);
  state.invoke = async () => [row("retry")];
  await state.loadMoreRecords();
  assert.equal(state.loading, false);
  assert.equal(state.recent_records[0].live_id, "retry");
});

for (const failure of ["get_archive_disk_usage", "get_recent_record", "cover"]) {
  test(`manual dashboard refresh retries after ${failure} fails and preserves the last snapshot`, async () => {
    let failing = true;
    let reads = 0;
    const previous = [row("previous")];
    const state = await handlers("page/Summary.svelte", {
      RECORDS_PER_PAGE: 1, summary: {}, total: 0, online: 0, disk_usage: 0, account_count: 0,
      total_length: 0, today_record_count: 0, offset: 1, hasMore: false,
      recent_records: previous,
      invoke: async command => {
        if (failing && command === failure) throw new Error("temporary failure");
        if (command === "get_recorder_list") return { count: 0, recorders: [] };
        if (command === "get_recent_record") {
          reads++;
          return [row("latest"), row("older")];
        }
        return 0;
      },
      get_static_url: async () => {
        if (failing && failure === "cover") throw new Error("temporary failure");
        return "/cover";
      },
    });
    await state.refreshRecords();
    assert.match(state.storageError, /temporary failure/);
    assert.equal(state.recent_records, previous);
    assert.equal(state.offset, 1);
    assert.equal(state.hasMore, false);

    failing = false;
    const before = reads;
    await state.refreshRecords();
    assert.equal(state.storageError, "");
    assert.equal(reads, before + 1);
    assert.equal(state.recent_records[0].live_id, "latest");
    assert.equal(state.offset, 1);
    assert.equal(state.hasMore, true);
  });
}

test("manual dashboard refresh retains records when initialization fails", async () => {
  const status = { loading: false, error: "startup failed" };
  const previous = [row("previous")];
  const state = await handlers("page/Summary.svelte", {
    recent_records: previous, offset: 1, hasMore: false,
    getStorageInitializationStatus: async () => status,
    invoke: async command => {
      if (command === "get_recorder_list") return { count: 0, recorders: [] };
      assert.equal(command, "get_account_count", "failed startup must not read recording data");
      return 0;
    },
  });
  await state.refreshRecords();
  assert.equal(state.recent_records, previous);
  assert.equal(state.offset, 1);
  assert.equal(state.hasMore, false);
  assert.equal(state.storageLoading, status.loading);
  assert.match(state.storageError, /startup failed/);
});

for (const [path, refresh] of [
  ["page/Archive.svelte", "fetchArchives"],
  ["lib/components/RoomArchiveModal.svelte", "refreshArchives"],
]) {
  test(`${path} shows remote scan progress during initialization, refreshes when ready, and settles errors`, { timeout: 2000 }, async () => {
    let status = { loading: true, error: null };
    const calls = [];
    let release;
    const state = await handlers(path, {
      archiveList: { archives: [], loading: true, loadError: "" },
      rooms: [],
      room: { room_info: { platform: "bilibili", room_id: "room" } },
      getStorageInitializationStatus: async () => status,
      get_static_url: async (base, url) => `/${base}/${url}`,
      invoke: async (command, args) => {
        calls.push({ command, args: args === undefined ? undefined : plain(args) });
        if (command === "get_recorder_list") {
          return { recorders: [{ room_info: { platform: "bilibili", room_id: "configured" } }] };
        }
        if (status.loading) return [row("from-remote", false)];
        return await new Promise(resolve => { release = resolve; });
      },
    });
    const archiveCalls = () => calls.filter(call => call.command === "get_archives");
    const refreshCalendar = () => state[refresh]("calendar", () => true);
    await refreshCalendar();
    assert.equal(state.archiveList.loading, true, "loading must outlive the fast local status request");
    assert.equal(archiveCalls().length, 1);
    assert.equal(state.archiveList.archives[0].live_id, "from-remote");
    const firstCall = archiveCalls()[0].args;
    assert.equal(firstCall.includeTiming, undefined, "a calendar needs precise timing only after initialization");
    if (path === "page/Archive.svelte") {
      assert.equal(calls.filter(call => call.command === "get_recorder_list").length, 1);
      assert.equal(state.rooms[0].room_info.room_id, "configured");
      assert.deepEqual({ platform: firstCall.platform, roomId: firstCall.roomId }, { platform: undefined, roomId: "" }, "the full archive page reads every room");
    } else {
      assert.equal(calls.filter(call => call.command === "get_recorder_list").length, 0);
      assert.deepEqual(state.rooms, []);
      assert.deepEqual({ platform: firstCall.platform, roomId: firstCall.roomId }, { platform: "bilibili", roomId: "room" }, "the modal keeps its single-room scope");
    }

    status = { loading: false, error: null };
    const pending = refreshCalendar();
    for (let i = 0; i < 10; i++) await Promise.resolve();
    assert.equal(state.archiveList.loading, true, "keep loading through the actual archive snapshot");
    assert.equal(archiveCalls()[1].args.includeTiming, true, "a ready calendar opts in on precise timing");
    release([row("loaded")]);
    await pending;
    assert.equal(state.archiveList.loading, false);
    assert.equal(state.archiveList.archives[0].live_id, "loaded");

    status = { loading: false, error: "catalog unavailable" };
    await refreshCalendar();
    assert.equal(state.archiveList.loading, false);
    assert.match(state.archiveList.loadError, /catalog unavailable/);
    assert.equal(archiveCalls().length, 2);

    state.getStorageInitializationStatus = async () => { throw new Error("connection lost"); };
    await refreshCalendar();
    assert.equal(state.archiveList.loading, false);
    assert.match(state.archiveList.loadError, /connection lost/);
  });
}
