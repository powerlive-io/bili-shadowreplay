import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const videoFiles = await loadLibModule("video-files");
const { generateEventId } = await loadLibModule("interface", [], { "../lib/invoker": { invoke: assert.fail } });
const webUpload = await loadLibModule("web-upload", [], { "./web-endpoint": { ENDPOINT: "" } });
const source = await readFile(new URL("../../src/lib/components/ImportVideoDialog.svelte", import.meta.url), "utf8");
const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const ast = ts.createSourceFile("dialog.ts", script, ts.ScriptTarget.Latest, true);
const code = ts.transpileModule(ast.statements.filter(node => !ts.isImportDeclaration(node))
  .map(node => node.getText(ast)).join("\n"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText;

function dialog({ listen, invoke, open } = {}) {
  const alerts = [];
  let request;
  let destroy;
  let imports = 0;
  const context = vm.createContext({
    listen, invoke, open, TAURI_ENV: !!open, AbortController, generateEventId,
    $props: () => ({ showDialog: true, onImported: () => imports++ }),
    $state: value => value, $derived: value => value, onDestroy(fn) { destroy = fn; },
    ...webUpload, Error, alert: message => alerts.push(message),
    XMLHttpRequest: class {
      upload = { addEventListener: (_, listener) => { this.progress = listener; } };
      open(_, url) { this.url = url; }
      send(data) { this.data = data; request = this; }
      abort() { this.aborted = true; this.onabort(); }
      finish(status, response) { Object.assign(this, { status, response }); this.onload(); }
    },
    ...videoFiles,
  });
  vm.runInContext(code, context);
  const run = expression => vm.runInContext(expression, context);
  return {
    run, alerts, destroy, get imports() { return imports; },
    select(...files) {
      const target = { files, value: files[0].name };
      const done = context.handleFileInputChange({ target });
      assert.equal(target.value, "", "can retry the same file");
      return { xhr: request, done };
    },
  };
}

test("native and web video filters agree with the importer and its format hint", () => {
  const { VIDEO_EXTENSIONS, VIDEO_ACCEPT, VIDEO_FORMAT_LABELS, isVideoFile } = videoFiles;
  assert.deepEqual(VIDEO_EXTENSIONS, ["mp4", "mkv", "avi", "mov", "wmv", "flv", "m4v", "webm"]);
  assert.equal(VIDEO_ACCEPT, ".mp4,.mkv,.avi,.mov,.wmv,.flv,.m4v,.webm,video/*");
  assert.equal(VIDEO_FORMAT_LABELS, "MP4, MKV, AVI, MOV, WMV, FLV, M4V, WebM");
  for (const ext of VIDEO_EXTENSIONS) {
    assert.ok(isVideoFile({ name: `clip.${ext.toUpperCase()}`, type: "" }));
  }
  assert.ok(isVideoFile({ name: "no-extension", type: "video/quicktime" }));
  assert.equal(isVideoFile({ name: "clip.mp4.txt", type: "video/unknown" }), false);
  assert.equal(isVideoFile({ name: "mp4", type: "" }), false);
});

for (const [kind, result] of [
  ["file", ["a.mp4"]],
  ["batch", ["a.mp4", "b.mp4"]],
  ["error", new Error("picker failed")],
]) {
  test(`reopening the import dialog ignores a late native picker ${kind}`, async () => {
    const picker = Promise.withResolvers();
    const calls = [];
    const d = dialog({
      open: () => picker.promise,
      listen: async name => calls.push(name),
      invoke: async command => calls.push(command),
    });
    const pending = d.run("handleFileSelect()");
    d.run("closeDialog(); showDialog = true");
    if (result instanceof Error) picker.reject(result);
    else picker.resolve(result);
    await pending;
    assert.deepEqual(calls, []);
    assert.deepEqual(d.alerts, []);
    assert.equal(d.run("!!selectedFilePath || importing || batchImporting"), false);
  });
}

test("the current native picker still starts one batch in selection order", async () => {
  const paths = ["b.mp4", "a.mp4"];
  const calls = [];
  const d = dialog({
    open: async () => paths,
    listen: async () => {},
    invoke: async (command, args) => calls.push([command, args.filePaths]),
  });
  await d.run("handleFileSelect()");
  assert.deepEqual(calls, [["batch_import_external_videos", paths]]);
  assert.deepEqual(d.alerts, []);
  d.destroy();
});

test("a stale native size response cannot change a reselected file or restore cleared metadata", async () => {
  const sizes = [];
  const choices = [["a.mp4"], "a.mp4", ["b.mp4"]];
  const d = dialog({
    open: async () => choices.shift(),
    invoke: () => {
      const pending = Promise.withResolvers();
      sizes.push(pending);
      return pending.promise;
    },
  });
  const first = d.run("handleFileSelect()");
  await new Promise(resolve => setImmediate(resolve));
  const second = d.run("clearSelectedFile(); handleFileSelect()");
  await new Promise(resolve => setImmediate(resolve));
  sizes[1].resolve(2048);
  await second;
  sizes[0].reject(new Error("stale"));
  await first;
  assert.equal(d.run("selectedFileSize"), 2048);
  assert.equal(d.run("videoTitle"), "a");

  const third = d.run("clearSelectedFile(); handleFileSelect()");
  await new Promise(resolve => setImmediate(resolve));
  d.run("clearSelectedFile()");
  sizes[2].resolve(4096);
  await third;
  assert.equal(d.run("selectedFileSize"), 0);
  assert.equal(d.run("selectedFilePath"), null);
});

test("an API rejection at 64% clears progress and the same video can be retried", async () => {
  const d = dialog();
  const video = new File(["video"], "video.mp4");
  const { xhr, done } = d.select(video);
  assert.equal(xhr.url, "/api/upload_file");
  assert.equal(xhr.responseType, "json");
  assert.equal(xhr.data.get("roomId"), "bsr:import");
  assert.equal(xhr.data.get("file").name, video.name);
  xhr.progress({ lengthComputable: true, loaded: 0, total: 0 });
  assert.equal(d.run("uploadProgress"), 0);
  xhr.progress({ lengthComputable: true, loaded: 10 * 2 ** 30, total: 15.625 * 2 ** 30 });
  assert.equal(d.run("uploadProgress"), 64);
  xhr.finish(200, { code: 1, message: "写入文件失败" });
  await done;
  assert.match(d.alerts[0], /写入文件失败/);
  assert.equal(d.run("uploading || uploadProgress !== 0 || !!selectedFilePath"), false);

  const retry = d.select(video);
  retry.xhr.finish(200, { code: 0, data: { filePath: "/uploads/video.mp4" } });
  await retry.done;
  assert.equal(d.run("selectedFilePath"), "/uploads/video.mp4");
  assert.equal(d.run("uploading"), false);
});

test("single-file staging rejects missing paths, invalid responses and timeouts", async () => {
  const d = dialog();
  const video = new File(["video"], "video.mp4");
  for (const path of [undefined, "", 42]) {
    const { xhr, done } = d.select(video);
    xhr.finish(200, { code: 0, data: { filePath: path } });
    await done;
    assert.match(d.alerts.pop(), /未返回文件路径/);
    assert.equal(d.run("selectedFilePath"), null);
  }
  const invalid = d.select(video);
  invalid.xhr.finish(200, null);
  await invalid.done;
  assert.match(d.alerts.pop(), /响应无效/);
  const timeout = d.select(video);
  timeout.xhr.ontimeout();
  await timeout.done;
  assert.match(d.alerts.pop(), /上传超时/);
  assert.equal(d.run("uploading"), false);
});

test("batch import checks every extension before uploading, even for video MIME types", async () => {
  for (const name of ["no-extension", ".mp4", "clip.mp4.txt"]) {
    const d = dialog();
    const valid = new File(["video"], "first.MP4");
    const invalid = new File(["video"], name, { type: "video/mp4" });
    const { xhr, done } = d.select(valid, invalid);
    assert.equal(xhr, undefined, `must not send a batch containing ${name}`);
    await done;
    assert.ok(d.alerts[0].includes(name));
    assert.equal(d.run("batchImporting || importing || uploading"), false);
    const retry = d.select(valid, new File(["video"], "show.part.WebM"));
    retry.xhr.finish(200, { code: 0, data: {} });
    await retry.done;
    assert.equal(d.imports, 1);
  }
});

test("a single extensionless video can still be staged for media probing", async () => {
  const d = dialog();
  const { xhr, done } = d.select(new File(["video"], "recording", { type: "video/quicktime" }));
  assert.equal(xhr.url, "/api/upload_file");
  xhr.finish(200, { code: 0, data: { filePath: "/uploads/recording" } });
  await done;
  assert.equal(d.run("selectedFilePath"), "/uploads/recording");
});

test("batch errors leave the dialog ready to retry, and only success starts an import", async () => {
  const d = dialog();
  const files = ["a.mp4", "b.mp4"].map(name => new File(["video"], name));
  for (const [status, body, message] of [[413, null, /大小限制/], [200, null, /响应无效/]]) {
    const { xhr, done } = d.select(...files);
    assert.equal(xhr.url, "/api/upload_and_import_files");
    assert.equal(xhr.data.get("room_id"), "bsr:import");
    assert.equal(xhr.data.getAll("files").length, 2);
    xhr.progress({ lengthComputable: true, loaded: 499, total: 1000 });
    assert.equal(d.run("uploadProgress"), 50);
    assert.equal(d.run("currentFileIndex"), 1, "file index uses the unrounded fraction");
    xhr.finish(status, body);
    await done;
    assert.match(d.alerts.pop(), message);
    assert.equal(d.run("batchImporting || importing || !showDialog"), false);
    assert.equal(d.imports, 0);
  }
  const { xhr, done } = d.select(...files);
  xhr.finish(200, { code: 0, data: {} });
  await done;
  assert.equal(d.imports, 1);
  assert.equal(d.run("showDialog"), false);
});

test("cancel aborts the transfer without disturbing the next upload", async () => {
  const d = dialog();
  const video = new File(["video"], "video.mp4");
  const first = d.select(video);
  d.run("closeDialog(); showDialog = true");
  const second = d.select(video);
  await first.done;
  assert.equal(first.xhr.aborted, true);
  assert.deepEqual(d.alerts, []);
  assert.equal(d.run("uploading"), true);
  second.xhr.onerror();
  await second.done;
  assert.match(d.alerts[0], /网络错误/);
  assert.equal(d.run("uploading"), false);
});

async function importDialog(invoke, beforeListen = () => {}) {
  const listeners = new Map();
  const { createEventClient } = await loadLibModule("events", [], {
    "@tauri-apps/api/event": { async listen(name, callback) {
      await beforeListen(name);
      listeners.set(name, callback);
      return () => listeners.delete(name);
    } },
    "@tauri-apps/api/core": { invoke: async () => {} },
    "@tauri-apps/api/webviewWindow": { getCurrentWebviewWindow: assert.fail },
    "socket.io-client": { io: assert.fail },
  });
  const { listen } = createEventClient({ tauri: true, endpoint: "" });
  const d = dialog({ listen, invoke });
  d.listeners = listeners;
  return d;
}

const single = 'selectedFilePath = "a.mp4"; videoTitle = "title"; startImport()';
const batch = 'selectedFiles = ["a.mp4", "b.mp4"]; startBatchImport()';

test("a failed finish subscription releases the progress listener", async () => {
  const d = await importDialog(assert.fail, name => {
    if (name.startsWith("progress-finished:")) throw new Error("offline");
  });
  await d.run(single);
  assert.match(d.alerts[0], /offline/);
  assert.equal(d.listeners.size, 0);
});

test("RPC rejection releases both listeners and leaves single-file input reusable", async () => {
  for (const start of [single, batch]) {
    const d = await importDialog(async () => { throw new Error("missing file"); });
    await d.run(start);
    assert.match(d.alerts[0], /missing file/);
    assert.equal(d.listeners.size, 0);
    assert.equal(d.run("importing || batchImporting"), false);
    if (start === single) assert.equal(d.run("selectedFilePath"), "a.mp4");
  }
});

test("closing during registration discards late listeners without starting the command", async () => {
  let release;
  const pending = new Promise(resolve => { release = resolve; });
  let calls = 0;
  const d = await importDialog(() => calls++, name => {
    if (name.startsWith("progress-finished:")) return pending;
  });
  const done = d.run(single);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(d.listeners.size, 1);
  d.run("closeDialog()");
  release();
  await done;
  assert.equal(d.listeners.size, 0);
  assert.equal(calls, 0);
  assert.deepEqual(d.alerts, []);
});

test("late callbacks from a closed import cannot finish a new attempt", async () => {
  const d = await importDialog(async () => {});
  await d.run(single);
  const stale = [...d.listeners.values()];
  d.run("closeDialog(); showDialog = true");
  assert.equal(d.listeners.size, 0);
  await d.run(batch);
  stale[0]({ payload: { content: "正在导入第2个" } });
  stale[1]({ payload: { success: true } });
  assert.equal(d.run("showDialog && importing && currentFileIndex === 0"), true);
  assert.equal(d.imports, 0);
  assert.equal(d.listeners.size, 2);
  d.destroy();
  assert.equal(d.listeners.size, 0);
});

test("imports started in the same millisecond listen on different progress channels", async () => {
  for (const start of [single, batch]) {
    const ids = [];
    const d = await importDialog(async (_, { eventId }) => ids.push(eventId));
    d.run("Date.now = () => 1700000000000");
    await d.run(start);
    d.run("closeDialog(); showDialog = true");
    await d.run(start);
    assert.equal(ids.length, 2);
    assert.match(ids[1], start === single ? /^import_/ : /^batch_import_/);
    assert.notEqual(ids[0], ids[1]);
    assert.equal(d.listeners.has(`progress-finished:${ids[0]}`), false);
    assert.ok(d.listeners.has(`progress-finished:${ids[1]}`));
    d.destroy();
  }
});

test("a finish event wins over a later RPC error", async () => {
  const d = await importDialog(async (_, { eventId }) => {
    d.listeners.get(`progress-finished:${eventId}`)({ payload: { success: true } });
    throw new Error("notification failed after import");
  });
  await d.run(single);
  assert.equal(d.imports, 1);
  assert.deepEqual(d.alerts, []);
  assert.equal(d.listeners.size, 0);
});

test("single and batch imports wait for the matching finish event and release listeners", async () => {
  for (const start of [single, batch]) {
    let id;
    const d = await importDialog(async (command, { eventId }) => {
      assert.equal(command, start === batch ? "batch_import_external_videos" : "import_external_video");
      id = eventId;
      d.listeners.get(`progress-update:${eventId}`)({ payload: { content: "正在导入第2个" } });
    });
    await d.run(start);
    assert.equal(d.run("currentFileIndex"), 2);
    assert.equal(d.run("importing"), true);
    assert.equal(d.imports, 0);
    d.listeners.get(`progress-finished:${id}`)({ payload: { success: true } });
    assert.equal(d.imports, 1);
    assert.equal(d.listeners.size, 0);
    assert.equal(d.run("showDialog || importing || batchImporting || !!selectedFilePath || !!videoTitle"), false);
  }
});
