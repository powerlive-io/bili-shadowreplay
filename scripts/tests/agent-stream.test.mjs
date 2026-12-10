import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const load = (tauri, ipc = {}) => loadLibModule("agent/stream", [], {
  "../web-endpoint": { ENDPOINT: "https://example.org/bsr", TAURI_ENV: tauri },
  "@tauri-apps/api/core": { invoke: null, Channel: null, ...ipc },
});
const encode = value => new TextEncoder().encode(JSON.stringify(value) + "\n");
const final = { content: "高光", toolCalls: [] };

test("Web transport delivers split UTF-8 deltas before completion and commits only the done frame", async t => {
  const { streamAgentChat } = await load(false);
  let controller;
  const body = new ReadableStream({ start(c) { controller = c; } });
  const request = { messages: [], supportsOpenUI: true };
  t.mock.method(globalThis, "fetch", async (url, init) => {
    assert.equal(url, "https://example.org/bsr/api/agent_chat_stream");
    assert.deepEqual(JSON.parse(init.body), request);
    return new Response(body);
  });
  const seen = Promise.withResolvers();
  const response = streamAgentChat(request, seen.resolve);
  for (const byte of encode({ type: "text", delta: "高光" })) controller.enqueue(Uint8Array.of(byte));
  assert.deepEqual(await seen.promise, { type: "text", delta: "高光" });
  controller.enqueue(encode({ type: "done", response: final }));
  assert.deepEqual(await response, final);
});

test("an interrupted HTTP stream does not finalize a draft or retry a call", async () => {
  const { readAgentStream } = await load(false);
  const body = new ReadableStream({ start(c) {
    c.enqueue(encode({ type: "tool", running: false, call: { id: "pending", executed: false } }));
    c.close();
  } });
  const frames = [];
  await assert.rejects(readAgentStream(body, f => frames.push(f)), /未收到完整回复/);
  assert.equal(frames[0].call.id, "pending");
});

test("desktop progress is request-scoped and late channel messages cannot overwrite the final response", async () => {
  let ch;
  const { streamAgentChat } = await load(true, {
    Channel: class { constructor(cb) { this.onmessage = cb; } },
    async invoke(name, { request, onFrame }) {
      assert.equal(name, "agent_chat_stream");
      assert.equal(request.supportsOpenUI, true);
      ch = onFrame;
      ch.onmessage({ type: "text", delta: "高" });
      return final;
    },
  });
  const frames = [];
  assert.deepEqual(await streamAgentChat({ supportsOpenUI: true }, f => frames.push(f)), final);
  ch.onmessage({ type: "nextTurn" });
  assert.deepEqual(frames, [{ type: "text", delta: "高" }]);
});

test("agent chat sends the opaque reference back alongside the visible tool resolution", async () => {
  const requests = [];
  const continuationId = "opaque-server-reference";
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": await loadLibModule("agent/messages"),
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": {
      streamAgentChat: async request => {
        requests.push(JSON.parse(JSON.stringify(request)));
        return {
          content: "等待确认",
          toolCalls: [{ id: "operation-1", name: "delete_video", args: { id: 123 }, executed: false }],
          continuationId,
        };
      },
    },
  });
  const user = { kind: "human", content: "删除素材", attachments: [] };
  const reply = await agentChat([user], () => {});
  assert.equal(reply.continuationId, continuationId);
  await agentChat([user, reply, { kind: "tool", toolCallId: "operation-1", content: "用户拒绝" }], () => {});
  assert.deepEqual(requests[1].messages, [
    { role: "user", content: "删除素材" },
    { role: "assistant", content: "等待确认", continuationId, toolCalls: [{ id: "operation-1", name: "delete_video", args: { id: 123 } }] },
    { role: "tool", toolCallId: "operation-1", content: "用户拒绝" },
  ]);
});
