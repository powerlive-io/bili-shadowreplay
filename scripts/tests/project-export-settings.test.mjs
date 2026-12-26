import assert from "node:assert/strict";
import test from "node:test";
import { loadProjectEditorExport } from "./svelte-module-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

const timelineApi = await loadLibModule("project-timeline");
const subtitleApi = await loadLibModule("subtitle-ass");
const plain = (value) => JSON.parse(JSON.stringify(value));
const defaults = () => ({ codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" });

// Load the real export controller module. Static services and I/O come through
// the module's own imports, replaced by the fixture's synthetic bindings.
async function fixture({ desktop = true, pick = async () => "/export.mp4", danmu = false } = {}) {
  const calls = [], patches = [], exports = [], alerts = [], downloads = [];
  const saved = {
    ...timelineApi.emptyTimeline(),
    clips: [{ id: "clip", material_id: 1, start: 0, end: 10 }],
    subtitles: [],
    danmu,
    render_settings: defaults(),
  };
  const f = {
    calls, patches, exports, alerts, downloads, saved,
    desktop, pick,
    invoke: async (command, args) => defaultInvoke(command, args),
  };
  async function defaultInvoke(command, args) {
    calls.push(command);
    if (command === "update_project_output_settings") {
      patches.push(plain(args));
      if (args.danmu != null) saved.danmu = args.danmu;
      if (args.renderSettings != null) saved.render_settings = plain(args.renderSettings);
    } else if (command === "export_project") {
      exports.push(plain(args));
      return { path: args.target ?? "/export.mp4", download: desktop ? null : "clip-1.mp4" };
    } else {
      throw new Error(`Unexpected command: ${command}`);
    }
  }
  const api = await loadProjectEditorExport({
    desktop,
    generateEventId: () => "export-1",
    save: async () => {
      calls.push("pick");
      return f.pick();
    },
    invoke: (command, args) => f.invoke(command, args),
  });
  const doc = {
    projectId: 1,
    project: { id: 1 },
    get timeline() { return f.timeline ?? plain(saved); },
    get title() { return f.title ?? "Test clip"; },
    get baseSnapshot() { return JSON.parse(f.syncedTimeline ?? JSON.stringify(saved)); },
    async saveAll() { calls.push("saveTimeline"); },
    projectRefresh: {
      async run() {
        calls.push("refresh");
        f.timeline = plain(saved);
        f.syncedTimeline = JSON.stringify(saved);
      },
    },
  };
  f.refreshProject = () => doc.projectRefresh.run();
  const state = new api.ProjectExport({
    doc,
    alert: (message) => alerts.push(message),
    confirm: async () => false,
    pausePlayer() {},
    settleEdits: () => { calls.push("settleEdits"); },
    renderOverlays: async () => [],
    getSubtitleStyle: () => subtitleApi.DEFAULT_SUBTITLE_STYLE,
    getFrameRate: () => f.frameRate ?? 30,
    getFrameRateKey: () => f.frameRateKey ?? "",
    adoptFrameRate: (fps, key) => { f.frameRate = fps; f.frameRateKey = key; },
    download: (url, fileName) => downloads.push({ url, fileName }),
  });
  return Object.assign(f, { state, api, doc, control: api.control });
}

for (const status of ["cancelled", "success", "failed"]) {
  test(`persisted ${status} releases the export without a progress completion event`, async () => {
    const f = await fixture({ desktop: false });
    const { state, alerts, downloads } = f;
    const task = { id: "export-1", status: "processing", message: "render failed" };
    const invoke = f.invoke;
    f.invoke = (name, args) => name === "get_tasks"
      ? [{ id: "other", status: "success" }, task]
      : invoke(name, args);
    await state.openSettings();
    await state.confirm();
    const refresh = f.control.readTasks;
    await refresh.run();
    assert.equal(state.exporting, task.id);
    task.status = status;
    await Promise.all([refresh.run(), refresh.run()]);
    assert.equal(state.exporting, null);
    assert.equal(f.control.readTasks, null);
    assert.equal(f.control.stopped, true);
    assert.deepEqual(downloads.map((entry) => entry.fileName), status === "success" ? ["Test clip.mp4"] : []);
    assert.deepEqual(alerts, status === "failed" ? [task.message] : []);
  });
}

test("an untouched export dialog uses settings saved by another window", async () => {
  const f = await fixture();
  await f.state.openSettings();
  f.saved.danmu = true;
  f.saved.render_settings = { ...defaults(), bitrate_kbps: 16000 };
  // A background refresh must not redefine which options the user edited.
  await f.refreshProject();
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports[0].timeline, f.saved);
  assert.equal(f.state.showSettings, false);
  assert.deepEqual(f.alerts, []);
});

test("editing only danmaku preserves encoding changed while the file picker is open", async () => {
  const f = await fixture({ pick: async () => {
    assert.deepEqual(f.patches, []);
    f.saved.render_settings = { ...defaults(), codec: "h264", priority: "quality", bitrate_kbps: 16000 };
    return "/export.mp4";
  } });
  await f.state.openSettings();
  f.state.danmu = true;
  await f.state.confirm();
  assert.deepEqual(f.patches, [{ id: 1, danmu: true, renderSettings: null }]);
  assert.equal(f.exports[0].timeline.render_settings.bitrate_kbps, 16000);
  assert.equal(f.exports[0].timeline.render_settings.codec, "h264");
  assert.equal(f.exports[0].timeline.render_settings.priority, "quality");
  assert.equal(f.exports[0].timeline.danmu, true);
  assert.ok(f.calls.indexOf("pick") < f.calls.indexOf("update_project_output_settings"));
  assert.deepEqual(f.alerts, []);
});

test("editing encoding preserves remote danmaku and writes the complete encoding mode", async () => {
  const f = await fixture();
  f.saved.render_settings = { ...defaults(), bitrate_kbps: 8000 };
  await f.state.openSettings();
  f.saved.danmu = true;
  f.state.settings = { ...defaults(), codec: "h264", priority: "quality", bitrate_kbps: 10000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, [{ id: 1, danmu: null, renderSettings: f.state.settings }]);
  assert.equal(f.exports[0].timeline.danmu, true);
  assert.deepEqual(f.exports[0].timeline.render_settings, f.state.settings);
  assert.deepEqual(f.alerts, []);
});

for (const [field, value] of [
  ["codec", "h264"], ["priority", "quality"], ["bitrate_kbps", 16000],
  ["resolution", "1080p"], ["resolution", "4k"], ["resolution", "2k"],
  ["resolution", "portrait"], ["resolution", "square"],
]) {
  test(`changing only ${field} to ${value} persists all encoding settings`, async () => {
    const f = await fixture();
    await f.state.openSettings();
    assert.deepEqual(plain(f.state.settings), defaults());
    f.state.settings[field] = value;
    await f.state.confirm();
    assert.deepEqual(f.patches, [{ id: 1, danmu: null, renderSettings: { ...defaults(), [field]: value } }]);
    assert.deepEqual(f.exports[0].timeline.render_settings, f.patches[0].renderSettings);
    assert.deepEqual(f.alerts, []);
  });
}

test("cancelling the file picker persists nothing and keeps the export dialog editable", async () => {
  const f = await fixture({ pick: async () => null });
  await f.state.openSettings();
  const before = plain(f.saved);
  f.state.danmu = true;
  f.state.settings = { ...defaults(), bitrate_kbps: 16000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports, []);
  assert.deepEqual(f.saved, before);
  assert.equal(f.calls.includes("saveTimeline"), false);
  assert.equal(f.state.showSettings, true);
  assert.equal(f.state.preparing, false);
  assert.deepEqual(f.alerts, []);
});

test("options restored to their opening values do not overwrite remote updates", async () => {
  const f = await fixture();
  await f.state.openSettings();
  f.state.danmu = true;
  f.state.settings = { ...defaults(), priority: "quality" };
  f.state.danmu = false;
  f.state.settings = defaults();
  f.saved.danmu = true;
  f.saved.render_settings = { ...defaults(), codec: "h264", bitrate_kbps: 4000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, []);
  assert.deepEqual(f.exports[0].timeline, f.saved);
});

test("web export saves explicit false and new settings without opening a file picker", async () => {
  const f = await fixture({ desktop: false, danmu: true });
  await f.state.openSettings();
  f.state.danmu = false;
  f.state.settings = { ...defaults(), bitrate_kbps: 12000 };
  await f.state.confirm();
  assert.deepEqual(f.patches, [{ id: 1, danmu: false, renderSettings: { ...defaults(), bitrate_kbps: 12000 } }]);
  assert.equal(f.calls.includes("pick"), false);
  assert.equal(f.exports[0].target, null);
  assert.equal(f.exports[0].timeline.danmu, false);
  assert.deepEqual(f.alerts, []);
});

test("editor resolution previews immediately and persists through the output settings endpoint", async () => {
  const f = await fixture({ danmu: true });
  for (const resolution of ["1080p", "portrait", "square", "original"]) {
    const changing = f.state.changeOutputResolution(resolution);
    assert.equal(f.state.pendingResolution, resolution);
    await changing;
    assert.deepEqual(f.patches.at(-1), { id: 1, renderSettings: { ...defaults(), resolution } });
    assert.equal(f.doc.timeline.render_settings.resolution, resolution);
    assert.equal(f.saved.danmu, true);
    assert.equal(f.state.pendingResolution, null);
  }
  assert.ok(f.calls.indexOf("saveTimeline") < f.calls.indexOf("update_project_output_settings"));
  assert.deepEqual(f.alerts, []);
});

test("failed editor resolution save releases its optimistic preview", async () => {
  const f = await fixture();
  f.invoke = async () => { throw new Error("save failed"); };
  await f.state.changeOutputResolution("4k");
  assert.equal(f.state.pendingResolution, null);
  assert.equal(f.doc.timeline.render_settings.resolution, "original");
  assert.equal(f.alerts.length, 1);
});

test("export failures release the task state and allow retry", async () => {
  const f = await fixture({ desktop: false });
  await f.state.openSettings();
  const original = f.invoke;
  let attempts = 0;
  f.invoke = async (name, args) => {
    if (name === "export_project" && ++attempts === 1) throw new Error("render failed");
    return original(name, args);
  };
  await f.state.confirm();
  assert.equal(f.state.exporting, null);
  assert.match(f.alerts[0], /render failed/);
  await f.state.confirm();
  assert.equal(f.exports.length, 1);
  assert.equal(f.state.exporting, "export-1");
});

test("exporting refuses a second run while active and ignores stale task refreshes", async () => {
  const f = await fixture({ desktop: false });
  await f.state.openSettings();
  await f.state.confirm();
  assert.equal(f.state.exporting, "export-1");
  await f.state.confirm();
  assert.equal(f.exports.length, 1);
  f.state.dispose();
  assert.equal(f.state.exporting, null);
});

test("the chosen file name keeps the title at picker time while task metadata sees the latest title", async () => {
  const f = await fixture({ pick: async () => "/picked.mp4" });
  f.title = "Before";
  f.invoke = async (command, args) => {
    if (command === "export_project") {
      f.exports.push(plain(args));
      return { path: "/picked.mp4", download: null };
    }
    throw new Error(`Unexpected command: ${command}`);
  };
  await f.state.openSettings();
  f.state.settings = defaults();
  // The title changes after the picker returns and before the task starts.
  const pick = f.pick;
  f.pick = async () => {
    const target = await pick();
    f.title = "Renamed while saving";
    return target;
  };
  await f.state.confirm();
  assert.equal(f.exports[0].target, "/picked.mp4");
  // fileName is computed before awaiting saveAll; the task metadata reads the title when starting.
  const announced = f.control.announced.at(-1);
  assert.equal(JSON.parse(announced.metadata).title, "Renamed while saving");
});
