import assert from "node:assert/strict";
import test from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Mount the real pickers, substituting only the installed fonts and canvas probe.
const entry = "virtual:font-pickers";
const bundle = await build({
  configFile: false, publicDir: false, logLevel: "silent",
  resolve: { conditions: ["browser", "module", "svelte"] },
  plugins: [svelte(), {
    name: "font-picker-fixture", enforce: "pre",
    resolveId(id) {
      if ([entry, "./invoker", "./render"].includes(id)) return `\0${id}`;
    },
    load(id) {
      if (id === "\0./invoker") return "export const invoke = window.loadFonts;";
      if (id === "\0./render") return 'export const fontAvailable = name => name !== "Missing";';
      if (id === `\0${entry}`) return `
        import { mount, unmount, tick } from "svelte";
        import Subtitle from "/src/lib/components/SubtitleFontSelect.svelte";
        import Cover from "/src/lib/components/cover/CoverFontSelect.svelte";
        const view = mount({ Cover, Subtitle }[window.picker], { target: document.body, props: window.props });
        window.tick = tick;
        window.cleanup = () => unmount(view);
      `;
    },
  }],
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } },
});

async function render(t, picker, props) {
  const { window } = new JSDOM("", { runScripts: "outside-only" });
  const { document } = window;
  const loads = [], choices = [], scrolls = [];
  window.picker = picker;
  window.props = { ...props, onSelect: family => choices.push(family) };
  window.loadFonts = async command => {
    loads.push(command);
    return [
      { family: "Arial", chinese: false },
      { family: "Missing", chinese: true },
      { family: "Songti", localized: "宋体", chinese: true },
    ];
  };
  window.HTMLElement.prototype.scrollIntoView = function ({ block }) { scrolls.push([this.id, block]); };
  window.eval(bundle.output.find(file => file.type === "chunk").code);
  t.after(async () => { await window.cleanup(); window.close(); });
  await new Promise(resolve => setImmediate(resolve));
  const input = document.querySelector("input");
  const options = () => [...document.querySelectorAll('[role="option"]')];
  const active = () => document.getElementById(input.getAttribute("aria-activedescendant"));
  const type = async value => {
    input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    await window.tick();
  };
  const key = async key => {
    input.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    await window.tick();
  };
  return { window, document, loads, choices, scrolls, input, options, active, type, key };
}

test("subtitle picker preloads, positions and reveals the localized selection, then keeps focus on choose", async t => {
  const { window, document, loads, choices, scrolls, input, options, active, type, key } =
    await render(t, "Subtitle", { value: "宋体" });
  assert.deepEqual(loads, ["get_subtitle_font_families"]);
  input.getBoundingClientRect = () => ({ top: 700, bottom: 728, width: 190, left: 10 });
  input.focus();
  await window.tick();
  assert.equal(document.querySelector("ul").style.transform, "translateY(-100%)");
  assert.equal(active(), options()[1]);
  assert.deepEqual(scrolls, [[active().id, "nearest"]]);
  await key("ArrowDown");
  assert.equal(active(), options()[2]);
  assert.deepEqual(scrolls.at(-1), [active().id, "nearest"]);
  await type("宋");
  assert.equal(active(), options()[0]);
  assert.equal(scrolls.length, 2);
  await key("Enter");
  assert.deepEqual(choices, ["Songti"]);
  assert.equal(document.activeElement, input);
  assert.equal(input.value, "宋体");
  await key("ArrowUp");
  assert.equal(input.value, "");
  assert.equal(active(), options()[1]);
});

test("disabled subtitle picker cannot open", async t => {
  const { input, key } = await render(t, "Subtitle", { value: "", disabled: true });
  assert.equal(input.disabled, true);
  await key("ArrowDown");
  assert.equal(input.getAttribute("aria-expanded"), "false");
});

test("cover picker loads on open, excludes unusable fonts, restores selection and blurs on default", async t => {
  const { window, document, loads, choices, scrolls, input, options, active, type, key } =
    await render(t, "Cover", { value: "Songti" });
  assert.deepEqual(loads, []);
  input.focus();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(loads, ["get_subtitle_font_families"]);
  assert.equal(options().length, 3);
  assert.equal(active().textContent.trim(), "默认黑体");
  await type("Missing");
  assert.equal(active(), null);
  await key("Enter");
  assert.deepEqual(choices, []);
  await key("Escape");
  assert.equal(input.value, "宋体");
  // Typing while still focused reopens the unfiltered list at the selection.
  await type("Arial");
  assert.equal(input.value, "");
  assert.equal(active(), options()[1]);
  assert.deepEqual(scrolls.at(-1), [active().id, "nearest"]);
  options()[0].dispatchEvent(new window.MouseEvent("mouseenter"));
  await key("Enter");
  assert.deepEqual(choices, [""]);
  assert.notEqual(document.activeElement, input);
  assert.equal(input.getAttribute("aria-expanded"), "false");
});
