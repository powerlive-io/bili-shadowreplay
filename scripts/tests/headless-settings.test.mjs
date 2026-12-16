import assert from "node:assert/strict";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM, VirtualConsole } from "jsdom";
import { build } from "vite";

// Use the same entry gate as all three windows. Keep dynamic imports split:
// importing the settings page eagerly would also start its event transport.
let chunks;
before(async () => {
  const entry = "virtual:settings-page";
  const result = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "settings-fixture", enforce: "pre",
      resolveId(id, importer) {
        if (id === entry || id === "socket.io-client") return `\0${id}`;
        // Keep the real main window and settings, without loading unrelated pages.
        if (importer?.endsWith("/src/App.svelte") && id.startsWith("./page/") && id !== "./page/Setting.svelte") {
          return "\0empty-page";
        }
      },
      load(id) {
        if (id === `\0${entry}`) return `
          import { mountPage } from "/src/lib/mount-page.ts";
          mountPage(() => window.mainWindow ? import("/src/App.svelte") : import("/src/page/Setting.svelte"));
        `;
        if (id === "\0empty-page") return "export default function EmptyPage() {}";
        if (id === "\0socket.io-client") return `
          export function io(url, options) {
            window.sockets.push([url, options.path]);
            return { on() {}, onAny() {} };
          }`;
      },
    }],
    build: {
      write: false, minify: false, modulePreload: false, cssCodeSplit: false,
      rollupOptions: { input: entry, output: { format: "cjs", entryFileNames: "entry.js", chunkFileNames: "[name].js" } },
    },
  });
  chunks = new Map(result.output.filter(file => file.type === "chunk").map(file => [file.fileName, file.code]));
});

const settle = () => new Promise(resolve => setImmediate(resolve));
async function page(t, {
  endpoint, desktop = false, offline = false, mainWindow = false,
  llm = { provider: "openai", endpoint: "", api_key_configured: false, model: "" },
  listModels = () => [],
  powerLiveStatus = () => ({ logged_in: false, pending: false }),
} = {}) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', {
    url: "http://localhost:4321/", runScripts: "outside-only",
    // jsdom reports location.reload() as unimplemented; simulate a new visit
    // with the persisted address in the tests below.
    virtualConsole: new VirtualConsole().on("jsdomError", err => {
      if (!err.message.includes("navigation")) throw err;
    }),
  });
  t.after(() => dom.window.close());
  const w = dom.window;
  w.mainWindow = mainWindow;
  w.sockets = [];
  const calls = [];
  const commands = [];
  const config = {
    status_check_interval: 42, output: "./output", whisper_model: "old.bin", subtitle_generator_type: "whisper",
    stream_ipv4_only: false,
    powerlive_hotwords: [], powerlive_sentence_max_length: 10,
    auto_generate: { enabled: false }, llm,
    danmu_ass_options: { font_size: 36, opacity: 0.8 },
  };
  if (endpoint) w.localStorage.setItem("endpoint", endpoint);
  function command(name, args) {
    commands.push([name, { ...args }]);
    if (name === "get_account_count") {
      if (offline) throw new Error("offline");
      return 0;
    }
    if (name === "get_config") {
      if (offline) throw new Error("offline");
      // IPC, like HTTP, deserializes into the webview's JS realm. Returning
      // Node's object here prevents Svelte from making nested fields reactive.
      return w.JSON.parse(JSON.stringify(config));
    }
    if (name === "get_tasks") return [];
    if (name === "get_mcp_server_status") return { enabled: false, running: false, port: 23456, url: "http://127.0.0.1:23456/mcp" };
    if (name === "update_status_check_interval") config.status_check_interval = args.interval;
    if (name === "update_stream_ipv4_only") config.stream_ipv4_only = args.enabled;
    if (name === "update_whisper_model") config.whisper_model = args.whisperModel;
    if (name === "update_subtitle_generator_type") config.subtitle_generator_type = args.subtitleGeneratorType;
    if (name === "update_danmu_ass_options") config.danmu_ass_options = {
      font_size: args.fontSize, opacity: args.opacity, display_area: args.displayArea,
    };
    if (name === "update_llm_config") config.llm = {
      provider: args.provider, endpoint: args.endpoint ?? "", model: args.model,
      api_key_configured: args.apiKey === undefined
        ? args.provider === config.llm.provider && config.llm.api_key_configured
        : !!args.apiKey,
    };
    if (name === "list_llm_models") return listModels(args);
    if (name === "get_powerlive_status") return powerLiveStatus();
    if (name === "get_powerlive_account") return { subject: "fixture", name: "Fixture", credit: 0 };
  }
  w.fetch = async (url, options) => {
    calls.push(url);
    const data = command(url.split("/").pop(), JSON.parse(options.body));
    return { ok: true, json: async () => w.JSON.parse(JSON.stringify({ code: 0, data })) };
  };
  if (desktop) {
    w.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: "macos" };
    w.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: () => 1,
      invoke: async (name, args) => command(name, args),
    };
  }
  const modules = new Map();
  function requireChunk(path) {
    const name = path.replace(/^\.\//, "");
    if (!modules.has(name)) {
      const module = { exports: {} };
      modules.set(name, module);
      assert.ok(chunks.has(name), `unknown chunk ${name}`);
      new w.Function("module", "exports", "require", chunks.get(name))(module, module.exports, requireChunk);
    }
    return modules.get(name).exports;
  }
  requireChunk("entry.js");
  await settle();
  const row = id => w.document.querySelector(`[data-setting="${id}"]`);
  return { w, calls, commands, config, row, reconnect: () => { offline = false; } };
}

