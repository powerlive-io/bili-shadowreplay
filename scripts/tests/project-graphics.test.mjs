import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test, { after } from "node:test";
import vm from "node:vm";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import ts from "typescript";
import { build } from "vite";
import { loadProjectEditorDocument } from "./svelte-module-fixture.mjs";

// Exercise the bundled panel and its actual shared presets, including callout references.
const entry = "virtual:project-graphics";
const result = await build({
  configFile: false, publicDir: false, logLevel: "silent",
  resolve: { conditions: ["browser", "module", "svelte"] },
  plugins: [svelte(), {
    name: "project-graphics-fixture", enforce: "pre",
    resolveId(id) {
      if (id === entry) return `\0${id}`;
      if (id.endsWith("/invoker")) return "\0invoker";
    },
    load(id) {
      if (id === "\0invoker") return "export const invoke = null, get_static_url = null;";
      if (id === `\0${entry}`) return `
        import { mount, unmount } from "svelte";
        import Panel from "/src/lib/components/project/GraphicPanel.svelte";
        import TextEditField from "/src/lib/components/cover/TextEditField.svelte";
        import ElementToolbar from "/src/lib/components/cover/ElementToolbar.svelte";
        import { drawText } from "/src/lib/components/cover/render";
        import ShapePanel from "/src/lib/components/project/ShapePanel.svelte";
        import MotionPanel from "/src/lib/components/project/MotionPanel.svelte";
        import EffectPanel from "/src/lib/components/project/EffectPanel.svelte";
        import * as rendering from "/src/lib/components/project/overlay-render";
        import Inspector from "/src/lib/components/project/ItemInspector.svelte";
        import Keyframes from "/src/lib/components/project/ArtworkKeyframes.svelte";
        import * as graphics from "/src/lib/components/project/graphic-templates";
        import * as library from "/src/lib/components/project/graphic-library";
        import * as model from "/src/lib/cover-elements";
        import * as timeline from "/src/lib/project-timeline";
        window.api = { ...graphics, ...model, ...timeline, ...library, ...rendering, ShapePanel, MotionPanel, EffectPanel, Inspector, Keyframes, TextEditField, ElementToolbar, drawText, panel(props, view = Panel) {
          const component = mount(view, { target: document.body, props });
          return () => unmount(component);
        } };
      `;
    },
  }],
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } },
});
const { window } = new JSDOM("", { url: "https://editor.invalid", runScripts: "outside-only" });
// JSDOM has no canvas backend. Rendering tests supply their own 2D contexts.
window.HTMLCanvasElement.prototype.getContext = () => null;
after(() => window.close());
window.eval(result.output.find(file => file.type === "chunk").code);
const api = window.api;
const { applyGraphicTemplate, changeElement, findOverlay, templates } = api;
const plain = value => JSON.parse(JSON.stringify(value));

const base = (...items) => ({
  ...api.emptyTimeline(),
  clips: [{ id: "a", material_id: 1, start: 10, end: 15 }, { id: "b", material_id: 2, start: 40, end: 50 }],
  tracks: items.map(item => ({ kind: "sticker", id: `track-${item.id}`, items: [item] })),
  subtitles: [{ id: "sub", clip_id: "a", start: 10, end: 13, text: "字幕" }],
});
const text = (id, graphic_role, content = "没想到！") => ({
  id, clip_id: "a", start: 10, duration: 3, kind: "text", graphic_role,
  element: { ...api.newText([], { x: 5, y: 9 }, api.TEXT_STYLES[2], "Custom"), content, rotation: 30, align: "left", bold: false },
});
const sticker = {
  id: "emoji", clip_id: "a", start: 11, duration: 3, kind: "sticker", graphic_role: "sticker",
  element: { ...api.newSticker([], { x: 5, y: 9 }, "builtin:1f600", 1.5), rotation: -45, flip: true },
};

test("panel presents shared labels, descriptions and distinct insert / apply actions", async () => {
  const calls = [];
  const cleanup = api.panel({
    template: "story", selected: text("x", "note"),
    onSwitch: key => calls.push(key), onAdd: role => calls.push(`+${role}`), onApply: role => calls.push(role),
  });
  const buttons = [...window.document.querySelectorAll("button")];
  for (const [key, layout] of Object.entries(templates)) {
    const button = buttons.find(b => b.textContent.trim() === layout.label);
    assert.equal(button.title, layout.description);
    assert.equal(button.getAttribute("aria-pressed"), String(key === "story"));
    button.click();
  }
  assert.equal(window.document.querySelectorAll(".role-grid canvas").length, 5);
  buttons.find(b => b.title.includes("新增主标题")).click();
  buttons.find(b => b.textContent.trim() === "套用选中").click();
  await Promise.resolve();
  assert.equal(buttons.find(b => b.title.includes("设为说明")).getAttribute("aria-pressed"), "true");
  buttons.find(b => b.title.includes("设为说明")).click();
  buttons.find(b => b.textContent.trim() === "新增").click();
  await Promise.resolve();
  buttons.find(b => b.title.includes("新增信息卡")).click();
  assert.deepEqual(calls, ["live", "story", "punch", "+title", "note", "+card"]);
  await cleanup();
});

test("effect previews keep freeze availability independent of frame effects", async () => {
  for (const canFreeze of [false, true]) {
    const added = [];
    const cleanup = api.panel({
      canFreeze, canAdd: true, onFreeze: () => added.push("freeze"), onAdd: id => added.push(id),
    }, api.EffectPanel);
    const buttons = window.document.querySelectorAll("button");
    for (const button of buttons) {
      assert.ok(button.querySelector("svg"));
      button.click();
    }
    assert.deepEqual(added, [...(canFreeze ? ["freeze"] : []), "backdrop", "spotlight", "fade-to-black", "flash"]);
    await cleanup();
  }
});

