import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const DEFAULT_PROFILE = { videos: [], cover: "", title: "", tid: 27, tag: "", desc: "", dynamic: "", copyright: 1 };

async function transpile(path) {
  const source = await readFile(new URL(`../../src/lib/${path}`, import.meta.url), "utf8");
  return ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
}

/** Load uploads.ts with real timeline and ASS helpers and stubbed app modules. */
async function loadModule(storage = {}, invoke = async () => {}) {
  const context = vm.createContext({
    crypto: globalThis.crypto,
    localStorage: { getItem: (key) => storage[key] ?? null, setItem: (key, value) => (storage[key] = value) },
  });
  const stub = (exports) =>
    new vm.SyntheticModule(Object.keys(exports), function () {
      for (const [name, value] of Object.entries(exports)) this.setExport(name, value);
    }, { context });
  const modules = new Map();
  async function link(specifier) {
    if (specifier === "svelte/store") return stub({ writable: (value) => ({ set() {}, subscribe() {}, value }) });
    if (specifier === "./interface") return stub({ default_profile: () => structuredClone(DEFAULT_PROFILE) });
    if (specifier === "./invoker") return stub({ invoke });
    const path = `${specifier.replace("./", "")}.ts`;
    if (!modules.has(path)) modules.set(path, new vm.SourceTextModule(await transpile(path), { context }));
    return modules.get(path);
  }
  const module = new vm.SourceTextModule(await transpile("uploads.ts"), { context });
  await module.link(link);
  await module.evaluate();
  return module.namespace;
}

// Values created inside the VM context have its own prototypes.
const plain = (value) => JSON.parse(JSON.stringify(value));

test("a new draft copies the room's last form under the source's title", async () => {
  const template = { ...DEFAULT_PROFILE, title: "上次的标题", tid: 171, tag: "录播", videos: [{ cid: 1 }] };
  const api = await loadModule({ "profile-1": JSON.stringify(template) });
  assert.deepEqual(plain(api.draftProfile("1", "新切片")), { ...template, title: "新切片", videos: [] });
  assert.deepEqual(plain(api.draftProfile("2", "其他房间")), { ...DEFAULT_PROFILE, title: "其他房间" });
  assert.deepEqual(plain(api.draftProfile("", "视频文件")), { ...DEFAULT_PROFILE, title: "视频文件" });
});

test("a project's own saved form wins and keeps its title", async () => {
  const api = await loadModule({ "profile-1": JSON.stringify({ ...DEFAULT_PROFILE, tid: 171 }) });
  // Projects posted before uploads existed saved only part of the form.
  const legacy = JSON.stringify({ title: "已投稿", desc: "简介", tag: "a,b", tid: 21 });
  assert.deepEqual(plain(api.draftProfile("1", "切片标题", legacy)), {
    ...DEFAULT_PROFILE,
    title: "已投稿",
    desc: "简介",
    tag: "a,b",
    tid: 21,
  });
  assert.equal(api.draftProfile("1", "切片标题", JSON.stringify({ desc: "x" })).title, "切片标题");
});

test("stored forms are completed and broken ones fall back to defaults", async () => {
  const api = await loadModule();
  assert.deepEqual(plain(api.parseProfile('{"title":"t","videos":[{"cid":1}]}')), { ...DEFAULT_PROFILE, title: "t" });
  assert.deepEqual(plain(api.parseProfile("")), DEFAULT_PROFILE);
  assert.deepEqual(plain(api.parseProfile("not json")), DEFAULT_PROFILE);
  assert.equal(api.uploadTitle({ profile: "" }), "未命名投稿");
});

test("an account destination survives its draft but is never inherited by another upload", async () => {
  const storage = {};
  const api = await loadModule(storage);
  for (const target of [
    { kind: "append", archive: { aid: 123, bvid: "BV123", title: "回放" } },
    { kind: "season", season: { id: 1, title: "合集" }, section: { id: 2, title: "正片" } },
  ]) {
    const profile = { ...DEFAULT_PROFILE, target, tag: "录播" };
    const saved = JSON.stringify(profile);
    assert.deepEqual(plain(api.parseProfile(saved).target), target);
    assert.equal(api.targetBlocker(target), "");
    assert.ok(api.targetBlocker({ kind: target.kind }));
    api.saveRoomTemplate("1", profile);
    assert.equal(JSON.parse(storage["profile-1"]).target, undefined);
    assert.equal(api.draftProfile("1", "next").tag, "录播");
    assert.equal(api.draftProfile("1", "next", saved).target, undefined);
  }
  assert.ok(api.targetBlocker({ kind: "season", season: { id: 1, title: "合集" } }));
  assert.equal(api.targetBlocker(), "");
});