function editInput(w, input, value) {
  input.value = value;
  input.dispatchEvent(new w.Event("input", { bubbles: true }));
}

for (const desktop of [false, true]) {
  test(`${desktop ? "desktop" : "web"} subtitles keep cloud credentials separate from each other and Whisper`, async t => {
    const { w, row, commands } = await page(t, { desktop, endpoint: "http://localhost:8888",
      powerLiveStatus: () => ({ logged_in: true, subject: "fixture" }),
    });
    const picker = row("subtitle-generator");
    const radio = value => picker.querySelector(`input[type="radio"][value="${value}"]`);
    assert.equal(picker.querySelectorAll('input[type="radio"]').length, 5);
    assert.ok(radio("whisper").checked);
    assert.notEqual(radio("whisper").name, row("llm-provider").querySelector("input").name);
    async function choose(provider) {
      radio(provider).click();
      await settle();
      assert.deepEqual(commands.at(-1), ["update_subtitle_generator_type", { subtitleGeneratorType: provider }]);
      assert.ok(radio(provider).checked);
      assert.equal(picker.querySelectorAll(":checked").length, 1);
    }
    const form = () => row("transcribe-credentials");
    async function save(values) {
      const inputs = [...form().querySelectorAll("input")];
      values.forEach((value, i) => editInput(w, inputs[i], value));
      await settle();
      form().querySelector("button").click();
      await settle();
      assert.equal(commands.at(-1)[0], "update_transcribe_credentials");
      return JSON.parse(JSON.stringify(commands.at(-1)[1].credentials));
    }
    await choose("moss");
    assert.equal(row("whisper-prompt"), null);
    assert.deepEqual(await save(["fixture"]), { provider: "moss", api_key: "fixture" });
    assert.equal(form().querySelector("input").value, "");
    assert.match(form().textContent, /已配置/);
    await choose("tencent");
    assert.match(form().textContent, /未配置/);
    assert.deepEqual(await save(["123", "ExampleId", "other-fixture"]), {
      provider: "tencent", app_id: "123", secret_id: "ExampleId", secret_key: "other-fixture",
    });
    await choose("whisper");
    assert.equal(form(), null);
    assert.ok(row("whisper-model"));
    await choose("whisper_online");
    assert.ok(row("whisper-endpoint"));
    await choose("powerlive");
    assert.ok(row("powerlive-hotwords"));
    assert.equal(row("whisper-endpoint"), null);
    await choose("moss");
    assert.match(form().textContent, /已配置/);
  });

  test(`${desktop ? "desktop" : "web"} can select PowerLive only after the backend confirms login`, async t => {
    let loggedIn = false;
    const { w, row, commands } = await page(t, {
      desktop, endpoint: "http://localhost:8888",
      powerLiveStatus: () => ({ logged_in: loggedIn, pending: !loggedIn, subject: loggedIn ? "fixture" : "" }),
    });
    Object.defineProperty(w.document, "visibilityState", { configurable: true, value: "visible" });
    const card = row("subtitle-generator").querySelector('input[value="powerlive"]');
    assert.ok(card.disabled);
    assert.match(card.closest("label").textContent, /需先登录/);
    card.click();
    assert.ok(!commands.some(([name]) => name === "update_subtitle_generator_type"));
    loggedIn = true;
    w.dispatchEvent(new w.Event("focus"));
    await settle();
    assert.equal(card.disabled, false);
    card.click();
    await settle();
    assert.ok(card.checked && row("powerlive-hotwords"));
    loggedIn = false;
    w.dispatchEvent(new w.Event("focus"));
    await settle();
    assert.ok(card.disabled);
    assert.equal(row("powerlive-hotwords"), null);
    const local = row("subtitle-generator").querySelector('input[value="whisper"]');
    local.click();
    await settle();
    assert.ok(local.checked && row("whisper-model"));
    if (!desktop) assert.ok(!commands.some(([name]) => name === "get_powerlive_account"));
  });
}