test("each layout resolves the complete shared style and leaves other layers and callouts alone", () => {
  const roles = ["title", "kicker", "heading", "note"];
  const callout = { ...sticker, id: "arrow", element: { ...sticker.element, src: "builtin:callout-arrow" } };
  const free = text("old");
  const original = base(...roles.map(role => text(role, role)), sticker, callout, free);
  const before = plain(original);
  for (const [key, layout] of Object.entries(templates)) {
    const next = applyGraphicTemplate(original, key);
    assert.equal(next.graphic_template, key);
    for (const role of roles) {
      const { x, y, style, size, animation } = layout[role];
      const item = findOverlay(original, role);
      const preset = api.TEXT_STYLES.find(s => s.id === style);
      assert.deepEqual(plain(findOverlay(next, role)), plain({
        ...item, animation, element: {
          ...item.element, ...api.styleOf(preset), x, y, fontSize: size, rotation: 0, align: "center", bold: true, font: "",
        },
      }));
    }
    const { animation, ...position } = layout.sticker;
    assert.deepEqual(plain(findOverlay(next, "emoji")), plain({
      ...sticker, animation, element: { ...sticker.element, ...position, rotation: 0 },
    }));
    assert.equal(findOverlay(next, "old"), free);
    assert.equal(findOverlay(next, "arrow"), callout);
    assert.equal(next.subtitles, original.subtitles);
    const reopened = api.parseTimeline(JSON.stringify(next));
    assert.deepEqual(plain(reopened), plain(next));
  }
  assert.deepEqual(plain(original), before);
  assert.equal(applyGraphicTemplate(base(callout), "story", { id: "arrow", role: "sticker" }).graphic_template, undefined);
});

const shape = (src = "shape:rect") => ({
  ...sticker, graphic_role: undefined, element: {
    id: 1, kind: "sticker", src, x: 960, y: 540, rotation: 0,
    size: 900, aspect: 450, flip: false, shape: { fill: "#85E3FF", radius: 0 },
  },
});