test("only projects with visible subtitles carry an ASS document", async () => {
  const api = await loadModule();
  const clips = [{ id: "c1", material_id: 1, start: 10, end: 20 }];
  const project = (subtitles) => ({ room_id: "1", timeline: JSON.stringify({ version: 1, clips, subtitles, danmu: false }) });
  assert.equal(api.projectSubtitleAss(project([]), 30), null);
  // Outside the clip's range, so not exported.
  assert.equal(api.projectSubtitleAss(project([{ id: "s1", clip_id: "c1", start: 30, end: 32, text: "hidden" }]), 30), null);
  // From 2 s to 4 s, between the frames before them at 30 FPS, as the editor writes them.
  const ass = api.projectSubtitleAss(project([{ id: "s1", clip_id: "c1", start: 12, end: 14, text: "你好" }]), 30);
  assert.match(ass, /^Dialogue: 0,0:00:01\.98,0:00:03\.98,.*你好$/m);
});

test("posted uploads stay read-only even though they are no longer active", async () => {
  const api = await loadModule();
  for (const [status, editable, active] of [
    ["draft", true, false],
    ["failed", true, false],
    ["exporting", false, true],
    ["posting", false, true],
    ["submitting", false, true],
    ["unconfirmed", false, false],
    ["posted", false, false],
    ["unknown", false, false],
  ]) {
    assert.equal(api.isUploadEditable({ status }), editable, `${status}: editable`);
    assert.equal(api.isUploadActive({ status }), active, `${status}: active`);
  }
});

test("upload labels follow the matching task across transfer, submission and completion", async () => {
  const { createUploadStatusLabel } = await loadModule();
  const upload = { id: 7, status: "posting" };
  const task = { task_type: "upload", metadata: '{"upload_id":7}', message: "正在上传视频" };
  const tasks = [
    { ...task, metadata: "invalid" },
    { ...task, metadata: '{"upload_id":8}', message: "正在上传封面" },
    { ...task, task_type: "export_project", message: "准备导出" },
    task,
  ];
  const initial = createUploadStatusLabel(tasks);
  assert.equal(initial(upload), "正在上传视频");
  assert.equal(initial({ id: 8, status: "posting" }), "正在上传封面");
  task.update = { content: "正在核对原稿件" };
  assert.equal(createUploadStatusLabel(tasks)(upload), "正在核对原稿件");
  upload.status = "submitting";
  task.update.content = "正在追加分 P";
  const latest = createUploadStatusLabel(tasks);
  assert.equal(latest(upload), "正在追加分 P");
  upload.status = "posted";
  assert.equal(latest(upload), "已投稿");
});

test("upload labels support legacy tasks and the interval before task discovery", async () => {
  const { createUploadStatusLabel } = await loadModule();
  const upload = { id: 7, status: "exporting" };
  const fallback = createUploadStatusLabel([]);
  assert.equal(fallback(upload), "正在生成视频");
  upload.status = "submitting";
  assert.equal(fallback(upload), "正在提交稿件");
  const task = { task_type: "upload_procedure", metadata: '{"upload_id":7}', message: "正在加入合集" };
  assert.equal(createUploadStatusLabel([task])(upload), "正在加入合集");
});

test("upload rows share one metadata pass and prefer the newest nonempty stage", async () => {
  const { createUploadStatusLabel } = await loadModule();
  let reads = 0;
  const tasks = Array.from({ length: 100 }, (_, id) => ({
    task_type: "upload", message: `stage ${id}`,
    get metadata() { reads++; return JSON.stringify({ upload_id: id }); },
  }));
  const label = createUploadStatusLabel([
    { task_type: "upload", metadata: '{"upload_id":7}', message: "" },
    { task_type: "upload", metadata: '{"upload_id":"7"}', message: "wrong type" },
    ...tasks,
    { task_type: "upload_procedure", metadata: '{"upload_id":7}', message: "older" },
  ]);
  for (let id = 0; id < tasks.length; id++) {
    assert.equal(label({ id, status: "posting" }), `stage ${id}`);
  }
  assert.equal(reads, tasks.length);
});