test("a rejected subtitle provider switch restores the checked card and its settings", async t => {
  const { w, row } = await page(t, { endpoint: "http://localhost:4321" });
  const picker = row("subtitle-generator");
  const moss = picker.querySelector('[value="moss"]');
  const fetch = w.fetch;
  let rejectSave;
  w.fetch = () => new Promise(resolve => {
    rejectSave = () => resolve({ ok: true, json: async () => ({ code: 1, message: "disk full" }) });
  });
  moss.focus();
  moss.click();
  await settle();
  assert.equal(picker.disabled, true);
  assert.ok(moss.checked);
  moss.blur(); // Browsers blur the focused control when a fieldset becomes disabled.
  rejectSave();
  await settle();
  assert.equal(picker.disabled, false);
  assert.equal(picker.querySelector(":checked").value, "whisper");
  assert.equal(w.document.activeElement, picker.querySelector(":checked"));
  assert.match(picker.parentElement.querySelector('[role="alert"]').textContent, /disk full/);
  assert.ok(row("whisper-model"));
  assert.equal(row("transcribe-credentials"), null);
  w.fetch = fetch;
  moss.focus();
  moss.click();
  await settle();
  assert.ok(moss.checked);
  assert.equal(w.document.activeElement, moss);
  assert.ok(row("transcribe-credentials"));
  assert.equal(picker.parentElement.querySelector('[role="alert"]'), null);
});

function settingsSidebar(w) {
  const nav = w.document.querySelector('nav[aria-label="主导航"]');
  const disclosure = () => nav.querySelector('button[aria-controls]');
  const menu = () => w.document.getElementById(disclosure().getAttribute("aria-controls"));
  const buttons = () => [...menu().querySelectorAll("button")];
  const titles = () => buttons().map(button => button.textContent.trim());
  const pageButton = title => [...nav.querySelectorAll("button")].find(button => button.textContent.trim() === title);
  const currentPage = () => nav.querySelector('[aria-current="page"]').textContent.trim();
  return { disclosure, menu, buttons, titles, pageButton, currentPage };
}

function trackSettingsScroll(w, row) {
  const scroller = row("theme").closest(".custom-scrollbar-light");
  const scrolls = [];
  w.CSS ??= { escape: id => id }; // The fixture only uses simple ids.
  w.matchMedia = () => ({ matches: true });
  scroller.scrollTo = ({ top, behavior }) => {
    assert.ok(scroller.closest(".page").classList.contains("visible"));
    scrolls.push([top, behavior]);
  };
  return scrolls;
}

