import { readFile } from "node:fs/promises";
import vm from "node:vm";
import ts from "typescript";
import { compileModule } from "svelte/compiler";
import { loadLibModule, syntheticModule } from "./ts-module-fixture.mjs";

const moduleBinding = (namespace) => syntheticModule(namespace);

// Compile a `.svelte.ts` rune module the way Vite does, then link its imports.
export async function loadSvelteTsModule(relativePath, bindings = {}) {
  const source = await readFile(new URL(`../../src/lib/${relativePath}.svelte.ts`, import.meta.url), "utf8");
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
  const code = compileModule(js, { filename: `${relativePath}.svelte.js`, generate: "client" }).js.code;
  const module = new vm.SourceTextModule(code);
  await module.link(async (specifier) => {
    if (Object.hasOwn(bindings, specifier)) return bindings[specifier];
    if (specifier === "svelte/internal/client") {
      const client = await import("svelte/internal/client");
      return syntheticModule(client);
    }
    throw new Error(`Provide a binding for ${specifier}`);
  });
  await module.evaluate();
  return module.namespace;
}

function invokerModule(control) {
  return syntheticModule({
    invoke: (...args) => control.invoke(...args),
    set_title: (...args) => control.set_title(...args),
    log: control.log,
    TAURI_ENV: !!control.desktop,
    get_static_url: (...args) => control.get_static_url(...args),
    get_preview_audio_url: async () => "",
  });
}

async function stateRefreshModule() {
  return loadLibModule("state-refresh", [], {
    "./invoker": { listen: async () => () => {} },
  });
}

export async function loadProjectEditorDocument(overrides = {}) {
  const control = {
    invoke: async () => null,
    set_title: async () => {},
    log: { error() {}, warn() {}, info() {}, debug() {} },
    get_static_url: async (base, path) => `/${base}/${path}`,
    ...overrides,
  };
  const timeline = await loadLibModule("project-timeline");
  const stateRefresh = await stateRefreshModule();
  const api = await loadSvelteTsModule("components/project/project-editor-document", {
    "../../project-timeline": moduleBinding(timeline),
    "../../state-refresh": moduleBinding(stateRefresh),
    "../../invoker": invokerModule(control),
  });
  return { ...api, control };
}

export async function loadProjectEditorExport(overrides = {}) {
  const control = {
    desktop: true,
    invoke: async () => null,
    get_static_url: async (base, path) => `/${base}/${path}`,
    generateEventId: () => "export-1",
    save: async () => "/export.mp4",
    announced: [],
    opened: [],
    settled: [],
    readTasks: null,
    stopped: false,
    ...overrides,
  };
  const timeline = await loadLibModule("project-timeline");
  const api = await loadSvelteTsModule("components/project/project-editor-export", {
    "../../project-timeline": moduleBinding(timeline),
    "../../subtitle-ass": moduleBinding(await loadLibModule("subtitle-ass")),
    "../../task-progress": moduleBinding(await loadLibModule("task-progress")),
    "../../invoker": invokerModule(control),
    "../../interface": syntheticModule({
      generateEventId: (...args) => control.generateEventId(...args),
    }),
    "@tauri-apps/plugin-dialog": syntheticModule({
      save: (...args) => control.save(...args),
    }),
    "../../stores/tasks": syntheticModule({
      announceTask: (task) => { control.announced.push(task); },
      openTaskCenter: (id) => { control.opened.push(id); },
      settleTask: (id) => { control.settled.push(id); },
    }),
    "../../state-refresh": syntheticModule({
      createStateRefresh: (run) => ({ run, schedule() {}, stop() {} }),
      watchStateChanges(refresh, events, interval) {
        if (events.join(",") !== "tasks-changed" || interval !== 5000) {
          throw new Error(`Unexpected task watch: ${events.join(",")}/${interval}`);
        }
        control.readTasks = refresh;
        return () => { control.readTasks = null; control.stopped = true; };
      },
    }),
  });
  return { ...api, control };
}
