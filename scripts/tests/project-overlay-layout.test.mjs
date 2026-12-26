import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { coverModelModule } from "./cover-model-fixture.mjs";

const transpile = (text) => ts.transpileModule(text, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
const plain = (value) => JSON.parse(JSON.stringify(value));

const timelineModel = new vm.SourceTextModule(transpile(await readFile(new URL("../../src/lib/project-timeline.ts", import.meta.url), "utf8")));
await timelineModel.link(() => { throw new Error("Unexpected timeline import"); });
await timelineModel.evaluate();
const { backdropEffect, frameEffect, spotlightAperture } = timelineModel.namespace;

async function fixture() {
  const transforms = [], canvases = [], motions = [];
  const context = vm.createContext({
    document: { createElement() {
      const canvas = { width: 0, height: 0, getContext: () => ({ translate() {} }), toDataURL: () => "data:image/png;base64,mock" };
      canvases.push(canvas);
      return canvas;
    } },
  });
  const model = await coverModelModule(context);
  const render = new vm.SyntheticModule(["drawElements", "drawSticker", "drawText", "loadSticker", "measure"], function() {
    this.setExport("drawElements", () => []);
    this.setExport("drawSticker", () => {});
    this.setExport("drawText", () => {});
    this.setExport("loadSticker", async () => ({}));
    this.setExport("measure", (text) => text.length * 20);
  }, { context });
  const timeline = new vm.SyntheticModule(["placeOverlays", "frameEffect", "backdropEffect", "spotlightAperture"], function() {
    this.setExport("frameEffect", frameEffect);
    this.setExport("backdropEffect", backdropEffect);
    this.setExport("spotlightAperture", spotlightAperture);
    this.setExport("placeOverlays", (timeline) => timeline.items.map((item) => ({ item })));
  }, { context });
  const motion = new vm.SyntheticModule(["drawMotion"], function() {
    this.setExport("drawMotion", (...args) => motions.push(args));
  }, { context });
  const module = new vm.SourceTextModule(transpile(await readFile(new URL("../../src/lib/components/project/overlay-render.ts", import.meta.url), "utf8")), { context });
  await module.link(name => ({
    "../../cover-elements": model, "../../project-timeline": timeline, "../cover/render": render, "./motion": motion,
  })[name]);
  await module.evaluate();
  return {
    api: module.namespace, model: model.namespace, canvases, transforms, motions,
    canvas(width, height) { return { canvas: { width, height }, clearRect() {}, setTransform: (...args) => transforms.push(args) }; },
  };
}
const sticker = (x = 960, y = 540) => ({ id: "sticker", kind: "sticker", element: { id: 1, kind: "sticker", x, y, size: 200, aspect: 1, rotation: 0, src: "test", flip: false } });

test("portrait overlay preview maps centers independently while keeping artwork square", async () => {
  const f = await fixture();
  f.api.drawOverlays(f.canvas(1080, 1920), [sticker()], () => "image");
  const [sx, , , sy, x, y] = f.transforms.at(-1);
  assert.equal(sx, sy);
  assert.equal(sx, 1080 / 1920);
  assert.equal(960 * sx + x, 540);
  assert.equal(540 * sy + y, 960);
});

test("portrait and square keep full-length template text on canvas at a uniform scale", async () => {
  const f = await fixture();
  const templates = JSON.parse(await readFile(new URL("../../src-tauri/crates/native-overlay/src/graphic-templates.json", import.meta.url), "utf8"));
  for (const [key, template] of Object.entries(templates)) {
    for (const [role, slot] of Object.entries(template)) {
      if (!slot.limit) continue;
      const style = f.model.TEXT_STYLES.find(style => style.id === slot.style);
      const element = {
        ...f.model.styleOf(style), kind: "text", content: "字".repeat(slot.limit),
        font: "", fontSize: slot.size, bold: true, x: slot.x, y: slot.y,
      };
      // Approximate full-width CJK glyphs by one em, including the real style padding.
      if (role === "card") element.card = { design: key, detail: "字".repeat(14), icon: "signal", accent: slot.accent };
      const box = f.model.elementSize(element,
        (line, font, tracking = 0) => line.length * (parseFloat(font.replace("bold ", "")) + tracking));
      for (const height of [1080, 1920]) {
        f.api.drawOverlays(f.canvas(1080, height), [{ kind: "text", element }], () => undefined);
        const [sx, , , sy, dx, dy] = f.transforms.at(-1);
        const x = slot.x * sx + dx, y = slot.y * sy + dy;
        const label = `${key}.${role} at 1080×${height}`;
        assert.equal(sx, sy, label);
        assert.equal(sx, 1080 / 1920, label);
        assert.ok(Math.min(x, 1080 - x) >= box.width * sx / 2, label);
        assert.ok(Math.min(y, height - y) >= box.height * sy / 2, label);
      }
    }
  }
});

test("wide canvas keeps overlay shape and position with height-limited scaling", async () => {
  const f = await fixture();
  f.api.drawOverlays(f.canvas(2560, 1080), [sticker(480, 270)], () => "image");
  const [sx, , , sy, x, y] = f.transforms.at(-1);
  assert.equal(sx, 1);
  assert.equal(sy, 1);
  assert.equal(480 * sx + x, 640);
  assert.equal(270 * sy + y, 270);
});

test("effects cover every canvas, leave a clear ellipse and need no sticker URL or editor image", async () => {
  const f = await fixture();
  const items = ["spotlight", "flash", "fade-to-black", "backdrop"].map(name => {
    const item = sticker(480, 270);
    item.element.src = `effect:${name}`;
    return item;
  });
  items[0].element.effect = { width: 400, height: 200, opacity: 0.6 };
  Object.assign(items[3].element, { x: 960, y: 540, size: 1920, aspect: 16 / 9, effect: { fill: "#3acEEF", opacity: 0.6 } });
  const never = () => assert.fail("no sticker lookup");
  for (const [width, height] of [[1920, 1080], [1080, 1920], [1080, 1080], [2560, 1080]]) {
    const fills = [], holes = [];
    const ctx = {
      ...f.canvas(width, height), beginPath() {}, moveTo() {},
      rect(...args) { assert.deepEqual(args, [0, 0, 1920, 1080]); },
      ellipse(...args) { holes.push(args); },
      fill(rule) { assert.equal(rule, "evenodd"); fills.push(this.fillStyle); },
    };
    for (const item of items) {
      assert.equal(f.api.drawOverlays(ctx, [item], never).length, 0);
      assert.deepEqual(f.transforms.at(-1), [width / 1920, 0, 0, height / 1080, 0, 0]);
    }
    assert.deepEqual(holes, [[480, 270, 200, 100, 0, 0, 2 * Math.PI]]);
    assert.deepEqual(fills, ["rgba(0,0,0,0.6)", "#fff", "#000", "#3acEEF99"]);
  }
  assert.equal((await f.api.renderOverlayImages({ items }, never)).length, 0);
  assert.equal(f.canvases.length, 0);
});

test("invalid backdrop values never inherit canvas paint or fall through to asset loading", async () => {
  const f = await fixture();
  const item = sticker();
  item.element.src = "effect:backdrop";
  const never = () => assert.fail("invalid backdrop");
  const ctx = { ...f.canvas(900, 1600), beginPath() {}, rect() {}, fill: never };
  for (const effect of [undefined, { fill: "#fff", opacity: 1 }, { fill: "#12345678", opacity: 1 },
    { fill: "#123456", opacity: 1, width: 20 },
    ...[-0.1, 1.1, NaN, "0"].map(opacity => ({ fill: "#123456", opacity }))]) {
    item.element.effect = effect;
    f.api.drawOverlays(ctx, [item], never);
    await assert.rejects(f.api.renderOverlayImages({ items: [item] }, never), /底色/);
  }
});

test("animated preview scales around the original center and rises in uniform units", async () => {
  const f = await fixture();
  const item = sticker();
  item.pose = { scale: 0.8, dx: -48, dy: 36, opacity: 0.5 };
  f.api.drawOverlays(f.canvas(1080, 1920), [item], () => "image");
  const [sx, , , sy, x, y] = f.transforms.at(-1);
  assert.equal(sx, sy);
  assert.equal(sx, 0.8 * 1080 / 1920);
  assert.equal(960 * sx + x, 540 - 48 * 1080 / 1920);
  assert.equal(540 * sy + y, 960 + 36 * 1080 / 1920);
});

test("motion draws in centered local coordinates and never resolves a sticker or exports a PNG", async () => {
  const f = await fixture();
  const never = () => assert.fail("motion is not an image");
  const ops = [];
  const ctx = {
    ...f.canvas(1080, 1920), save() { ops.push("save"); }, restore() { ops.push("restore"); },
    translate(...args) { ops.push(args); }, rotate(angle) { ops.push(angle); },
  };
  for (const preset of ["orbit", "flight", "prism", "counter", "group"]) {
    const item = sticker();
    const counter = preset === "counter";
    const motion = { theme: "paper", seconds: 1.3, delay: -0.2, ...(counter && { to: 42 }) };
    if (preset === "group") motion.group = { layers: [{ route: { points: [{ x: 80, y: 350 }, { x: 900, y: 200 }] } }] };
    Object.assign(item.element, { src: `motion:${preset}`, motion, rotation: 90, aspect: counter ? 4 : 1 });
    for (const elapsed of [0.55, 4, 0.1]) {
      item.elapsed = elapsed;
      assert.equal(f.api.drawOverlays(ctx, [item], never).length, 0);
      assert.deepEqual(f.transforms.at(-1), [0.1125, 0, 0, 0.1125, 540, 960]);
      assert.deepEqual(ops.splice(0), ["save", Math.PI / 2, [-500, counter ? -125 : -500], "restore"]);
      assert.deepEqual(f.motions.pop(), [ctx, preset, motion, elapsed]);
    }
    assert.equal((await f.api.renderOverlayImages({ items: [item] }, never)).length, 0);
  }
  assert.equal(f.canvases.length, 0);
});

test("group depth, total layer budget, masks and clocks are checked before drawing", async () => {
  const f = await fixture();
  const leaf = { route: { points: [{ x: 90, y: 80 }, { x: 800, y: 750 }] } };
  const wrap = layers => ({ group: { layers } });
  const valid = layers => f.model.validMotion({
    ...sticker().element, src: "motion:group", motion: { theme: "orbit", seconds: 1, delay: 0, ...wrap(layers) },
  });
  const branch = wrap([leaf, leaf, leaf]);
  assert.ok(valid([branch, branch]));
  assert.ok(valid([wrap([branch])]));
  assert.ok(!valid([branch, branch, leaf]));
  assert.ok(!valid([wrap([wrap([branch])])]));
  for (const patch of [{ x: 20 }, { size: 99 }, { start: 0.5, end: 0.5 }, { mask: "bad" }, { blur: 17 }, branch, { src: "a" }]) {
    assert.ok(!valid([{ ...leaf, ...patch }]));
  }
});

test("malformed motion references cannot fall through to images, flip or combine with other animation", async () => {
  const f = await fixture();
  const never = () => assert.fail("invalid motion must not resolve");
  const motion = { theme: "orbit", seconds: 1, delay: 0 };
  const item = sticker();
  Object.assign(item.element, { src: "motion:orbit", motion });
  const rejects = async bad => assert.rejects(f.api.renderOverlayImages({ items: [bad] }, never), /动态贴纸/);
  for (const patch of [
    { src: "motion:unknown" }, { src: "builtin:1f600" }, { motion: undefined }, { flip: true }, { aspect: 4 },
    { size: 63 }, { size: 1601 }, { motion: { ...motion, seconds: 0 } }, { motion: { ...motion, seconds: 61 } },
    { motion: { ...motion, delay: -86401 } }, { motion: { ...motion, delay: 61 } },
    { motion: { ...motion, theme: "other" } }, { motion: { ...motion, to: 1 } },
  ]) {
    const bad = { ...item, element: { ...item.element, ...patch } };
    f.api.drawOverlays(f.canvas(1920, 1080), [bad], never);
    await rejects(bad);
  }
  for (const patch of [{ animation: "pop" }, { keyframes: [{ frame: 0 }] }, { graphic_role: "sticker" }]) {
    await rejects({ ...item, ...patch });
  }
  assert.equal(f.motions.length, 0);
  assert.equal(f.canvases.length, 0);
});

test("offscreen export PNG retains its element center before final-frame clipping", async () => {
  const f = await fixture();
  const [image] = await f.api.renderOverlayImages({ items: [sticker(4.5, 1078.5)] }, async () => "image");
  const canvas = f.canvases[0];
  assert.equal(image.x + canvas.width / 2, 4.5);
  assert.equal(image.y + canvas.height / 2, 1078.5);
  assert.ok(image.x < 0);
  assert.ok(image.y + canvas.height > 1080);
});

test("oversized overlay export fails before allocating a canvas", async () => {
  const f = await fixture();
  const item = sticker();
  item.element.size = 5000;
  await assert.rejects(f.api.renderOverlayImages({ items: [item] }, async () => "image"), /4096/);
  assert.deepEqual(plain(f.canvases), []);
});

async function stageFixture() {
  const source = await readFile(new URL("../../src/lib/components/project/OverlayStage.svelte", import.meta.url), "utf8");
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1];
  const ast = ts.createSourceFile("Stage.ts", script, ts.ScriptTarget.Latest, true);
  const names = ["boxOf", "toFrame", "hitTest", "beginDrag", "handlePointerMove", "handlePointerUp", "redraw"];
  const functions = ast.statements.filter((node) => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
  const activeKey = ast.statements.filter(ts.isVariableStatement).flatMap(node => node.declarationList.declarations)
    .find(node => node.name.getText(ast) === "activeKey").initializer.arguments[0];
  const model = await coverModelModule();
  const item = sticker();
  const changes = [];
  const state = {
    ...model.namespace,
    ...timelineModel.namespace,
    unitX: 1080 / 1920, unitY: 1920 / 1080, unit: 1080 / 1920, width: 1080, height: 1920,
    surface: { getBoundingClientRect: () => ({ left: 0, top: 0 }), style: {}, setPointerCapture() {} },
    measure: (text) => text.length * 20,
    aspectOf: () => 1,
    time: 0, frameRate: 30,
    active: [{ item }],
    drag: null, onDragStart() {}, onDragEnd() {},
    onChange: (id, change) => changes.push(plain(change)),
    guides: { x: false, y: false },
  };
  const key = `function redrawKey() { return ${activeKey.getText(ast)}; }`;
  vm.runInContext(transpile([...functions.map(node => node.getText(ast)), key].join("\n")), vm.createContext(state));
  function begin(mode, clientX = 640, clientY = 960) {
    state.beginDrag({ button: 0, clientX, clientY, stopPropagation() {} }, mode, state.active[0]);
  }
  return { state, changes, begin };
}

test("the stage redraws on seeks inside motion, holds both ends and passes elapsed including a hidden head", async () => {
  const { state } = await stageFixture();
  const item = sticker();
  Object.assign(item.element, { src: "motion:flight", motion: { theme: "orbit", delay: 0.4, seconds: 1.3 } });
  const elapsed = [];
  Object.assign(state, {
    window: {}, trackCount: 1, canvases: [{ style: {}, getContext() {} }], editingId: null,
    active: [{ item, track: 0, start: 1, end: 5, skip: 0.2 }],
    drawOverlays(ctx, [drawn]) { elapsed.push(drawn.elapsed); return []; },
    redrawWhenLoaded() {}, scheduleRedraw() {},
  });
  function seek(time) {
    state.time = time;
    state.redraw();
    return state.redrawKey();
  }
  assert.equal(seek(1), seek(1.1));
  assert.equal(seek(4), seek(3));
  assert.notEqual(seek(2), seek(1.5));
  assert.equal(seek(2), seek(2.01));
  assert.deepEqual(elapsed, [0.2, 0.3, 3.2, 2.2, 1.2, 0.7, 1.2, 1.2]);
});

test("portrait hit testing follows the undistorted artwork bounds", async () => {
  const { state } = await stageFixture();
  assert.equal(state.hitTest({ clientX: 590, clientY: 960 }).item.id, "sticker");
  assert.equal(state.hitTest({ clientX: 540, clientY: 1025 }), null);
  state.artworkPoseAt = () => ({ scale: 1, dx: 0, dy: 36, opacity: 0.5 });
  assert.equal(state.hitTest({ clientX: 540, clientY: 1025 }).item.id, "sticker");
  state.artworkPoseAt = () => ({ scale: 0.8, dx: 0, dy: 0, opacity: 0.5 });
  assert.equal(state.hitTest({ clientX: 590, clientY: 960 }), null);
  state.artworkPoseAt = () => ({ scale: 1, dx: 200, dy: 0, opacity: 0.5 });
  assert.equal(state.hitTest({ clientX: 650, clientY: 960 }).item.id, "sticker");
  state.artworkPoseAt = () => ({ scale: 1, dx: 200, dy: 0, opacity: 0 });
  assert.equal(state.hitTest({ clientX: 650, clientY: 960 }), null);
});

test("portrait spotlight moves by its aperture, but transitions and backdrops never intercept a drag", async () => {
  const { state } = await stageFixture();
  const mask = sticker();
  mask.element.src = "effect:spotlight";
  mask.element.effect = { width: 400, height: 200, opacity: 0.6 };
  state.active = [{ item: mask }];
  assert.equal(state.hitTest({ clientX: 540, clientY: 1100 }).item, mask);
  assert.equal(state.hitTest({ clientX: 540, clientY: 1180 }), null);
  mask.element.src = "effect:flash";
  assert.equal(state.hitTest({ clientX: 540, clientY: 960 }), null);
  const artwork = sticker();
  Object.assign(mask.element, { src: "effect:backdrop", size: 1920, aspect: 16 / 9, effect: { fill: "#102030", opacity: 0.5 } });
  state.active = [{ item: artwork }, { item: mask }];
  assert.equal(state.hitTest({ clientX: 540, clientY: 960 }).item, artwork);
  assert.equal(state.hitTest({ clientX: 750, clientY: 960 }), null);
});

test("a timeline backdrop drag selects it, previews the bounded span and lands exactly there", async () => {
  const source = await readFile(new URL("../../src/lib/components/project/ProjectTimeline.svelte", import.meta.url), "utf8");
  const script = [...source.matchAll(/<script lang="ts"(?: module)?>([\s\S]*?)<\/script>/g)]
    .map(match => match[1]).join("\n");
  const ast = ts.createSourceFile("Timeline.ts", script, ts.ScriptTarget.Latest, true);
  const names = ["startOverlayDrag", "moveOverlayDrag", "endOverlayDrag", "overlayLabel", "artworkLabel"];
  const functions = ast.statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
  const api = timelineModel.namespace;
  const item = sticker();
  Object.assign(item, { clip_id: "clip", start: 1, duration: 15 });
  Object.assign(item.element, { src: "effect:backdrop", size: 1920, aspect: 16 / 9, effect: { fill: "#001122", opacity: 1 } });
  const timeline = { ...api.emptyTimeline(), clips: [{ id: "clip", start: 0, end: 20 }], tracks: [{ kind: "sticker", items: [item] }] };
  const state = vm.createContext({
    ...api, timeline, overlays: api.placeOverlays(timeline), drag: null, frameRate: 30, mainLength: 20,
    latestStart: 19.9, pxPerSecond: 10, EDGE_PX: 8, DRAG_THRESHOLD_PX: 3, isMotionSticker: () => false,
    trackEditGesture() {}, startSelectionDrag: () => false, trackTargetAt: () => ({ track: 0 }),
    timeAt: x => x / 10, overlaySnapTargets: () => [], snapSpan: t => t,
    onSelectOverlay: id => state.selected = id, onCommit: next => state.committed = next,
  });
  vm.runInContext(transpile(functions.map(node => node.getText(ast).replace(/^export /, "")).join("\n")), state);
  assert.equal(state.overlayLabel(item), "全屏底色");
  state.startOverlayDrag({ button: 0, clientX: 30, clientY: 5, stopPropagation() {},
    currentTarget: { getBoundingClientRect: () => ({ left: 10, width: 150 }) } }, state.overlays[0], "overlay");
  assert.equal(state.selected, item.id);
  state.moveOverlayDrag({ clientX: 190, clientY: 5 });
  assert.equal(state.drag.ghost, 5);
  state.endOverlayDrag();
  const [placed] = api.placeOverlays(state.committed);
  assert.deepEqual([placed.start, placed.end], [5, 20]);
});

test("replay selection and hit testing use the cropped video aspect on a portrait canvas", async () => {
  const { state, begin, changes } = await stageFixture();
  state.aspectOf = () => 2;
  const item = {
    kind: "video", playback_rate: 0, material_id: 9,
    crop: { left: 0.25, top: 0, right: 0.75, bottom: 1 },
    element: { x: 960, y: 540, width: 320, rotation: 0 },
  };
  state.active = [{ item }];
  assert.equal(state.boxOf(state.active[0]).height, 180);
  assert.equal(state.hitTest({ clientX: 540, clientY: 1030 }).item, item);
  assert.equal(state.hitTest({ clientX: 540, clientY: 1055 }), null);
  begin("scale");
  state.handlePointerMove({ clientX: 740, clientY: 960 });
  assert.deepEqual(changes, [{ width: 640 }]);
});

test("video drags transform both endpoints from the displayed pose throughout a push and return", async () => {
  const { state, begin } = await stageFixture();
  const source = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
  const ast = ts.createSourceFile("Editor.ts", source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
  const handlers = ast.statements.filter(node => ts.isFunctionDeclaration(node) && ["dragOverlay", "nudgeOverlay"].includes(node.name.text));
  vm.runInContext(transpile(handlers.map(node => node.getText(ast)).join("\n")), state);
  const element = { x: 1120, y: 630, width: 640, rotation: 0 };
  const motion = { from_x: 640, from_y: 270, from_width: 320, ease_in_frames: 10, ease_out_frames: 4 };
  const item = { id: "zoom", kind: "video", material_id: 1, element, motion };
  const placed = { item, start: 0, end: 1, skip: 0 };
  const before = { tracks: [{ items: [item] }] };
  Object.assign(state, {
    active: [placed],
    doc: {
      get overlayEditBefore() { return state.documentBefore; },
      set timeline(next) { state.timeline = next; },
    },
    onChange: state.dragOverlay, graphicTemplate: "live",
    changeElement: (item, changes) => ({ ...item, element: { ...item.element, ...changes } }),
  });
  state.documentBefore = before;
  function start(mode, frame) {
    state.handlePointerUp();
    state.timeline = state.documentBefore;
    state.time = frame / state.frameRate;
    const box = state.boxOf(placed);
    assert.equal(state.hitTest({ clientX: box.x, clientY: box.y }), placed);
    begin(mode, box.x + (mode === "move" ? 0 : 100), box.y);
    return box;
  }
  function move(clientX, clientY) {
    state.handlePointerMove({ clientX, clientY });
    return plain(state.findOverlay(state.timeline, item.id));
  }
  for (const frame of [0, 5, 15, 27, 29]) {
    const { x, y } = start("move", frame);
    assert.deepEqual(move(x + 18, y - 32), {
      ...item, element: { ...element, x: 1152, y: 612 }, motion: { ...motion, from_x: 672, from_y: 252 },
    });
    assert.deepEqual(move(x, y), item);
    start("scale", frame);
    assert.deepEqual(move(x + 150, y), {
      ...item, element: { ...element, width: 960 }, motion: { ...motion, from_width: 480 },
    });
    start("rotate", frame);
    assert.deepEqual(move(x, y + 100), { ...item, element: { ...element, rotation: 90 } });
  }
  start("move", 5);
  const snapped = move(536, 966);
  assert.deepEqual(plain(state.guides), { x: true, y: true });
  assert.deepEqual(plain(state.videoPlacementAt(snapped, placed, state.time, state.frameRate)),
    { x: 960, y: 540, width: 480, rotation: 0 });

  // Hitting either endpoint's limit must not distort the path or the zoom.
  const bounded = move(-500, 3000);
  assert.deepEqual([bounded.motion.from_x, bounded.element.x, bounded.motion.from_y, bounded.element.y],
    [0, 480, 720, 1080]);
  state.selectedOverlay = item;
  state.updateOverlay = update => { state.selectedOverlay = update(item); };
  state.nudgeOverlay(-500 / state.unitX, 3000 / state.unitY);
  assert.deepEqual(plain(state.selectedOverlay), bounded);
  const { x, y } = start("scale", 5);
  const small = move(x, y);
  assert.deepEqual([small.motion.from_width, small.element.width], [64, 128]);
  const large = move(x + 2000, y);
  assert.deepEqual([large.motion.from_width, large.element.width], [3840, 7680]);
});

test("portrait overlay rotation and resize follow screen geometry", async () => {
  const rotating = await stageFixture();
  rotating.begin("rotate");
  rotating.state.handlePointerMove({ clientX: 540, clientY: 1060, shiftKey: false });
  assert.equal(rotating.changes[0].rotation, 90);
  const resizing = await stageFixture();
  resizing.begin("scale");
  resizing.state.handlePointerMove({ clientX: 740, clientY: 960, shiftKey: false });
  assert.equal(resizing.changes[0].size, 400);
});

test("portrait overlay drag maps pointer displacement back to normalized positions", async () => {
  const { state, changes, begin } = await stageFixture();
  begin("move");
  state.handlePointerMove({ clientX: 740, clientY: 1060, shiftKey: false });
  assert.deepEqual(changes[0], { x: Math.round(960 + 100 / state.unitX), y: Math.round(540 + 100 / state.unitY) });
  state.handlePointerUp();
  state.artworkPoseAt = () => ({ scale: 1, dx: -30 / state.unit, dy: 20 / state.unit, opacity: 1 });
  begin("move");
  state.handlePointerMove({ clientX: 640, clientY: 943, shiftKey: false });
  assert.equal(state.guides.y, true);
  assert.equal(changes[1].y, Math.round(540 - 20 / state.unitY));
  state.handlePointerMove({ clientX: 669, clientY: 960, shiftKey: false });
  assert.equal(state.guides.x, true);
  assert.equal(changes[2].x, Math.round(960 + 30 / state.unitX));
});

test("fitting a portrait video overlay fills the portrait output canvas", async () => {
  const source = await readFile(new URL("../../src/lib/components/project/ProjectEditor.svelte", import.meta.url), "utf8");
  const ast = ts.createSourceFile("Editor.ts", source.match(/<script lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
  const fn = ast.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === "filledElement");
  const state = { outputDimensions: { width: 1080, height: 1920 }, ELEMENT_SPACE: { width: 1920, height: 1080 }, ELEMENT_MIDDLE: { x: 960, y: 540 } };
  vm.runInContext(transpile(fn.getText(ast)), vm.createContext(state));
  const element = state.filledElement(9 / 16);
  const scale = 1080 / 1920;
  assert.equal(element.width * scale, 1080);
  assert.equal(element.width / (9 / 16) * scale, 1920);
  assert.equal(element.x * scale, 540);
  assert.equal(element.y * (1920 / 1080), 960);
});