test("first visit requires explicit configuration and does not start application requests or sockets", async t => {
  const { w, calls, row, reconnect } = await page(t, { offline: true });
  assert.ok(w.document.querySelector("#connect-title"));
  assert.equal(row("theme"), null);
  const input = w.document.querySelector("#api-endpoint");
  const form = input.form;
  const submit = form.querySelector("[type=submit]");
  assert.equal(input.value, "");
  assert.equal(submit.disabled, true);
  input.value = "file:///tmp/bsr";
  input.dispatchEvent(new w.Event("input", { bubbles: true }));
  await settle();
  submit.click();
  await settle();
  assert.match(form.querySelector('[role="alert"]').textContent, /HTTPS/);
  assert.deepEqual(calls, []);
  assert.equal(w.sockets.length, 0);
  form.querySelector("[type=button]").click();
  await settle();
  assert.equal(input.value, "http://localhost:4321");
  submit.click();
  await settle();
  assert.match(form.querySelector('[role="alert"]').textContent, /无法连接/);
  assert.equal(w.localStorage.getItem("endpoint"), null);
  reconnect();
  submit.click();
  await settle();
  assert.deepEqual(calls, Array(2).fill("http://localhost:4321/api/get_account_count"));
  assert.equal(w.sockets.length, 0);
  const next = await page(t, { endpoint: w.localStorage.getItem("endpoint") });
  assert.ok(next.row("theme"));
  assert.equal(next.w.document.querySelector("#connect-title"), null);
});

for (const endpoint of ["http://localhost:4321", "https://bsr.example/base/"]) {
  test(`configured web settings load, show MCP status and save against ${endpoint}`, async t => {
    const { w, calls, config, row } = await page(t, { endpoint });
    const api = endpoint.replace(/\/$/, "") + "/api/";
    assert.deepEqual([...calls].sort(), ["get_config", "get_mcp_server_status", "get_powerlive_status"].map(name => api + name));
    const url = new URL(endpoint);
    assert.deepEqual(Array.from(w.sockets[0]), [url.origin + "/ws", url.pathname.replace(/\/$/, "") + "/socket.io"]);
    for (const id of ["recording-storage", "llm-model", "auto-subtitle", "clip-name-format", "danmu-opacity", "auto-generate"]) {
      assert.ok(row(id), `missing setting: ${id}`);
    }
    assert.equal(row("status-check-interval").querySelector("input").value, "42");
    assert.equal(row("mcp-port").querySelector("input").value, "23456");
    assert.equal(row("launch-at-login"), null);
    assert.equal(row("output-path").querySelector("button"), null);
    assert.equal(row("log-folder").querySelector("button"), null);
    assert.equal(row("notify-live-start"), null);
    const model = row("llm-model");
    assert.equal(model.querySelector("button"), null);
    editInput(w, model.querySelector("input"), "test-model");
    await settle();
    row("llm").querySelector("button[type=submit]").click();
    await settle();
    assert.equal(calls.at(-1), api + "update_llm_config");
    assert.equal(config.llm.model, "test-model");
    const input = row("whisper-model").querySelector("input");
    assert.equal(input.value, config.whisper_model);
    input.value = "/models/test.bin";
    input.dispatchEvent(new w.Event("input", { bubbles: true }));
    await settle();
    row("whisper-model").querySelector("button").click();
    await settle();
    assert.equal(calls.at(-1), api + "update_whisper_model");
    assert.equal(config.whisper_model, "/models/test.bin");
  });
}

test("the model field reflects a quick switch from the assistant without saving again", async t => {
  const { w, calls, row } = await page(t, { endpoint: "http://localhost:4321" });
  const previousCalls = calls.length;
  w.dispatchEvent(new w.CustomEvent("llm-config-updated", { detail: { model: "qwen3:14b" } }));
  await settle();
  assert.equal(row("llm-model").querySelector("input").value, "qwen3:14b");
  assert.equal(calls.length, previousCalls);
});

