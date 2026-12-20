import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { build } from "vite";

// Drive real page, composer, approval and project-panel state. The agent's
// control channel and final response can be released independently by a test.
let bundle;
before(async () => {
  const entry = "virtual:agent-controls";
  const shell = compile(`
    <script>
      import PageView from "/src/lib/components/PageView.svelte";
      import AI from "/src/page/AI.svelte";
      let visible = $state(true);
      export function show(value) { visible = value; }
    </script>
    <PageView {visible}><AI /></PageView>
  `, { generate: "client" }).js.code;
  const result = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "agent-controls-fixture", enforce: "pre",
      resolveId(id) {
        if (id === entry || id === "virtual:shell") return `\0${id}`;
        if (id.endsWith("/invoker") || id === "../lib/agent/agent" || id === "../lib/agent/conversation-store") return "\0api";
        if (id.endsWith("/ProjectEditor.svelte") || id.endsWith("/AgentReport.svelte")) return "\0unused";
      },
      load(id) {
        if (id === "\0unused") return "export default () => {};";
        if (id === "\0virtual:shell") return shell;
        if (id === "\0api") return `
          export const agentChat = window.agentChat, invoke = window.invoke, TAURI_ENV = false;
          export const listen = async () => () => {};
          export const loadConversation = async () => [], saveConversation = window.save;
        `;
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import Shell from "virtual:shell";
          const view = mount(Shell, { target: document.body });
          window.showPage = view.show;
          window.cleanup = () => unmount(view);
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  bundle = result.output.find(file => file.type === "chunk").code;
});

const settle = () => new Promise(resolve => setImmediate(resolve));
const snapshot = value => JSON.parse(JSON.stringify(value));
const operation = { id: "delete", name: "delete_video", args: { id: 7 }, executed: false };
const cut = { id: "cut", name: "generate_materials", args: {}, executed: true, writeReceipt: { task_id: "task-9" } };

async function page(t) {
  const { window } = new JSDOM("", { url: "https://bsr.example", runScripts: "outside-only", pretendToBeVisual: true });
  t.after(async () => { try { await window.cleanup?.(); } finally { window.close(); } });
  const runs = [], saves = [], commands = [];
  window.ResizeObserver = class { observe() {} disconnect() {} };
  window.structuredClone = structuredClone;
  window.invoke = async command => {
    commands.push(command);
    if (command === "get_llm_config") return { provider: "ollama", model: "local" };
    if (command === "get_project") return { id: 17, title: "高光" };
    throw new Error(`Unexpected command: ${command}`);
  };
  window.save = async history => saves.push(snapshot(history));
  window.agentChat = (history, progress, preference, ready) => new Promise((resolve, reject) => {
    const actions = [];
    runs.push({
      history: snapshot(history), progress, actions, reject,
      ready: (control = () => true) => ready(async action => { actions.push(action); return control(action); }),
      finish: result => resolve({ kind: "assistant", timestamp: "2026-01-01", toolCalls: [], ...result }),
    });
  });
  window.eval(bundle);
  await settle();
  const doc = window.document;
  const input = doc.querySelector('textarea[aria-label="给小轴的消息"]');
  const button = name => doc.querySelector(`button[aria-label="${name}"]`);
  function type(value) {
    input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  }
  function enter(options = {}) {
    input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...options }));
  }
  type("剪一条高光");
  enter();
  await settle();
  assert.equal(runs.length, 1);
  assert.equal(input.value, "");
  return { window, doc, input, button, type, enter, runs, saves, commands };
}

test("early steering keeps text and attachments visible, then continues once with the authoritative tool history", async t => {
  const { window, doc, input, type, enter, button, runs, saves } = await page(t);
  assert.equal(input.disabled, false);
  assert.match(input.placeholder, /调整方向/);
  const picker = doc.querySelector('input[type="file"]');
  Object.defineProperty(picker, "files", { value: [{ name: "备注.txt", type: "text/plain", size: 6, text: async () => "保留笑声" }] });
  picker.dispatchEvent(new window.Event("change", { bubbles: true }));
  type("改成 30 秒");
  await settle();
  enter({ isComposing: true });
  enter({ shiftKey: true });
  enter({ repeat: true });
  await settle();
  assert.equal(button("调整方向").disabled, false);
  enter();
  button("调整方向").click();
  button("停止生成").click();
  await settle();
  assert.equal(input.value, "改成 30 秒");
  assert.equal(input.readOnly, true);
  assert.equal(button("停止生成").disabled, true);
  assert.match(doc.querySelector("footer [role=status]").textContent, /发送新指令/);
  assert.match(doc.querySelector(".composer").textContent, /备注.txt/);
  runs[0].ready();
  await settle();
  assert.deepEqual(runs[0].actions, ["steer"]);
  assert.equal(runs.length, 1);
  runs[0].finish({ content: "已调整方向", interrupted: "steer", continuationId: "ticket", toolCalls: [cut] });
  await settle();
  assert.equal(runs.length, 2);
  const history = runs[1].history;
  assert.deepEqual(history.map(m => m.kind), ["human", "assistant", "human"]);
  assert.deepEqual(history[1].toolCalls, [cut]);
  assert.equal(history[1].continuationId, "ticket");
  assert.equal(history[2].content, "改成 30 秒");
  assert.equal(history[2].attachments[0].text, "保留笑声");
  assert.deepEqual(saves.at(-2), history.slice(0, 2));
  assert.deepEqual(saves.at(-1), history);
  assert.equal(input.value, "");
  assert.equal(input.readOnly, false);
  assert.match(doc.querySelector(".trace").textContent, /task-9/);
  assert.equal(doc.querySelectorAll('[aria-label="你的消息"]').length, 2);
  runs[1].finish({ content: "完成" });
});

