import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const videoFiles = await loadLibModule("video-files");
const webUpload = await loadLibModule("web-upload", [], { "./web-endpoint": { ENDPOINT: "" } });
const source = await readFile(new URL("../../src/lib/components/ImportVideoDialog.svelte", import.meta.url), "utf8");
const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
const ast = ts.createSourceFile("dialog.ts", script, ts.ScriptTarget.Latest, true);
const code = ts.transpileModule(ast.statements.filter(node => !ts.isImportDeclaration(node))
  .map(node => node.getText(ast)).join("\n"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText;

function dialog({ listen, invoke } = {}) {
  const alerts = [];
  let request;
  let imports = 0;
  const context = vm.createContext({
    listen, invoke,
    $props: () => ({ showDialog: true, onImported: () => imports++ }),
    $state: value => value, $derived: value => value, onDestroy() {},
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
    run, alerts, get imports() { return imports; },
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

test("a failed finish subscription releases the progress listener", async () => {
  let stopped = false;
  const d = dialog({
    async listen(name) {
      if (name.startsWith("progress-finished:")) throw new Error("offline");
      return () => { stopped = true; };
    },
  });
  await assert.rejects(d.run('listenForImport("test")'), /offline/);
  assert.equal(stopped, true);
});

test("single and batch imports wait for the matching finish event and release listeners", async () => {
  for (const batch of [false, true]) {
    const listeners = new Map();
    let id;
    const d = dialog({
      async listen(name, callback) {
        listeners.set(name, callback);
        return () => listeners.delete(name);
      },
      async invoke(command, { eventId }) {
        assert.equal(command, batch ? "batch_import_external_videos" : "import_external_video");
        id = eventId;
        listeners.get(`progress-update:${eventId}`)({ payload: { content: "正在导入第2个" } });
      },
    });
    await d.run(batch ? 'selectedFiles = ["a.mp4", "b.mp4"]; startBatchImport()'
      : 'selectedFilePath = "a.mp4"; videoTitle = "title"; startImport()');
    assert.equal(d.run("currentFileIndex"), 2);
    assert.equal(d.run("importing"), true);
    assert.equal(d.imports, 0);
    listeners.get(`progress-finished:${id}`)({ payload: { success: true } });
    assert.equal(d.imports, 1);
    assert.equal(listeners.size, 0);
    assert.equal(d.run("showDialog || importing || batchImporting || !!selectedFilePath || !!videoTitle"), false);
  }
});
