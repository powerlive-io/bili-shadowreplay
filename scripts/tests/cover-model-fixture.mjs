import { readFile } from "node:fs/promises";
import vm from "node:vm";
import ts from "typescript";

export async function coverModelModule(context) {
  const url = new URL("../../src/lib/cover-elements.ts", import.meta.url);
  const source = await readFile(url, "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context, identifier: url.href });
  await module.link(async (specifier, parent) => {
    if (/\/motion-(group|route|chart|sequence)$/.test(specifier)) {
      const path = new URL(`${specifier}.ts`, parent.identifier);
      const { outputText } = ts.transpileModule(await readFile(path, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
      });
      return new vm.SourceTextModule(outputText, { context, identifier: path.href });
    }
    if (!/\/(cover-styles|card-icons|card-designs|graphic-stories)\.json$/.test(specifier)) throw Error(`Unexpected import ${specifier}`);
    const presets = JSON.parse(await readFile(new URL(specifier, parent.identifier), "utf8"));
    return new vm.SyntheticModule(["default", "themes"], function() {
      this.setExport("default", presets);
      this.setExport("themes", presets.themes);
    }, { context });
  });
  await module.evaluate();
  return module;
}