test("cloud providers have local logos and save without an endpoint or another provider's credentials", async t => {
  const original = { provider: "custom", endpoint: "https://proxy.test/v1", api_key_configured: true, model: "old-model" };
  const { w, commands, config, row } = await page(t, { endpoint: "http://localhost:4321", llm: original });
  const providers = row("llm-provider");
  assert.equal(row("llm-endpoint").querySelector("input").value, original.endpoint);
  for (const id of ["glm", "kimi", "deepseek", "openrouter", "openai"]) {
    const radio = providers.querySelector(`input[value="${id}"]`);
    assert.equal(radio.closest("label").querySelector("img").getAttribute("src"), `/imgs/model-providers/${id}.svg`);
    const previous = config.llm;
    radio.click();
    await settle();
    assert.ok(radio.checked);
    assert.equal(config.llm, previous);
    assert.equal(row("llm-endpoint"), null);
    const key = row("llm-api-key").querySelector("input");
    const model = row("llm-model").querySelector("input");
    assert.equal(key.value, "");
    assert.equal(model.value, "");
    const status = row("llm").querySelector('[role="status"]');
    assert.match(status.textContent, /API Key、模型名称/);
    editInput(w, key, `${id}-key`);
    await settle();
    assert.match(status.textContent, /还需填写模型名称/);
    editInput(w, model, `${id}-model`);
    await settle();
    assert.doesNotMatch(status.textContent, /还需填写/);
    row("llm").querySelector("button[type=submit]").click();
    await settle();
    assert.deepEqual(commands.at(-1), ["update_llm_config", {
      provider: id, apiKey: `${id}-key`, model: `${id}-model`,
    }]);
    assert.equal(key.value, "");
    assert.match(key.placeholder, /已配置/);
    assert.match(row("llm").querySelector('[role="status"]').textContent, /已保存/);
  }
});

test("model edits omit the stored key; replacement and removal are explicit", async t => {
  const { w, commands, row } = await page(t, {
    endpoint: "http://localhost:4321",
    llm: { provider: "kimi", endpoint: "", api_key_configured: true, model: "old" },
  });
  const key = row("llm-api-key").querySelector("input[type=password]");
  const save = async () => {
    await settle();
    row("llm").querySelector("button[type=submit]").click();
    await settle();
    assert.equal(key.value, "");
    return commands.at(-1);
  };
  assert.equal(key.value, "");
  assert.match(key.placeholder, /已配置/);
  editInput(w, row("llm-model").querySelector("input"), "new");
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new" }]);
  editInput(w, key, " replacement ");
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new", apiKey: "replacement" }]);
  row("llm-api-key").querySelector("input[type=checkbox]").click();
  assert.deepEqual(await save(), ["update_llm_config", { provider: "kimi", model: "new", apiKey: "" }]);
  assert.doesNotMatch(key.placeholder, /已配置/);
});

test("custom and Ollama keep editable addresses; changing a custom destination prevents key reuse", async t => {
  const { w, commands, row } = await page(t, {
    endpoint: "http://localhost:4321",
    llm: { provider: "custom", endpoint: "https://proxy.test/v1", api_key_configured: true, model: "a-model" },
  });
  const endpoint = () => row("llm-endpoint").querySelector("input");
  const key = () => row("llm-api-key").querySelector("input");
  editInput(w, key(), "replacement");
  editInput(w, endpoint(), "https://new.test/v1/");
  await settle();
  assert.equal(key().value, "");
  assert.doesNotMatch(key().placeholder, /已配置/);
  row("llm").querySelector("button[type=button]").click(); // Revert.
  await settle();
  assert.equal(endpoint().value, "https://proxy.test/v1");
  assert.equal(key().value, "");
  assert.match(key().placeholder, /已配置/);
  assert.equal(commands.some(([name]) => name === "update_llm_config"), false);

  row("llm-provider").querySelector('input[value="ollama"]').click();
  await settle();
  assert.equal(endpoint().value, "");
  assert.equal(endpoint().required, false);
  assert.equal(row("llm-api-key"), null);
  editInput(w, row("llm-model").querySelector("input"), "qwen3");
  await settle();
  row("llm").querySelector("button[type=submit]").click();
  await settle();
  assert.deepEqual(commands.at(-1), ["update_llm_config", {
    provider: "ollama", endpoint: "", model: "qwen3",
  }]);
});

