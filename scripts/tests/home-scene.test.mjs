import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

test("home scene reports the duration of its scheduled waits, including zero overrides", async () => {
  const waits = [];
  const context = vm.createContext({
    setTimeout(callback, ms) { waits.push(ms); callback(); },
  });
  const source = await readFile(new URL("../../docs/home/scene.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context });
  await module.link(name => {
    assert.equal(name, "vue");
    return new vm.SyntheticModule(["reactive", "watch", "onBeforeUnmount"], function () {
      this.setExport("reactive", value => value);
      this.setExport("watch", () => {});
      this.setExport("onBeforeUnmount", () => {});
    }, { context });
  });
  await module.evaluate();

  let duration;
  const typed = [];
  const { replay } = module.namespace.useScene({
    active: () => false,
    root: { value: null },
    reset() { typed.length = 0; },
    onStart(ms) { duration = ms; },
    async run(s) {
      await s.type("A🎬", value => typed.push(value));
      await s.move(null);
      await s.click([10, 20]);
      await s.scroll(undefined, "end");
      await s.type("B", () => {}, 0);
      await s.move([0, 0], 0);
      await s.click(null, 0);
      await s.scroll(null, 0, 0);
      await s.wait(37);
    },
  });
  await replay();

  assert.deepEqual(typed, ["A", "A🎬"]);
  assert.deepEqual(waits, [55, 55, 650, 650, 140, 120, 500, 0, 0, 0, 140, 120, 0, 37]);
  assert.equal(duration, waits.reduce((sum, ms) => sum + ms, 0));
});
