import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { coverModelModule } from "./cover-model-fixture.mjs";
import { loadLibModule } from "./ts-module-fixture.mjs";

async function fixture() {
  const images = [];
  class Image {
    set src(url) {
      this.url = url;
      this.corsAtRequest = this.crossOrigin;
      images.push(this);
    }
  }
  const context = vm.createContext({ Image, URL, location: new URL("https://app.test/editor") });
  const model = await coverModelModule(context);
  const source = await readFile(new URL("../../src/lib/components/cover/render.ts", import.meta.url), "utf8");
  const module = new vm.SourceTextModule(ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText, { context });
  await module.link(name => {
    if (name === "../../cover-elements") return model;
    assert.equal(name, "./stickers.json");
    return new vm.SyntheticModule(["default"], function () { this.setExport("default", { groups: [] }); }, { context });
  });
  await module.evaluate();
  return { images, ...module.namespace };
}

test("callout picker entries resolve from saved sticker references to bundled, square SVGs", async () => {
  const presets = JSON.parse(await readFile(new URL("../../src/lib/components/cover/callouts.json", import.meta.url), "utf8"));
  const { CALLOUTS, calloutName, stickerRefUrl } = await loadLibModule("components/cover/custom-stickers", [], {
    "../../invoker": { get_static_url: assert.fail, invoke: assert.fail },
    "./callouts.json": { default: presets },
    "./render": { stickerUrl: id => `stickers/${id}.svg` },
  });
  assert.deepEqual([...CALLOUTS].map(c => c.id),
    ["callout-corners", "callout-circle", "callout-arrow", "callout-viewfinder", "callout-pointer"]);
  for (const { id, ref, name } of CALLOUTS) {
    assert.equal(ref, `builtin:${id}`);
    assert.equal(calloutName(ref), name);
    const path = await stickerRefUrl(ref);
    const svg = await readFile(new URL(`../../public/${path}`, import.meta.url), "utf8");
    assert.match(svg, /<svg [^>]*width="512" height="512"/);
    assert.doesNotMatch(svg, /<(?:image|script|foreignObject)\b|href=|url\(/i);
  }
  assert.equal(calloutName("builtin:1f600"), undefined);
  assert.equal(calloutName("custom:callout-arrow"), undefined);
});

test("backgrounds and stickers set CORS before requesting remote images, but only stickers are shared", async () => {
  const { images, loadCanvasImage, loadSticker } = await fixture();
  const remote = "https://cdn.test/picture.png";
  const requests = [
    loadCanvasImage(remote, "background"), loadCanvasImage(remote, "background"),
    loadSticker(remote), loadSticker("/stickers/local.svg"),
  ];
  assert.equal(loadSticker(remote), requests[2]);
  assert.deepEqual(images.map(image => image.url), [remote, remote, remote, "/stickers/local.svg"]);
  assert.deepEqual(images.map(image => image.corsAtRequest), ["anonymous", "anonymous", "anonymous", undefined]);
  for (const image of images) image.onload();
  assert.deepEqual(await Promise.all(requests), images);
});

test("sticker insertion keeps valid proportions and falls back to a square for missing dimensions", async () => {
  const { images, loadStickerAspect } = await fixture();
  for (const [naturalWidth, naturalHeight, expected] of [
    [640, 320, 2], [320, 640, 0.5], [0, 0, 1], [0, 320, 1], [640, 0, 1],
  ]) {
    const pending = loadStickerAspect(`/${naturalWidth}x${naturalHeight}.svg`);
    const image = images.at(-1);
    Object.assign(image, { naturalWidth, naturalHeight });
    image.onload();
    assert.equal(await pending, expected);
  }
});

test("forgotten sticker loads cannot draw stale artwork or evict a replacement", async () => {
  const { images, loadSticker, forgetSticker, drawElements } = await fixture();
  const src = "/art.png";
  const stale = loadSticker(src);
  forgetSticker(src);
  const failing = loadSticker(src);
  forgetSticker(src);
  const current = loadSticker(src);
  images[0].onload();
  images[1].onerror();
  await stale;
  await assert.rejects(failing, /Failed to load sticker/);

  const drawn = [];
  const ctx = { save() {}, translate() {}, rotate() {}, restore() {}, drawImage(image) { drawn.push(image); } };
  const draw = () => drawElements(ctx, [{ kind: "sticker", src, id: 1, size: 10, aspect: 1, rotation: 0 }]);
  assert.equal(draw()[0], current);
  assert.equal(drawn.length, 0);
  images[2].onload();
  await current;
  assert.equal(draw().length, 0);
  assert.equal(drawn[0], images[2]);
});

test("a failed sticker rejects pending aspect reads and can be retried", async () => {
  const { images, loadSticker, loadStickerAspect } = await fixture();
  const first = loadSticker("/retry.png");
  const aspect = loadStickerAspect("/retry.png");
  assert.equal(images.length, 1);
  images[0].onerror();
  await assert.rejects(first, /Failed to load sticker/);
  await assert.rejects(aspect, /Failed to load sticker/);
  const retry = loadSticker("/retry.png");
  images[1].onload();
  assert.equal(await retry, images[1]);
});

test("invalid sticker URLs do not leave rejected requests in the shared cache", async () => {
  const { loadSticker } = await fixture();
  const invalid = "https://[";
  const first = loadSticker(invalid);
  await assert.rejects(first, TypeError);
  const retry = loadSticker(invalid);
  assert.notEqual(retry, first);
  await assert.rejects(retry, TypeError);
});