test("desktop discovery works with preset endpoints and discards results from a previous provider", async t => {
  let resolveOpenAi;
  const { w, commands, row } = await page(t, {
    desktop: true,
    llm: { provider: "openai", endpoint: "", api_key_configured: true, model: "" },
    listModels: ({ provider }) => provider === "openai"
      ? new Promise(resolve => { resolveOpenAi = resolve; })
      : ["deepseek-flash"],
  });
  const discover = row("llm-model").querySelector("button");
  discover.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["list_llm_models", { provider: "openai" }]);
  row("llm-provider").querySelector('input[value="deepseek"]').click();
  await settle();
  assert.equal(discover.disabled, true);
  resolveOpenAi(["gpt-4.1-mini"]);
  await settle();
  assert.equal(row("llm-model").querySelector("select"), null);
  editInput(w, row("llm-api-key").querySelector("input"), "test-deepseek-key");
  await settle();
  discover.click();
  await settle();
  assert.deepEqual(commands.at(-1), ["list_llm_models", { provider: "deepseek", apiKey: "test-deepseek-key" }]);
  const select = row("llm-model").querySelector("select");
  select.value = "deepseek-flash";
  select.dispatchEvent(new w.Event("change", { bubbles: true }));
  await settle();
  assert.equal(row("llm-model").querySelector("input").value, "deepseek-flash");
  assert.equal(commands.some(([name]) => name === "update_llm_config"), false);
});

test("the display area slider defaults to full height and saves each percentage, not its index", async t => {
  const { w, config, row } = await page(t, { endpoint: "http://localhost:4321" });
  const control = row("danmu-display-area");
  const slider = control.querySelector('input[type="range"]');
  const label = control.querySelector("output");
  assert.equal(label.textContent, "100%");
  assert.equal(slider.value, slider.max);
  for (const [i, percent] of [10, 25, 50, 75, 100].entries()) {
    slider.value = String(i);
    slider.dispatchEvent(new w.Event("input", { bubbles: true }));
    await settle();
    assert.equal(label.textContent, `${percent}%`);
    slider.dispatchEvent(new w.Event("change", { bubbles: true }));
    await settle();
    assert.deepEqual(config.danmu_ass_options, { font_size: 36, opacity: 0.8, display_area: percent });
  }
});

test("a failed poll interval save shows the error and restores the last saved value", async t => {
  const { w, config, row } = await page(t, { endpoint: "http://localhost:4321" });
  const setting = row("status-check-interval");
  const input = setting.querySelector("input");
  const edit = async value => {
    input.value = value;
    input.dispatchEvent(new w.Event("input", { bubbles: true }));
    input.dispatchEvent(new w.Event("blur"));
    await settle();
  };
  await edit("60");
  assert.equal(config.status_check_interval, 60);
  const fetch = w.fetch;
  w.fetch = async () => ({ ok: true, json: async () => ({ code: 1, message: "disk full", data: null }) });
  await edit("90");
  assert.match(setting.querySelector('[role="alert"]').textContent, /未保存.*disk full/s);
  assert.equal(input.value, "60");
  assert.equal(input.disabled, false);
  w.fetch = fetch;
  await edit("2");
  assert.equal(config.status_check_interval, 10);
  assert.equal(input.value, "10");
  assert.equal(setting.querySelector('[role="alert"]'), null);
});

test("IPv4-only downloads save on change and revert if the server rejects the change", async t => {
  const { w, config, row } = await page(t, { endpoint: "http://localhost:4321" });
  const setting = row("stream-ipv4-only");
  const input = setting.querySelector("input");
  assert.equal(input.checked, false);
  input.click();
  await settle();
  assert.equal(config.stream_ipv4_only, true);
  const fetch = w.fetch;
  w.fetch = async () => ({ ok: true, json: async () => ({ code: 1, message: "disk full" }) });
  input.click();
  await settle();
  assert.match(setting.querySelector('[role="alert"]').textContent, /未保存.*disk full/s);
  assert.equal(input.checked, true);
  assert.equal(input.disabled, false);
  w.fetch = fetch;
  input.click();
  await settle();
  assert.equal(config.stream_ipv4_only, false);
  assert.equal(setting.querySelector('[role="alert"]'), null);
});