test("a source's unposted draft is reused, and a new one started once it is posted", async () => {
  const calls = [];
  const api = await loadModule({}, async (command, args) => {
    calls.push({ command, args: plain(args) });
    return { id: 9 };
  });
  const project = { id: 3, room_id: "", title: "切片", profile: "" };
  const upload = (id, status, source = "project", source_id = 3) => ({ id, status, source, source_id });
  const pick = { source: "project", item: project };

  assert.equal((await api.draftUpload(pick, [upload(1, "posted"), upload(2, "draft")])).id, 2);
  assert.equal((await api.draftUpload(pick, [upload(1, "failed")])).id, 1);
  assert.equal(calls.length, 0);

  // Posted, running, or of another source: none is reused.
  const others = [
    upload(1, "posted"),
    upload(2, "posting"),
    upload(3, "exporting"),
    upload(4, "draft", "material"),
    upload(5, "draft", "project", 8),
  ];
  assert.equal((await api.draftUpload(pick, others)).id, 9);
  assert.deepEqual(calls, [
    {
      command: "preview_upload",
      args: { source: { source: "project", sourceId: 3, file: "" }, profile: { ...DEFAULT_PROFILE, title: "切片" } },
    },
  ]);

  // An untitled material is named after its file.
  calls.length = 0;
  await api.draftUpload({ source: "material", item: { id: 4, room_id: "", title: "", file: "a/b/录播.mp4" } }, []);
  assert.equal(calls[0].args.profile.title, "录播");
});

test("requests reuse the first editable draft before fetching a material or project", async () => {
  const api = await loadModule({}, async command => assert.fail(`unexpected ${command}`));
  for (const source of ["material", "project"]) {
    const request = { source, id: 3 };
    const draft = { id: 1, source, source_id: 3, status: "failed", source_state: "render" };
    const uploads = [
      { ...draft, id: 2, status: "posted" },
      { ...draft, id: 3, source: source === "material" ? "project" : "material" },
      { ...draft, id: 4, source_id: 4 },
      draft,
      { ...draft, id: 5, status: "draft" },
    ];
    assert.equal(await api.draftFromRequest(request, () => uploads), draft);
  }
});

test("requests with no editable draft preview the saved project after loading it", async () => {
  const calls = [];
  const api = await loadModule({}, async (command, args) => {
    calls.push(command);
    if (command === "get_project") {
      assert.equal(args.id, 3);
      return { id: 3, room_id: "", title: "project", profile: '{"title":"saved"}' };
    }
    assert.deepEqual(plain(args.source), { source: "project", sourceId: 3, file: "" });
    assert.equal(args.profile.title, "saved");
    return { id: 0 };
  });
  const posted = { id: 1, source: "project", source_id: 3, status: "posted" };
  const preview = await api.draftFromRequest({ source: "project", id: 3 }, () => [posted]);
  assert.equal(preview.id, 0);
  assert.deepEqual(calls, ["get_project", "preview_upload"]);
});

test("requests recheck drafts after fetching a source and still report missing sources", async () => {
  const calls = [];
  const draft = { id: 5, source: "material", source_id: 3, status: "draft" };
  let uploads = [];
  const api = await loadModule({}, async (command, args) => {
    calls.push([command, args.id]);
    if (command === "get_project") throw new Error("project deleted");
    uploads = [draft];
    return { id: 3, title: "new", room_id: "" };
  });
  assert.equal(await api.draftFromRequest({ source: "material", id: 3 }, () => uploads), draft);
  uploads = [{ ...draft, source: "project", source_state: "missing" }];
  await assert.rejects(api.draftFromRequest({ source: "project", id: 3 }, () => uploads), /project deleted/);
  assert.deepEqual(calls, [["get_video", 3], ["get_project", 3]]);
});

test("the source description says how the video is found", async () => {
  const api = await loadModule();
  assert.match(api.sourceDescription({ source: "material", source_state: "material" }), /素材的视频文件/);
  assert.match(api.sourceDescription({ source: "material", source_state: "render", danmu: true }), /压制弹幕后生成视频/);
  assert.match(
    api.sourceDescription({ source: "material", source_state: "material", danmu_embedded: true }),
    /弹幕已压制在画面中/,
  );
  assert.match(
    api.sourceDescription({ source: "project", source_state: "render", danmu: false, danmu_embedded: true }),
    /素材画面中已压制弹幕/,
  );
  assert.match(api.sourceDescription({ source: "project", source_state: "material" }), /直接使用素材文件/);
  assert.match(api.sourceDescription({ source: "project", source_state: "render", danmu: true }), /生成视频，压制弹幕/);
  assert.match(api.sourceDescription({ source: "project", source_state: "render", danmu: false }), /不压制弹幕/);
  assert.match(api.sourceDescription({ source: "file", source_state: "file" }), /选定的视频文件/);
  assert.match(api.sourceDescription({ source: "file", source_state: "missing" }), /不存在/);
  assert.match(api.sourceDescription({ source: "project", source_state: "missing" }), /已被删除/);
});