test("existing motion stickers remain editable without an insertion palette", async () => {
  const changes = [];
  const source = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
  const ast = ts.createSourceFile("editor.ts", source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
  const code = ast.statements.find(node => ts.isFunctionDeclaration(node) && node.name.text === "changeAnimation").getText(ast);
  const state = vm.createContext({ ...api });
  vm.runInContext(ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, state);
  const panel = selected => api.panel({ selected, onUpdate: change => changes.push(plain(change)) }, api.MotionPanel);
  const common = { theme: "orbit", seconds: 1.3, delay: 0.4 };
  const counter = { ...common, from: 0, to: 1.3, decimals: 1, suffix: " 秒" };
  const group = { layers: [{ route: { points: [{ x: 80, y: 350 }, { x: 900, y: 200 }] } }] };
  const existing = api.MOTIONS.map(({ preset, aspect }) => ({
    ...api.newSticker([], api.ELEMENT_MIDDLE, `motion:${preset}`, aspect, 480),
    motion: preset === "group" ? { ...common, group } : preset === "counter" ? counter : common,
  }));
  for (const element of existing) {
    assert.ok(api.validMotion(element));
    assert.deepEqual(plain(api.scaledSize(element, 0.01)), { size: 64 });
    assert.deepEqual(plain(api.scaledSize(element, 10)), { size: 1600 });
    const item = { kind: "sticker", element, id: "m", clip_id: "a", start: 10, duration: 3 };
    const t = base(item);
    assert.equal(applyGraphicTemplate(t, "story", { id: item.id, role: "sticker" }), t);
    state.selectedOverlay = item;
    state.changeAnimation("pop");
    state.changeAnimation([{ frame: 1 }]);
    const copy = api.duplicateOverlay(t, "m");
    assert.deepEqual(plain(api.findOverlay(copy.timeline, copy.id).element), element);
  }
  const cleanup = panel(existing.find(element => element.src === "motion:counter"));
  assert.equal(window.document.querySelector('button[title^="添加"]'), null, "the inspector only edits the selected sticker");
  const [theme, size, seconds, delay, from, to, decimals, suffix] = window.document.querySelectorAll("select, input");
  for (const [input, value] of [[theme, "signal"], [size, "63"], [size, "1600"], [seconds, "0.1"], [delay, "-86400"],
    [from, "-99999"], [to, "100000"], [to, "99999"], [decimals, "0.5"], [decimals, "2"],
    [suffix, "12345"], [suffix, "🌙🌙🌙🌙"]]) {
    input.value = value;
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
  }
  assert.deepEqual(changes, [
    { motion: { ...counter, theme: "signal" } }, { size: 1600 }, { motion: { ...counter, seconds: 0.1 } },
    { motion: { ...counter, delay: -86400 } }, { motion: { ...counter, from: -99999 } },
    { motion: { ...counter, to: 99999 } }, { motion: { ...counter, decimals: 2 } }, { motion: { ...counter, suffix: "🌙🌙🌙🌙" } },
  ]);
  await cleanup();

  const sticker = existing.find(element => element.src === "motion:group");
  const before = plain(sticker);
  const closeGroup = panel(sticker);
  const x = window.document.querySelector('[aria-label="节点 1 X"]');
  x.value = "500";
  x.dispatchEvent(new window.Event("change", { bubbles: true }));
  const updated = changes.at(-1).motion;
  assert.equal(updated.group.layers[0].route.points[0].x, 500);
  assert.deepEqual(sticker, before);
  assert.ok(api.validMotion({ ...sticker, motion: updated }));
  await closeGroup();
});

test("motion panels can be added to any preset and removed without leaving a wire field", async () => {
  for (const { preset, aspect } of api.MOTIONS) {
    const motion = { theme: "paper", seconds: 1, delay: 0 };
    if (preset === "counter") motion.to = 42;
    if (preset === "group") motion.group = { layers: [{ route: { points: [{ x: 80, y: 350 }, { x: 900, y: 200 }] } }] };
    const element = { ...sticker.element, src: `motion:${preset}`, aspect, flip: false, motion };
    for (const panel of [null, false, "blur", ""]) {
      assert.equal(api.validMotion({ ...element, motion: { ...motion, panel } }), false);
    }
    let selected = element;
    for (const panel of ["soft", "solid", ""]) {
      const cleanup = api.panel({
        selected, onUpdate: change => { selected = { ...selected, ...change }; },
      }, api.MotionPanel);
      const control = window.document.querySelector('option[value="soft"]').parentElement;
      assert.equal(control.value, selected.motion.panel ?? "");
      control.value = panel;
      control.dispatchEvent(new window.Event("change", { bubbles: true }));
      assert.deepEqual(plain(selected.motion), panel ? { ...motion, panel } : motion);
      assert.equal(Object.hasOwn(selected.motion, "panel"), !!panel);
      await cleanup();
    }
  }
});

test("Canvas draws a rounded theme backing before the inset counter without dimming its text", t => {
  const ops = [], stack = [];
  const original = window.Path2D;
  window.Path2D = class { roundRect(...args) { this.box = args; } };
  t.after(() => { window.Path2D = original; });
  const ctx = {
    canvas: { width: 1920, height: 1080 }, globalAlpha: 0.5,
    setTransform() {}, clearRect() {}, rotate() {},
    save() { stack.push({ ...this }); },
    restore() { Object.assign(this, stack.pop()); },
    translate(...args) { ops.push(["translate", ...args]); },
    scale(...args) { ops.push(["scale", ...args]); },
    fill(path) { ops.push(["panel", this.fillStyle, this.globalAlpha, ...path.box]); },
    fillText(text) { ops.push(["text", text, this.globalAlpha]); },
    measureText: () => ({ width: 60 }),
  };
  const motion = { theme: "paper", seconds: 1, delay: 0, to: 42 };
  const element = { ...sticker.element, src: "motion:counter", motion, aspect: 4, flip: false };
  for (const panel of [undefined, "soft", "solid"]) {
    motion.panel = panel;
    api.drawOverlays(ctx, [{ kind: "sticker", element, elapsed: 1 }], () => assert.fail("image lookup"));
    assert.deepEqual(ops.splice(0), [
      ["translate", -500, -125],
      ...(panel ? [
        ["panel", "#F2EBDD", panel === "soft" ? 0.42 : 0.5, 0, 0, 1000, 250, 40],
        ["translate", 50, 12.5], ["scale", 0.9, 0.9],
      ] : []),
      ["translate", 500, 125], ["scale", 1, 1], ["text", "42", 0.5],
    ]);
    assert.equal(stack.length, 0);
  }
});

test("shape controls insert all three primitives and change individual dimensions, radius and fill", async () => {
  const added = [], changes = [];
  const item = shape();
  const close = api.panel({ onAdd: preset => added.push(preset.src) }, api.ShapePanel);
  for (const button of window.document.querySelectorAll("button")) button.click();
  await close();
  assert.deepEqual(added, ["shape:rect", "shape:ellipse", "shape:line"]);
  const cleanup = api.panel({ selected: item.element, onUpdate: change => changes.push(plain(change)) }, api.ShapePanel);
  assert.equal(window.document.querySelector("button"), null, "the inspector does not repeat the shape palette");
  const [width, height, radius] = window.document.querySelectorAll('input[type="number"]');
  assert.equal(width.value, "900");
  assert.equal(height.value, "2");
  for (const [input, value] of [[width, "1"], [width, "1600"], [height, "1200"], [radius, "42"],
    [window.document.querySelector('input[type="color"]'), "#ffbb33"]]) {
    input.value = value;
    input.dispatchEvent(new window.Event(input.type === "color" ? "input" : "change", { bubbles: true }));
  }
  assert.deepEqual(changes, [
    { size: 1600, aspect: 800 }, { size: 1200, aspect: 0.75 },
    { shape: { fill: "#85E3FF", radius: 42 } }, { shape: { fill: "#FFBB33", radius: 0 } },
  ]);
  assert.deepEqual(plain(api.scaledSize(item.element, 0.5)), { size: 450, aspect: 225 });
  const timeline = api.parseTimeline(JSON.stringify(base(item)));
  assert.equal(applyGraphicTemplate(timeline, "story", { id: item.id, role: "sticker" }), timeline);
  await cleanup();
});

test("shape preview and editor PNG use the same local paths at 1080p and portrait, with no image loads", async t => {
  const fills = [], sizes = [], transforms = [], ellipses = [], arcs = [];
  const context = canvas => ({
    canvas, clearRect() {}, save() {}, restore() {}, translate() {}, rotate() {}, beginPath() {}, closePath() {}, moveTo() {},
    arcTo(...args) { arcs.push(args); }, ellipse(...args) { ellipses.push(args); },
    fill() { fills.push(this.fillStyle); }, setTransform(...args) { transforms.push(args); },
  });
  const never = () => assert.fail("shape must not load a sticker");
  t.mock.method(window.HTMLCanvasElement.prototype, "getContext", function() { return context(this); });
  t.mock.method(window.HTMLCanvasElement.prototype, "toDataURL", function(type) {
    assert.equal(type, "image/png");
    sizes.push([this.width, this.height]);
    return "data:image/png;base64,mock";
  });
  t.mock.method(window, "Image", never);
  for (const { src } of api.SHAPES) {
    const item = shape(src);
    item.pose = { scale: 1.5, dx: 32, dy: -16 };
    for (const [width, height] of [[1920, 1080], [1080, 1920]]) {
      assert.equal(api.drawOverlays(context({ width, height }), [item], never).length, 0);
      const [sx, , , sy, x, y] = transforms.at(-1);
      const unit = width / 1920;
      assert.equal(sx, 1.5 * unit);
      assert.equal(sy, sx);
      assert.equal(x + sx * 960, width / 2 + 32 * unit);
      assert.equal(y + sy * 540, height / 2 - 16 * unit);
    }
    const [image] = await api.renderOverlayImages(base(item), never);
    assert.deepEqual(sizes.at(-1), [904, 6]);
    assert.deepEqual([image.x, image.y], [508, 537]);
  }
  assert.deepEqual(fills, Array(9).fill("#85E3FF"));
  assert.deepEqual(ellipses, Array(3).fill([0, 0, 450, 1, 0, 0, Math.PI * 2]));
  assert.equal(arcs.length, 2 * 3 * 4);
  for (const patch of [
    { src: "shape:path" }, { src: "https://example.org/s.svg" }, { shape: undefined },
    { shape: { fill: "url(https://example.org)" } }, { shape: { fill: "#FFFFFF", path: "M1 1" } },
    { size: 1601 }, { aspect: 451 },
  ]) {
    const item = shape();
    Object.assign(item.element, patch);
    assert.equal(api.drawOverlays(context({ width: 1920, height: 1080 }), [item], never).length, 0);
    await assert.rejects(api.renderOverlayImages(base(item), never), /无效的图形/);
  }
  assert.equal(fills.length, 9);
});

test("cards size to their longer line, reflow on removal and move as one editable layer", async () => {
  const live = applyGraphicTemplate(base(text("x", "card", "上线")), "live");
  const item = findOverlay(live, "x");
  const measure = (s, font) => [...s].length * parseFloat(font.replace("bold ", ""));
  const initial = api.elementSize(item.element, measure);
  const detail = changeElement(item, { card: { ...item.element.card, detail: "欢迎收听", icon: "signal" } }, "live");
  assert.equal(detail.graphic_role, "card");
  const size = api.elementSize(detail.element, measure);
  assert.ok(size.width > initial.width && size.height > initial.height);
  const changed = findOverlay(applyGraphicTemplate(base(detail), "punch"), "x");
  assert.equal(changed.element.card.icon, "signal");
  assert.equal(changed.element.card.detail, "欢迎收听");
  assert.equal(changed.element.card.accent, templates.punch.card.accent);
  assert.equal(changed.element.card.design, "punch");
  assert.match(applyGraphicTemplate(base(detail, sticker), "story"), /信息卡/);
  assert.match(applyGraphicTemplate(base(detail, text("y")), "story", { id: "y", role: "note" }), /信息卡/);
  const plainText = applyGraphicTemplate(base(detail), "live", { id: "x", role: "title" });
  assert.equal(findOverlay(plainText, "x").element.card, undefined);
  const updates = [];
  const palette = api.panel({ template: "live", selected: item });
  const inspect = item => api.panel({
    inspected: { kind: "artwork", item, start: 0, end: 3 }, name: item.element.content, onCard: c => updates.push(c),
  }, api.Inspector);
  const plainInspector = inspect(findOverlay(plainText, "x"));
  assert.equal(window.document.querySelector('[aria-label="信息卡图标"], [aria-label="信息卡说明"]'), null);
  await plainInspector();
  await palette();
  const cleanup = inspect(item);
  assert.ok(window.document.querySelector('[aria-label="信息卡图标"]'));
  window.document.querySelector('[aria-label="回放"]').click();
  assert.equal(updates[0].icon, "replay");
  assert.equal(updates[0].design, "live");
  const field = window.document.querySelector('[aria-label="信息卡说明"]');
  field.value = "原路返回";
  field.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.equal(updates[1].detail, field.value);
  field.value = " 1234567890123🌙末尾";
  field.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.equal(updates[2].detail, "1234567890123🌙");
  await cleanup();
});

test("linked legacy cards keep the original metrics until explicitly reapplied", () => {
  const old = text("x", "card", "导航");
  old.element = { ...old.element, fontSize: 60, background: "#10223A",
    card: { detail: "原路返回", icon: "signal", accent: "#98F5D6" } };
  const reopened = api.parseTimeline(JSON.stringify({ ...base(old), graphic_template: "live" }));
  const item = changeElement(findOverlay(reopened, "x"), { content: "回放" }, "live");
  const card = api.layoutCard(item.element, (s, font) => s.length * parseFloat(font.replace("bold ", "")));
  assert.equal(item.element.card.design, undefined);
  assert.equal(card.width, 60 * 0.68 * 4 + 60 * 1.65 + 60);
  assert.equal(card.height, 171);
  assert.equal(card.tracking, 0);
  assert.equal(card.plates.length, 1);
  assert.equal(card.plates[0].radius, 60 * 0.28);
  assert.equal(card.mark.size, 72);
  const rethemed = applyGraphicTemplate(reopened, "live", { id: "x", role: "card" });
  assert.equal(findOverlay(rethemed, "x").element.card.design, "live");
  assert.equal(findOverlay(reopened, "x").element.card.design, undefined);
});

test("broadcast plates, glyph tracking and detail baselines match while editing and drawing", async (t) => {
  const measure = (s, font, tracking = 0) => s.length * (parseFloat(font.replace("bold ", "")) + tracking);
  t.mock.method(window.HTMLCanvasElement.prototype, "getContext", () => ({
    measureText(s) { return { width: measure(s, this.font, parseFloat(this.letterSpacing)) }; },
  }));
  t.after(() => { delete window.Path2D; });
  window.Path2D = class { constructor(d) { this.d = d; } };
  const sample = text("x", "card", "导航上线");
  sample.element.card = { icon: "signal", detail: "欢迎收听" };
  for (const template of ["live", "story", "punch"]) {
    const next = applyGraphicTemplate(base(sample), template);
    const item = findOverlay(api.parseTimeline(JSON.stringify(next)), "x");
    const el = item.element;
    assert.equal(el.card.design, template);
    const card = api.layoutCard(el, measure);
    assert.ok(card.tracking > 0);
    assert.equal(card.plates.length, template === "story" ? 3 : 2);
    assert.equal(card.detailFill, template === "punch" ? el.background : el.card.accent);
    assert.ok(card.mark.x + card.mark.size < card.x);
    assert.ok(card.detailTop + card.detailHeight <= card.height);
    const fills = [], rows = [];
    api.drawText({
      save() {}, restore() {}, translate() {}, rotate() {}, scale() {}, beginPath() {}, closePath() {}, moveTo() {}, arcTo() {},
      fill(path) { fills.push([this.fillStyle, path?.d]); },
      fillText(s, x, y) { rows.push([s, x, y, this.fillStyle, parseFloat(this.letterSpacing)]); },
    }, el);
    assert.deepEqual(fills, [...Array.from(card.plates, p => [p.fill, undefined]), [card.mark.fill, card.mark.path]]);
    assert.deepEqual(rows, [
      [el.content, card.x, card.top + card.title.lineHeight / 2, el.fill, card.tracking],
      [el.card.detail, card.x, card.detailTop + card.detailHeight / 2, card.detailFill, 0],
    ]);
    const cleanup = api.panel({ text: el, unit: 0.5, left: 100, top: 100, onInput() {}, onDone() {} }, api.TextEditField);
    const field = window.document.querySelector('[role="textbox"]');
    const container = field.parentElement;
    assert.equal(parseFloat(field.style.left), card.x / 2);
    assert.equal(parseFloat(field.style.letterSpacing), card.tracking / 2);
    assert.equal(parseFloat(container.querySelector("span").style.top), card.detailTop / 2);
    assert.deepEqual([...container.querySelectorAll("rect")].map(r => r.getAttribute("fill")), [...card.plates].map(p => p.fill));
    assert.equal(container.querySelector("path").getAttribute("fill"), card.mark.fill);
    await cleanup();
    const detached = changeElement(item, { background: null }, template);
    assert.equal(detached.graphic_role, undefined);
    assert.equal(detached.element.card.design, template);
    const clear = api.layoutCard(detached.element, measure);
    assert.equal(clear.plates.length, 0);
    assert.equal(clear.detailFill, el.fill);
  }
});

test("plain typography survives reopening and copy edits, but not stale copy or reapplying templates", () => {
  const style = { tracking: 0.125, emphasis: { phrase: "重点", color: "#ff4500" } };
  const item = changeElement(text("x", "title", "重点来了"), style, "live");
  assert.equal(item.graphic_role, undefined);
  const reopened = api.parseTimeline(JSON.stringify(base(item)));
  const saved = findOverlay(reopened, "x");
  assert.deepEqual(plain(saved.element), plain(item.element));
  assert.equal(changeElement(saved, { content: "新重点" }, "live").element.emphasis.phrase, "重点");
  for (const content of ["新文案", "新\n重点"]) {
    const edited = changeElement(saved, { content }, "live");
    assert.equal(edited.element.emphasis, undefined);
    assert.equal(edited.element.tracking, style.tracking);
  }
  for (const role of ["title", "card"]) {
    const applied = applyGraphicTemplate(reopened, "punch", { id: "x", role });
    const layer = findOverlay(applied, "x");
    assert.equal(layer.element.emphasis, undefined);
    assert.equal(layer.element.tracking, undefined);
    assert.equal(!!layer.element.card, role === "card");
  }
  assert.deepEqual(plain(saved.element.emphasis), style.emphasis);
});

test("Canvas, outline and plaintext editor share spacing and the first exact color range", async t => {
  t.mock.method(window.HTMLCanvasElement.prototype, "getContext", () => ({
    measureText(s) { return { width: s.length * (parseFloat(this.font.replace("bold ", "")) + parseFloat(this.letterSpacing)) }; },
  }));
  const el = { ...text("x").element, content: "甲乙乙", fontSize: 100, tracking: 0.1,
    fill: "#FFFFFF", stroke: "#000000", background: null, shadow: false,
    emphasis: { phrase: "乙", color: "#FF3300" } };
  for (const align of ["left", "center", "right"]) {
    const calls = [];
    api.drawText({
      save() {}, restore() {}, translate() {}, rotate() {},
      strokeText(s, x) { calls.push([s, this.strokeStyle, this.letterSpacing, this.textAlign]); },
      fillText(s, x) { calls.push([s, this.fillStyle, this.letterSpacing, x]); },
    }, { ...el, align });
    assert.deepEqual(calls, [
      ["甲乙乙", el.stroke, "10px", align],
      ["甲", el.fill, "10px", -165], ["乙", "#FF3300", "10px", -55], ["乙", el.fill, "10px", 55],
    ]);
  }
  const css = window.CSS;
  const highlights = new Map();
  window.CSS = { ...css, highlights };
  window.Highlight = Set;
  t.after(() => { window.CSS = css; delete window.Highlight; });
  const cleanup = api.panel({ text: el, unit: 0.5, left: 100, top: 100, onInput() {}, onDone() {} }, api.TextEditField);
  await Promise.resolve(); // Let onMount install the plaintext and its highlight.
  const field = window.document.querySelector('[role="textbox"]');
  assert.equal(field.style.letterSpacing, "5px");
  assert.equal(field.style.getPropertyValue("--emphasis-color"), "#FF3300");
  assert.equal(field.childNodes.length, 1);
  const firstRange = () => [...highlights.get("cover-emphasis")][0];
  assert.equal(firstRange().startOffset, 1);
  assert.equal(firstRange().toString(), "乙");
  field.textContent = field.innerText = "乙甲乙";
  field.dispatchEvent(new window.Event("input", { bubbles: true }));
  assert.equal(firstRange().startOffset, 0);
  await cleanup();
  assert.equal(highlights.size, 0);
});

test("shared toolbar edits tracking and emphasis without exposing them on cards", async () => {
  const el = { ...text("x").element, content: "甲乙乙", emphasis: { phrase: "甲", color: "#FF3300" } };
  const edits = [];
  const props = { text: el, onFont() {}, onUpdate: change => edits.push(change) };
  const cleanup = api.panel(props, api.ElementToolbar);
  const query = selector => window.document.querySelector(selector);
  const button = '[title="字距和局部着色"]';
  query(button).click();
  await Promise.resolve();
  const input = (label, value) => {
    const field = query(`[aria-label="${label}"]`);
    field.value = value;
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  };
  input("字距", "0.25");
  input("强调文字", "未匹配");
  assert.deepEqual(plain(edits), [{ tracking: 0.25 }]);
  input("强调文字", "乙");
  input("强调颜色", "#11aabb");
  assert.deepEqual(plain(edits.at(-1)), { emphasis: { phrase: "乙", color: "#11AABB" } });
  input("强调文字", "");
  assert.equal(edits.at(-1).emphasis, undefined);
  await cleanup();
  const removeCard = api.panel({ ...props, text: { ...el, card: {} } }, api.ElementToolbar);
  assert.equal(query(button), null);
  await removeCard();
});

test("a normal PiP can be held or slowed without modifying the underlying source", async () => {
  const item = { id: "v", kind: "video", source_start: 7, duration: 2, volume: 1,
    element: { x: 960, y: 540, width: 800, rotation: 0 } };
  const operations = [];
  const inspected = { kind: "overlay", item, start: 1, end: 3, frameRate: 30, mainLength: 5, sourceDuration: 10 };
  const cleanup = api.panel({
    inspected, name: "回放素材", onOverlay: apply => operations.push(apply(item)), onSettle() {},
  }, api.Inspector);
  const buttons = [...window.document.querySelectorAll("button")];
  for (const label of ["入点定格", "半速回放"]) buttons.find(b => b.textContent.trim() === label).click();
  assert.deepEqual(plain(operations), [0, 0.5].map(playback_rate => ({ ...item, playback_rate, volume: 0 })));
  assert.equal(item.volume, 1);
  await cleanup();
});

test("the keyframe editor inserts the evaluated pose at the playhead", async () => {
  const keys = [{ frame: 0, dx: -120, opacity: 0 }, { frame: 24 }];
  let changed;
  const cleanup = api.panel({
    keys, placed: { item: { duration: 2 }, start: 3, end: 5, skip: 0 },
    fps: 30, time: 3.4, onChange: value => changed = value, onSeek() {},
  }, api.Keyframes);
  [...window.document.querySelectorAll("button")].find(b => b.textContent === "在播放头添加").click();
  assert.deepEqual(plain(changed[1]), { frame: 12, dx: -60, dy: 0, opacity: 0.5, scale: 1 });
  assert.equal(keys.length, 2);
  await cleanup();
});

test("the keyframe editor splits easing and resets its phase on an explicit interpolation change", async () => {
  const keys = [{ frame: 0, easing: "ease" }, { frame: 20, dx: 100 }];
  let changed;
  const mount = keys => api.panel({
    keys, placed: { item: { duration: 1 }, start: 0, end: 1, skip: 0 },
    fps: 30, time: 5 / 30, onChange: value => changed = value, onSeek() {},
  }, api.Keyframes);
  const close = mount(keys);
  [...window.document.querySelectorAll("button")].find(b => b.textContent === "在播放头添加").click();
  assert.deepEqual(plain(changed.map(k => k.ease_range)), [[0, 0.25], [0.25, 1], null]);
  assert.equal(api.keyframePose(changed, 10).dx, 50);
  await close();
  const cleanup = mount(changed);
  const easing = window.document.querySelector('select[aria-label="到下一帧的插值"]');
  easing.value = "linear";
  easing.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.equal(changed[0].ease_range, undefined);
  assert.deepEqual(plain(changed[1].ease_range), [0.25, 1]);
  await cleanup();
});

test("saved typography reuses tracking without storing the source phrase", () => {
  const item = text("x", undefined, "不存文案");
  item.element.tracking = 0.18;
  item.element.emphasis = { phrase: "文案", color: "#FF3300" };
  const entry = api.savedGraphic("标题样式", item);
  assert.equal(api.storeGraphics([entry]), true);
  const [saved] = api.loadGraphics();
  assert.equal(saved.layout.tracking, 0.18);
  assert.doesNotMatch(JSON.stringify(saved), /文案|emphasis/);
  for (const invalid of [{ tracking: -0.1 }, { tracking: 0.26 }, { emphasis: item.element.emphasis }]) {
    assert.equal(api.storeGraphics([{ ...entry, layout: { ...entry.layout, ...invalid } }]), false);
  }
  assert.equal(api.storeGraphics([]), true);
});

test("local layout library reuses a card across projects without source text, ids, timing or motion tracks", () => {
  const item = findOverlay(applyGraphicTemplate(base(text("private-id", "card", "私有标题")), "live"), "private-id");
  item.element.card.detail = "不可保存";
  item.keyframes = [{ frame: 12 }];
  const entry = api.savedGraphic("直播栏目", item);
  assert.equal(entry.layout.card.design, "live");
  assert.equal(api.storeGraphics([entry]), true);
  assert.doesNotMatch(JSON.stringify(entry), /私有标题|不可保存|private-id|keyframes|clip_id|duration/);
  assert.deepEqual(plain(api.loadGraphics()), [plain(entry)]);
  const legacy = plain(entry);
  delete legacy.layout.card.design;
  assert.equal(api.storeGraphics([legacy]), true);
  assert.deepEqual(plain(api.loadGraphics()), [legacy]);
  for (const invalid of ["legacy", "other", "constructor", ["live"]]) {
    legacy.layout.card.design = invalid;
    assert.equal(api.storeGraphics([legacy]), false);
  }
  assert.equal(api.storeGraphics([{ ...entry, layout: { ...entry.layout, x: -1 } }]), false);
  assert.equal(api.storeGraphics([]), true);
});

test("single-line limits count code points, never truncate, and reject a partial switch", () => {
  const exact = "🎉".repeat(templates.live.title.limit);
  const target = { id: "x", role: "title" };
  const linked = applyGraphicTemplate(base(text("x", undefined, exact)), "live", target);
  const item = findOverlay(linked, "x");
  assert.equal(item.element.content, exact);
  assert.equal(item.graphic_role, "title");
  for (const content of [exact + "字", "一\n二", "一\r二"]) {
    const invalid = base(text("y", "note"), text("x", "title", content));
    assert.match(applyGraphicTemplate(invalid, "live"), /主标题.*单行/);
    assert.match(applyGraphicTemplate(invalid, "live", target), /主标题.*单行/);
    const edited = changeElement(item, { content }, "live");
    assert.equal(edited.graphic_role, undefined);
    assert.equal(edited.element.content, content);
  }
});

test("different tracks and source clips compete for the same role only during visible overlap", () => {
  const first = { ...text("x", "heading"), start: 14 };
  const later = { ...text("y"), clip_id: "b", start: 41 };
  const target = { id: "y", role: "heading" };
  assert.match(applyGraphicTemplate(base(first, later), "live", target), /同一时间/);
  assert.match(applyGraphicTemplate(base(first, { ...later, graphic_role: "heading" }), "live"), /同一时间/);
  assert.match(applyGraphicTemplate(base(sticker, { ...sticker, id: "two" }), "live"), /装饰贴纸/);
  const adjacent = applyGraphicTemplate(base(first, { ...later, start: 42 }), "live", target);
  assert.equal(findOverlay(adjacent, "y").graphic_role, "heading");
  assert.equal(findOverlay(adjacent, "x"), first);
});

test("only manual artwork changes or duplication unlink a layer, not copy edits or timing", () => {
  const linked = applyGraphicTemplate(base(text("x", "title"), sticker), "live");
  const item = findOverlay(linked, "x");
  for (const change of [{ x: 10 }, { rotation: 5 }, { font: "Other" }, { bold: false }, { fill: "#333333" }, { fontSize: 9 }]) {
    assert.equal(changeElement(item, change, "live").graphic_role, undefined);
  }
  assert.equal(changeElement(findOverlay(linked, "emoji"), { size: 99 }, "live").graphic_role, undefined);
  assert.equal(changeElement(findOverlay(linked, "emoji"), { flip: false }, "live").graphic_role, "sticker");
  assert.equal(changeElement(item, { content: "改文案" }, "live").graphic_role, "title");
  assert.equal(changeElement(item, { x: item.element.x }, "live").graphic_role, "title");
  const moved = api.moveOverlay(linked, "x", 6, { track: 0 });
  assert.equal(findOverlay(api.trimOverlay(moved, "x", "end", 7), "x").graphic_role, "title");
  const copy = api.duplicateOverlay(linked, "x");
  assert.equal(findOverlay(copy.timeline, copy.id).graphic_role, undefined);
  assert.equal(findOverlay(copy.timeline, "x"), item);
});

test("template-only changes are structural, and saved edits keep a newer local layout", () => {
  const old = api.parseTimeline(JSON.stringify(base()));
  assert.equal(old.graphic_template, undefined);
  const saved = applyGraphicTemplate(old, "story");
  assert.equal(api.mergeRemoteTimeline(old, old, saved), saved);
  const local = applyGraphicTemplate(old, "punch");
  assert.throws(() => api.mergeRemoteTimeline(local, old, saved), /时间轴/);
  assert.equal(api.mergeSavedEdits(local, saved, { ...saved, danmu: true }).graphic_template, "punch");
});

test("the editor commits a whole switch once, blocks a colliding insert, and unlinks manual animation", async () => {
  const source = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const parsed = ts.createSourceFile("editor.ts", script, ts.ScriptTarget.Latest, true);
  const names = [
    "applyLayout", "changeAnimation", "addText", "overlayStart",
    "startEditing", "finishEditing", "withEditedText", "typeOverlayText", "dragOverlay", "insertOverlay", "addEffect",
    "adjustBackdrop", "updateOverlay",
  ];
  const code = parsed.statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text))
    .map(node => node.getText(parsed)).join("\n");
  const alerts = [];
  const original = applyGraphicTemplate(base(text("x", "heading"), sticker), "story");
  const { ProjectDocument, sameTimeline, control } = await loadProjectEditorDocument();
  control.set_title = async () => {};
  const state = vm.createContext({
    ...api, sameTimeline, OVERLAY_DURATION: 3, frameRate: 30, time: 0, mainLength: 15,
    get selectedOverlayId() { return this.selected; },
    set selectedOverlayId(value) { this.selected = value; },
    selected: "x",
    get graphicTemplate() { return doc.timeline.graphic_template; },
    get selectedOverlay() { return findOverlay(doc.timeline, this.selected); },
    editingOverlayId: null, stage: null, player: null, editContent: "", editRole: undefined,
    editSelectAll: false, selectOverlay: id => state.selected = id,
    canAddOverlay: () => true, elementsAt: () => [],
    alert: message => alerts.push(message),
    loadMaterialData() {},
  });
  const doc = new ProjectDocument({
    getProjectId: () => 1,
    isPreview: () => true,
    confirm: async () => true,
    alert: (message) => alerts.push(message),
    getFrameRate: () => 30,
    requestFrameRate: () => {},
    loadMaterialData() {},
    hasTextDraft: () => false,
    onRemoteReplaced() {},
    finishOverlayEditing: () => state.finishEditing(),
    getResolutionSaving: () => null,
  });
  doc.timeline = original;
  doc.syncedTimeline = JSON.stringify(original);
  doc.title = doc.titleBase = doc.latestTitle = "Clip";
  Object.defineProperties(state, {
    doc: { value: doc, writable: true, configurable: true },
    timeline: {
      get() { return doc.timeline; },
      set(next) { doc.timeline = next; },
    },
    undoStack: { get() { return doc.undoStack; } },
    overlayEditBefore: {
      get() { return doc.overlayEditBefore; },
      set(next) { doc.overlayEditBefore = next; },
    },
  });
  const bindDoc = (name) => doc[name].bind(doc);
  Object.assign(state, {
    commit: bindDoc("commit"),
    undo: bindDoc("undo"),
    editInRun: bindDoc("editInRun"),
    settleOverlayEdit: bindDoc("settleOverlayEdit"),
    scheduleSave: bindDoc("scheduleSave"),
  });
  vm.runInContext(ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, state);
  state.applyLayout("punch");
  assert.equal(state.undoStack.length, 1);
  assert.equal(state.selectedOverlay.element.x, templates.punch.heading.x);
  assert.equal(findOverlay(state.timeline, "emoji").element.x, templates.punch.sticker.x);
  state.undo();
  assert.deepEqual(plain(state.timeline), plain(original));
  state.addText(api.TEXT_STYLES[0], "", "heading");
  assert.match(alerts[0], /同一时间/);
  assert.equal(state.undoStack.length, 0);
  state.addText(api.TEXT_STYLES[0], "", "title");
  state.typeOverlayText("pinyin".repeat(templates.story.title.limit));
  assert.equal(state.selectedOverlay.graphic_role, undefined);
  state.typeOverlayText("拼音");
  state.finishEditing();
  assert.equal(state.selectedOverlay.graphic_role, "title");
  assert.equal(state.undoStack.length, 1);
  state.undo();
  assert.deepEqual(plain(state.timeline), plain(original));
  state.selectedOverlayId = "x";
  state.overlayEditBefore = state.timeline;
  state.dragOverlay("x", { x: 10 });
  assert.equal(state.selectedOverlay.graphic_role, undefined);
  state.dragOverlay("x", { x: templates.story.heading.x });
  assert.equal(state.selectedOverlay.graphic_role, "heading");
  state.overlayEditBefore = null;
  state.changeAnimation("slide");
  assert.equal(state.selectedOverlay.graphic_role, undefined);
  assert.equal(state.selectedOverlay.animation, undefined);
  assert.equal(state.selectedOverlay.keyframes.length, 2);
  state.changeAnimation("rise");
  assert.equal(state.selectedOverlay.keyframes, undefined);
  assert.equal(state.selectedOverlay.animation, "rise");
  state.undo();
  assert.equal(state.selectedOverlay.keyframes.length, 2);
  state.changeAnimation("none");
  assert.equal(state.selectedOverlay.keyframes, undefined);
  assert.equal(state.selectedOverlay.graphic_role, undefined);
  state.applyLayout("live");
  assert.equal(state.selectedOverlay.element.x, templates.story.heading.x);
  assert.equal(state.selectedOverlay.animation, undefined);
  state.outputDimensions = { width: 1080, height: 1920 };
  state.time = 5;
  state.addEffect("spotlight");
  assert.equal(state.selectedOverlay.element.effect.height, 95);
  state.addEffect("fade-to-black");
  const fade = api.placeOverlays(state.timeline).find(p => p.item.id === state.selectedOverlayId);
  assert.equal(api.frameEffect(fade.item), "fade-to-black");
  assert.equal(api.artworkPoseAt(fade, 5, 30).opacity, 1);
  state.addEffect("backdrop");
  const backing = state.selectedOverlay;
  assert.deepEqual(plain(backing.element), {
    kind: "sticker", id: 1, src: "effect:backdrop", x: 960, y: 540, rotation: 0, flip: false,
    aspect: 16 / 9, size: 1920, effect: { fill: "#000000", opacity: 0.6 },
  });
  state.adjustBackdrop({ fill: "#223344" });
  state.adjustBackdrop({ opacity: 0 });
  assert.deepEqual(plain(state.selectedOverlay.element.effect), { fill: "#223344", opacity: 0 });
  assert.equal(backing.element.effect.opacity, 0.6);
  state.adjustBackdrop({ opacity: 1 });
  assert.equal(api.backdropEffect(state.selectedOverlay).opacity, 1);
  state.changeAnimation("pop");
  assert.equal(state.selectedOverlay.animation, undefined);
});