test("an unreachable API leaves connection settings available without editable server defaults", async t => {
  const endpoint = "http://localhost:4321";
  const { w, calls, row, reconnect } = await page(t, { endpoint, offline: true });
  assert.ok(row("theme") && row("api-endpoint"));
  assert.equal(row("webhook"), null);
  assert.equal(row("stream-ipv4-only"), null);
  assert.equal(row("auto-generate"), null);
  const error = w.document.querySelector('[role="alert"]');
  assert.match(error.textContent, /offline/);
  reconnect();
  error.parentElement.querySelector("button").click();
  await settle();
  assert.ok(row("webhook") && row("auto-generate"));
  assert.deepEqual([...calls].sort(), ["get_config", "get_config", "get_mcp_server_status", "get_powerlive_status"].map(name => `${endpoint}/api/${name}`));
  row("api-endpoint").querySelector("[type=button]").click();
  assert.equal(w.localStorage.getItem("endpoint"), null);
});

test("switching servers verifies the candidate before replacing the working address", async t => {
  const endpoint = "http://localhost:4321";
  const { w, row } = await page(t, { endpoint });
  const form = row("api-endpoint").querySelector("form");
  const input = form.querySelector("input");
  input.value = "https://new.example/bsr/";
  input.dispatchEvent(new w.Event("input", { bubbles: true }));
  await settle();
  const probe = w.fetch;
  w.fetch = async () => ({ ok: true, json: async () => { throw new SyntaxError("Not JSON"); } });
  form.querySelector("[type=submit]").click();
  await settle();
  assert.match(form.querySelector('[role="alert"]').textContent, /未返回 BSR API/);
  assert.equal(w.localStorage.getItem("endpoint"), endpoint);
  w.fetch = probe;
  form.querySelector("[type=submit]").click();
  await settle();
  assert.equal(w.localStorage.getItem("endpoint"), "https://new.example/bsr");
});

test("desktop keeps native actions and uses IPC instead of HTTP", async t => {
  const { w, calls, row } = await page(t, { desktop: true, mainWindow: true });
  assert.deepEqual(calls, []);
  assert.equal(row("api-endpoint"), null);
  assert.ok(row("launch-at-login") && row("notify-live-start") && row("llm-model"));
  assert.ok(row("llm-model").querySelector('[title="获取模型列表"]'));
  for (const id of ["output-path", "log-folder", "whisper-model"]) assert.ok(row(id).querySelector("button"));
  assert.equal(row("whisper-model").querySelector("input"), null);
  const sidebar = settingsSidebar(w);
  sidebar.pageButton("设置").click();
  await settle();
  assert.equal(sidebar.menu().hidden, false);
  assert.ok(sidebar.titles().includes("网络设置"));
  assert.ok(sidebar.titles().includes("通知设置"));
  assert.ok(!sidebar.titles().includes("API 服务器配置"));
});

test("the settings disclosure reveals tappable section headings without leaving the current page", async t => {
  const { w, row } = await page(t, { endpoint: "http://localhost:4321", mainWindow: true });
  const sidebar = settingsSidebar(w);
  assert.equal(sidebar.disclosure().getAttribute("aria-expanded"), "false");
  assert.equal(sidebar.menu().hidden, true);
  sidebar.disclosure().click();
  await settle();
  assert.equal(sidebar.disclosure().getAttribute("aria-expanded"), "true");
  assert.equal(sidebar.menu().hidden, false);
  assert.equal(sidebar.currentPage(), "总览");
  assert.equal(sidebar.menu().querySelector('[aria-current="location"]'), null);

  const anchors = [...w.document.querySelectorAll("[data-settings-section]")];
  assert.deepEqual(sidebar.titles(), anchors.map(anchor =>
    anchor.dataset.settingsSection === "powerlive" ? "PowerLive" : anchor.textContent.trim()
  ));
  const scrolls = trackSettingsScroll(w, row);
  for (const [index, button] of sidebar.buttons().entries()) {
    const top = 100 + index * 100;
    anchors[index].getBoundingClientRect = () => ({ top });
    button.click();
    await settle();
    assert.equal(sidebar.currentPage(), "设置");
    assert.deepEqual(sidebar.buttons().filter(item => item.getAttribute("aria-current") === "location"), [button]);
    assert.deepEqual(scrolls.at(-1), [top - 20, "auto"]);
  }

  sidebar.disclosure().click();
  await settle();
  assert.equal(sidebar.menu().hidden, true);
  assert.equal(sidebar.currentPage(), "设置");
  w.document.querySelector('button[aria-label="收起侧边栏"]').click();
  await settle();
  assert.equal(sidebar.disclosure(), null);
  sidebar.pageButton("总览").click();
  sidebar.pageButton("设置").click();
  await settle();
  assert.equal(sidebar.currentPage(), "设置");
  w.document.querySelector('button[aria-label="展开侧边栏"]').click();
  await settle();
  assert.equal(sidebar.menu().hidden, false);
});

