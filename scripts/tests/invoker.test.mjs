import assert from "node:assert/strict";
import { test } from "node:test";
import { loadInvokerModule } from "./invoker-fixture.mjs";

async function loadInvoker(t, { tauri = false } = {}) {
  const fetches = [];
  const tauriCalls = [];
  const nativeFetches = [];
  const response = { content: "Hello", toolCalls: [] };
  t.mock.method(globalThis, "fetch", async (url, options) => {
    fetches.push({ url, ...options });
    return { ok: true, status: 200, json: async () => ({ code: 0, data: response }) };
  });
  const invoker = await loadInvokerModule({
    tauri,
    endpoint: "https://bsr.example/base",
    invoke: async (command, args) => {
      tauriCalls.push({ command, args });
      return response;
    },
    nativeFetch: async (url) => {
      nativeFetches.push(url);
      return new Response(new Blob(["image"]));
    },
  });
  return { ...invoker, fetches, nativeFetches, tauriCalls, response };
}

test("web platform images use img URLs without calling the API or reading cross-origin bytes", async (t) => {
  const { platformImageSrc, fetches, nativeFetches } = await loadInvoker(t);
  assert.equal(await platformImageSrc("//cdn.example/avatar.jpg"), "https://cdn.example/avatar.jpg");
  for (const invalid of ["not a URL", "file:///avatar", "https://u:p@cdn.example/cover"]) {
    assert.equal(await platformImageSrc(invalid), "");
  }
  assert.deepEqual(fetches, []);
  assert.deepEqual(nativeFetches, []);
});

test("desktop platform images still use native HTTP", async (t) => {
  const { platformImageSrc, fetches, nativeFetches } = await loadInvoker(t, { tauri: true });
  const src = await platformImageSrc("https://cdn.example/avatar.jpg");
  assert.match(src, /^blob:/);
  URL.revokeObjectURL(src);
  assert.deepEqual(nativeFetches, ["https://cdn.example/avatar.jpg"]);
  assert.deepEqual(fetches, []);
});

test("web agent_chat sends the AgentRequest at the HTTP body root", async (t) => {
  const { invoke, fetches, tauriCalls, response } = await loadInvoker(t);
  const request = {
    messages: [
      { role: "user", content: "Describe this", parts: [{ type: "text", text: "Details" }] },
      { role: "assistant", content: "", toolCalls: [{ id: "call-1", name: "list_rooms", args: {} }] },
      { role: "tool", content: "[]", toolCallId: "call-1" },
    ],
  };
  const args = { request };
  const before = structuredClone(args);
  assert.equal(await invoke("agent_chat", args), response);
  assert.equal(fetches.length, 1);
  assert.equal(fetches[0].url, "https://bsr.example/base/api/agent_chat");
  assert.equal(fetches[0].method, "POST");
  assert.equal(fetches[0].headers["Content-Type"], "application/json");
  assert.deepEqual(JSON.parse(fetches[0].body), request);
  assert.deepEqual(args, before);
  assert.deepEqual(tauriCalls, []);
});

test("desktop agent_chat keeps the request argument wrapper", async (t) => {
  const { invoke, fetches, tauriCalls, response } = await loadInvoker(t, { tauri: true });
  const args = { request: { messages: [{ role: "user", content: "Hello" }] } };
  assert.equal(await invoke("agent_chat", args), response);
  assert.deepEqual(tauriCalls, [{ command: "agent_chat", args }]);
  assert.equal(tauriCalls[0].args, args);
  assert.deepEqual(fetches, []);
});

test("other HTTP commands preserve their complete arguments, including request", async (t) => {
  const { invoke, fetches } = await loadInvoker(t);
  const args = { request: { path: "clip.mp4" }, enabled: true };
  await invoke("other_command", args);
  assert.equal(fetches[0].url, "https://bsr.example/base/api/other_command");
  assert.deepEqual(JSON.parse(fetches[0].body), args);
});

test("HTTP commands without arguments still send an empty object", async (t) => {
  const { invoke, fetches } = await loadInvoker(t);
  await invoke("get_settings");
  assert.deepEqual(JSON.parse(fetches[0].body), {});
});