test("stop is separate from steer, survives a failed control request and never sends the draft", async t => {
  const { doc, input, type, button, runs, saves } = await page(t);
  const [run] = runs;
  run.ready(() => {
    if (run.actions.length === 1) throw new Error("offline");
    return true;
  });
  type("先不发送");
  button("停止生成").click();
  await settle();
  assert.match(doc.body.textContent, /未能停止生成/);
  button("停止生成").click();
  button("停止生成").click();
  await settle();
  assert.deepEqual(run.actions, ["stop", "stop"]);
  assert.match(doc.body.textContent, /正在停止/);
  run.finish({ content: "已停止生成", interrupted: "stop", toolCalls: [cut] });
  await settle();
  assert.equal(input.value, "先不发送");
  assert.equal(button("停止生成"), null);
  assert.equal(button("发送").disabled, false);
  assert.equal(saves.at(-1)[1].interrupted, "stop");
  assert.equal(runs.length, 1);
});

test("a natural finish racing a steer keeps the unsent draft and requires explicit approval", async t => {
  const { doc, input, type, enter, button, runs, commands } = await page(t);
  runs[0].ready(() => false);
  type("不要删除");
  await settle();
  button("调整方向").click();
  await settle();
  assert.deepEqual(runs[0].actions, ["steer"]);
  runs[0].finish({ content: "请确认", toolCalls: [operation] });
  await settle();
  assert.equal(input.value, "不要删除");
  assert.equal(input.disabled, true);
  assert.match(doc.body.textContent, /尚未发送/);
  enter();
  assert.equal(runs.length, 1);
  const reject = doc.querySelector('[aria-label="待确认操作"] button');
  reject.click();
  reject.click();
  await settle();
  assert.deepEqual(commands, ["get_llm_config"]);
  assert.equal(runs.length, 2);
  assert.equal(runs[1].history.at(-1).resolution, "rejected");
  assert.equal(input.value, "不要删除");
  assert.equal(input.disabled, false);
  runs[1].finish({ content: "已取消" });
});

test("a lost final frame retains submitted jobs, not provisional approvals or live progress", async t => {
  const { doc, type, input, enter, runs, saves } = await page(t);
  const [run] = runs;
  run.ready();
  run.progress({ type: "tool", call: cut, running: true, progress: "裁剪中" });
  run.progress({ type: "tool", call: operation, running: false });
  type("缩短开头");
  enter();
  run.reject(new Error("disconnected"));
  await settle();
  assert.equal(input.value, "缩短开头");
  assert.equal(runs.length, 1);
  assert.equal(doc.querySelector('[aria-label="待确认操作"]'), null);
  assert.deepEqual(saves.at(-1).at(-1).toolCalls, [cut]);
});

test("switching pages keeps the run alive and late control errors cannot unlock a new turn", async t => {
  const { window, doc, type, button, runs } = await page(t);
  let fail;
  runs[0].ready(() => new Promise((_, reject) => { fail = reject; }));
  window.showPage(false);
  await settle();
  assert.deepEqual(runs[0].actions, []);
  window.showPage(true);
  await settle();
  type("改成竖屏");
  await settle();
  button("调整方向").click();
  assert.deepEqual(runs[0].actions, ["steer"]);
  runs[0].finish({ interrupted: "steer", content: "已切换" });
  await settle();
  button("停止生成").click();
  fail(new Error("late failure"));
  runs[1].ready();
  await settle();
  assert.deepEqual(runs[1].actions, ["stop"]);
  assert.equal(button("停止生成").disabled, true);
  assert.doesNotMatch(doc.body.textContent, /未能调整方向/);
  runs[1].finish({ interrupted: "stop", content: "已停止" });
});

test("unmount before readiness stops the pending run without a late restart", async t => {
  const { window, type, enter, runs, saves } = await page(t);
  type("试试竖屏");
  enter();
  await settle();
  await window.cleanup();
  window.cleanup = undefined;
  runs[0].ready();
  assert.deepEqual(runs[0].actions, ["stop"]);
  runs[0].finish({ interrupted: "steer", content: "已切换" });
  await settle();
  assert.equal(runs.length, 1);
  assert.equal(saves.length, 1);
});

test("a suggestion stays in chat; the panel opens for the actual edit without a stage bar", async t => {
  const { doc, type, enter, runs } = await page(t);
  runs[0].finish({ content: "可以保留通关瞬间和直播间欢呼。" });
  await settle();
  assert.equal(doc.querySelector('[aria-label="切片编辑器"]'), null);
  type("只改标题");
  enter();
  runs[1].finish({ content: "已改标题", toolCalls: [
    { id: "title", name: "update_project_info", args: { id: 17, title: "通关瞬间" }, executed: true, writeReceipt: { id: 17 } },
  ] });
  await settle();
  assert.match(doc.querySelector('[aria-label="本次编辑"]').textContent, /修改标题为「通关瞬间」/);
  assert.equal(doc.querySelector('[aria-label="剪辑阶段"], [aria-current="step"]'), null);
});