test("scrolling settings follows the headings and reaches the last short section", async t => {
  const { w, row } = await page(t, { endpoint: "http://localhost:4321", mainWindow: true });
  const sidebar = settingsSidebar(w);
  const scroller = row("theme").closest(".custom-scrollbar-light");
  const anchors = [...scroller.querySelectorAll("[data-settings-section]")];
  Object.defineProperties(scroller, {
    clientHeight: { value: 600 },
    scrollHeight: { value: anchors.length * 200 },
  });
  anchors.forEach((anchor, i) => {
    anchor.getBoundingClientRect = () => ({ top: 20 + i * 200 - scroller.scrollTop });
  });
  const reveal = w.HTMLElement.prototype.scrollIntoView = t.mock.fn();
  sidebar.pageButton("设置").click();
  await settle();
  for (const [top, index] of [[406, 2], [scroller.scrollHeight - 600, anchors.length - 1], [0, 0]]) {
    scroller.scrollTop = top;
    scroller.dispatchEvent(new w.Event("scroll"));
    await new Promise(resolve => setTimeout(resolve, 120));
    const current = sidebar.menu().querySelector('[aria-current="location"]');
    assert.equal(current, sidebar.buttons()[index]);
    assert.equal(reveal.mock.calls.at(-1).this, current);
  }
});

test("the sidebar adds server sections when settings are successfully retried", async t => {
  const { w, reconnect } = await page(t, { endpoint: "http://localhost:4321", offline: true, mainWindow: true });
  const sidebar = settingsSidebar(w);
  sidebar.pageButton("设置").click();
  await settle();
  assert.deepEqual(sidebar.titles(), ["PowerLive", "基础设置", "API 服务器配置"]);
  reconnect();
  const error = w.document.querySelector('[role="alert"]');
  error.parentElement.querySelector("button").click();
  await settle();
  assert.ok(sidebar.titles().includes("存储设置"));
  assert.ok(sidebar.titles().includes("自动素材生成"));
});

test("the command palette and existing settings links still reveal individual options", async t => {
  const { w, row } = await page(t, { endpoint: "http://localhost:4321", mainWindow: true });
  const sidebar = settingsSidebar(w);
  const scrolls = trackSettingsScroll(w, row);
  row("llm").getBoundingClientRect = () => ({ top: 400 });
  w.dispatchEvent(new w.CustomEvent("navigate-settings", { detail: "llm" }));
  await settle();
  assert.equal(sidebar.currentPage(), "设置");
  assert.equal(sidebar.menu().hidden, false);
  assert.equal(sidebar.menu().querySelector('[aria-current="location"]').textContent.trim(), "AI 模型");
  assert.deepEqual(scrolls.at(-1), [328, "auto"]);

  for (const [query, id, top] of [
    ["弹幕样式 不透明度", "danmu-opacity", 800],
    ["deepseek", "llm-provider", 500],
  ]) {
    sidebar.disclosure().click();
    sidebar.pageButton("总览").click();
    w.document.querySelector('button[title^="命令面板"]').click();
    await settle();
    editInput(w, w.document.querySelector('input[role="combobox"]'), query);
    await settle();
    row(id).getBoundingClientRect = () => ({ top });
    w.document.querySelector('[role="option"]').click();
    await settle();
    assert.equal(sidebar.currentPage(), "设置");
    assert.equal(sidebar.menu().hidden, false);
    assert.equal(sidebar.menu().querySelector('[aria-current="location"]').textContent.trim(),
      id === "danmu-opacity" ? "弹幕样式" : "AI 模型");
    assert.deepEqual(scrolls.at(-1), [top - 72, "auto"]);
  }
});
