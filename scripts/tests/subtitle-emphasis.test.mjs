import assert from "node:assert/strict";
import test, { after } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Exercise the actual form and the editor's timeline -> ASS path, in memory.
const entry = "virtual:subtitle-emphasis";
const result = await build({
  configFile: false, publicDir: false, logLevel: "silent",
  resolve: { conditions: ["browser", "module", "svelte"] },
  plugins: [svelte(), {
    name: "subtitle-emphasis-fixture",
    resolveId: id => id === entry ? `\0${id}` : null,
    load: id => id !== `\0${entry}` ? null : `
      import { mount, unmount, tick } from "svelte";
      import Editor from "/src/lib/components/project/SubtitleEmphasisEditor.svelte";
      import * as timeline from "/src/lib/project-timeline";
      import { buildSubtitleAss, DEFAULT_SUBTITLE_STYLE } from "/src/lib/subtitle-ass";
      window.api = { ...timeline, tick,
        render: project => buildSubtitleAss(timeline.projectCues(project, 30), DEFAULT_SUBTITLE_STYLE),
        open(props) {
          const editor = mount(Editor, { target: document.body, props });
          return () => unmount(editor);
        }
      };
    `,
  }],
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } },
});
const { window } = new JSDOM("", { runScripts: "outside-only" });
after(() => window.close());
window.HTMLDialogElement.prototype.showModal = function () { this.open = true; };
window.eval(result.output.find(file => file.type === "chunk").code);
const api = window.api;
const plain = value => JSON.parse(JSON.stringify(value));
const project = (text, emphasis) => ({
  ...api.emptyTimeline(),
  clips: [{ id: "a", material_id: 1, start: 0, end: 4 }],
  subtitles: [{ id: "s", clip_id: "a", start: 1, end: 3, text, emphasis }],
});
const highlight = { phrase: "精彩", color: "#FFD54F" };

test("emphasis is editable metadata, independent across a split and merged like a text edit", () => {
  const base = project("太精彩了");
  base.subtitles[0].local_asr = "unscored";
  const edited = api.updateSubtitleEmphasis(base, "s", highlight);
  assert.equal(base.subtitles[0].emphasis, undefined);
  const saved = api.parseTimeline(JSON.stringify(edited));
  assert.deepEqual(plain(saved.subtitles[0].emphasis), highlight);
  assert.equal(saved.subtitles[0].local_asr, "unscored");
  assert.deepEqual(plain(api.mergeSavedEdits(base, base, saved)), plain(saved));
  const recolored = api.updateSubtitleEmphasis(base, "s", { ...highlight, color: "#000000" });
  assert.throws(() => api.mergeSavedEdits(recolored, base, saved), /字幕/);
  const split = api.splitClip(saved, 2, 30).timeline;
  const changed = api.updateSubtitleText(split, "s", "精彩！");
  assert.deepEqual(plain(changed.subtitles.map(c => c.emphasis)), [highlight, highlight]);
  const left = api.updateSubtitleText(changed, "s", "太");
  assert.equal("emphasis" in left.subtitles[0], false);
  assert.equal(api.render(left).match(/\\c&H4FD5FF&/g).length, 1);
  const cleared = api.updateSubtitleEmphasis(left, left.subtitles[1].id, null);
  assert.deepEqual(plain(api.projectCues(cleared, 30).map(c => c.text)), ["太", "太精彩了"]);
  assert.doesNotMatch(api.render(cleared), /\\c/);
});

test("only the first literal match is colored for the original sentence duration", () => {
  const phrase = "逆转{\\pos(1,2)}";
  const text = `🎉${phrase}，${phrase}\n下一行`;
  const source = project(text, { phrase, color: "#Ffc123" });
  const ass = api.render(source);
  const events = ass.split("\n").filter(line => line.startsWith("Dialogue:"));
  assert.equal(events.length, 1);
  assert.ok(events[0].endsWith("🎉{\\c&H23C1FF&}逆转\\{\\\u2060pos(1,2)\\}{\\c}，逆转\\{\\\u2060pos(1,2)\\}\\N下一行"));
  assert.equal(api.projectCues(source, 30)[0].text, text);
  assert.equal(ass.replace("{\\c&H23C1FF&}", "").replace("{\\c}", ""), api.render(project(text)));
  const nested = project("<font color=red>red red</font> red", { phrase: "red", color: "#123456" });
  assert.ok(api.render(nested).endsWith("{\\c&H0000FF&}{\\c&H563412&}red{\\c&H0000FF&} red{\\c} red\n"));
});

test("invalid, stale and tag-only emphasis cannot alter the rendered document", () => {
  const text = "<font color=red>精彩 X\nY</font>";
  for (const invalid of [
    { ...highlight, phrase: "red" }, { ...highlight, phrase: "x" }, { ...highlight, phrase: " " },
    { ...highlight, phrase: "X\nY" }, { ...highlight, phrase: "Y</font>" },
    { ...highlight, color: "#123456}\nDialogue: 0," }, { ...highlight, color: "#fff" },
    { ...highlight, color: "&H001122" }, { ...highlight, phrase: 1 },
  ]) {
    const base = project(text);
    assert.equal(api.updateSubtitleEmphasis(base, "s", invalid), base);
    const stale = project(text, invalid);
    assert.equal(api.parseTimeline(JSON.stringify(stale)).subtitles[0].emphasis, undefined);
    assert.equal(api.render(stale), api.render(base));
  }
});

test("editor previews escaped text and allows changing or clearing an exact phrase", async () => {
  const cue = project("<img src=x> 太精彩了", highlight).subtitles[0];
  const changes = [];
  const close = api.open({ cue, onSave: value => changes.push(value), onClose() {} });
  const dialog = window.document.querySelector("dialog");
  assert.equal(dialog.querySelector("img"), null);
  assert.equal(dialog.querySelector("p span").textContent, "精彩");
  const submit = dialog.querySelector("button[type=submit]");
  const input = async (selector, value) => {
    const field = dialog.querySelector(selector);
    field.value = value;
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
    await api.tick();
  };
  await input("input", "不在原文");
  assert.equal(submit.disabled, true);
  await input("input", "太精彩");
  await input("input[type=color]", "#112233");
  assert.equal(dialog.querySelector("p span").textContent, "太精彩");
  submit.click();
  assert.deepEqual(plain(changes), [{ phrase: "太精彩", color: "#112233" }]);
  [...dialog.querySelectorAll("button")].find(b => b.textContent === "清除高亮").click();
  assert.equal(changes[1], null);
  await close();
});
