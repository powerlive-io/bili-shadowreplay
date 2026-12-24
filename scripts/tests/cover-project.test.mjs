import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { packProject } = await loadLibModule("components/cover/project");
test("saving embeds shared sticker artwork once and reopening never fetches its old URL", async () => {
  const text = { kind: "text", id: 1, content: "AI 标题", tracking: 0.1, emphasis: { phrase: "标题", color: "#FFE14D" } };
  const sticker = { kind: "sticker", id: 2, src: "blob:old" };
  const state = { background: "original", frames: { wide: { zoom: 1 }, home: { zoom: 2 } },
    syncCovers: false, covers: { wide: [text, sticker], home: [sticker, { ...text, x: 100 }] } };
  const loads = [];
  const saved = await packProject(state, {}, async src => { loads.push(src); return "pixels"; });
  assert.deepEqual(loads, ["blob:old"]);
  assert.equal(sticker.src, "blob:old");
  const reopened = JSON.parse(JSON.stringify(saved));
  assert.deepEqual(reopened.covers.wide[0], text);
  reopened.covers.home[1].content = "改标题";
  const edited = await packProject(reopened, reopened.stickers, () => assert.fail("unexpected fetch"));
  assert.deepEqual(JSON.parse(JSON.stringify(edited)), reopened);
  assert.equal(edited.covers.wide[0].content, "AI 标题");
});

test("late video metadata does not replace a screenshot still being opened as the cover", async () => {
  const source = await readFile(new URL("../../src/lib/components/cover/CoverEditor.svelte", import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const editor = ts.createSourceFile("CoverEditor.ts", script, ts.ScriptTarget.Latest, true);
  const handlers = editor.statements.filter(node => ts.isFunctionDeclaration(node)
    && ["handleUpload", "handleVideoLoaded"].includes(node.name?.text));
  const selected = new Blob(["screenshot"], { type: "image/png" });
  const url = "blob:screenshot";
  let finish;
  const calls = [];
  const context = vm.createContext({
    backgroundChosen: false, hasBackground: false, originalCover: "", videoElement: { duration: 60 },
    URL: { createObjectURL(file) { assert.equal(file, selected); return url; },
      revokeObjectURL(src) { calls.push(["release", src]); } },
    useImage(src, kind) { calls.push([kind, src]); return new Promise(resolve => { finish = resolve; }); },
    defaultFrameTime: () => 6, seekFrame: time => calls.push(["seek", time]),
  });
  vm.runInContext(ts.transpileModule(handlers.map(node => node.getText(editor)).join("\n"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText, context);
  const pending = context.handleUpload({ currentTarget: { files: [selected] } });
  context.handleVideoLoaded();
  assert.deepEqual(calls, [["upload", url]]);
  finish();
  await pending;
  assert.deepEqual(calls, [["upload", url], ["release", url]]);
});
