import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const load = (tauri, ipc = {}) => loadLibModule("agent/stream", [], {
  "../web-endpoint": { ENDPOINT: "https://example.org/bsr", TAURI_ENV: tauri },
  "../invoker": { invoke: ipc.command },
  "@tauri-apps/api/core": { invoke: null, Channel: null, ...ipc },
});
const encode = value => new TextEncoder().encode(JSON.stringify(value) + "\n");
const final = { content: "高光", toolCalls: [] };

test("desktop and HTTP expose stop/steer only for the live stream and keep its final receipt", async t => {
  for (const desktop of [true, false]) {
    const calls = [];
    const ready = { type: "ready", token: "this-stream-only" };
    const response = { content: "已暂停", interrupted: "steer", draftId: "draft", toolCalls: [
      { id: "x", name: "generate_materials", executed: true, args: {}, writeReceipt: { task_id: "pending" } },
    ] };
    const { streamAgentChat } = await load(desktop, {
      Channel: class { constructor(cb) { this.onmessage = cb; } },
      async invoke(name, { request, onFrame }) {
        assert.equal(request.controllable, true);
        onFrame.onmessage(ready);
        return response;
      },
      async command(name, args) { calls.push({ name, ...args }); return true; },
    });
    if (!desktop) t.mock.method(globalThis, "fetch", async (_, init) => {
      assert.equal(JSON.parse(init.body).controllable, true);
      return new Response(new ReadableStream({ start(c) {
        c.enqueue(encode(ready));
        c.enqueue(encode({ type: "done", response }));
      } }));
    });
    let result;
    const answer = await streamAgentChat({}, () => assert.fail("token sent to UI"), control => {
      result = control("steer");
    });
    assert.equal(await result, true);
    assert.deepEqual(calls, [{ name: "interrupt_agent", token: ready.token, action: "steer" }]);
    assert.deepEqual(answer, response);
  }
});

test("normal replies and steered turns retain archive references and receipts without executable tools", async () => {
  const messages = await loadLibModule("agent/messages");
  let sent;
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": messages,
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": { streamAgentChat: async request => { sent = request.messages; return final; } },
  });
  for (const interrupted of [undefined, "steer", "stop"]) {
    const restored = messages.deserializeMessages([
      { kind: "assistant", content: "已提交", draftId: "server-ref", interrupted, toolCalls: [
        { id: "w", name: "generate_materials", executed: true, args: { cover: "private" }, writeReceipt: { task_id: "job" } },
      ] },
      { kind: "human", content: "ok" },
    ]);
    await agentChat(restored, () => {});
    assert.equal(sent[0].draftId, "server-ref");
    assert.deepEqual(sent[0].toolCalls, []);
    assert.match(sent[0].content, /已提交.*\n.*job/);
    assert.doesNotMatch(JSON.stringify(sent), /private/);
  }
  await agentChat([
    { kind: "assistant", content: "建议保留 5:40 到 6:40", toolCalls: [
      { id: "source", name: "find_clip_candidates", executed: true, args: {
        platform: "bilibili", room_id: "123", live_id: "456", keywords: ["private"],
      } },
    ] },
    { kind: "human", content: "改到 6:30" },
  ], () => {});
  assert.match(sent[0].content, /5:40 到 6:40.*\n.*"live_id":"456"/);
  assert.doesNotMatch(sent[0].content, /private/);
  assert.equal(sent[1].content, "改到 6:30");
});
const callouts = JSON.parse(await readFile(new URL("../../src/lib/components/cover/callouts.json", import.meta.url), "utf8"));
const templates = JSON.parse(await readFile(new URL("../../src-tauri/crates/native-overlay/src/graphic-templates.json", import.meta.url), "utf8"));
const loadActivity = async () => loadLibModule("agent/project-activity", [], {
  "./tool-label": await loadLibModule("agent/tool-label"),
  "../components/cover/callouts.json": { default: callouts },
  "../../../src-tauri/crates/native-overlay/src/graphic-templates.json": { default: templates },
  "../time-format": await loadLibModule("time-format"),
});

test("the editor displays the actual selection, not an earlier suggestion", async () => {
  const { projectActivity } = await loadActivity();
  assert.equal(projectActivity({ name: "plan_clip_edit", args: {}, executed: true }, false), null);
  const args = { create_project: true, clip_range_params: { ranges: [{ start: 340, end: 400 }] } };
  const cut = projectActivity({ name: "generate_materials", args, executed: true }, true);
  assert.equal(cut.changes[0].label, "录播选区：5:40.0 – 6:40.0");
  const planned = projectActivity({ name: "generate_materials", executed: true,
    args: { ...args, storyboard: [{ at: 350, purpose: "铺垫：第一次尝试" }] } }, true);
  assert.equal(planned.changes[1].label, "分镜计划 · 5:50.0 · 铺垫：第一次尝试");
  assert.equal(planned.projectId, null);
});

test("the editor follows actual project writes, not reads, unrelated IDs or pending confirmations", async () => {
  const { projectActivity } = await loadActivity();
  const call = { id: "edit", executed: true, args: { id: 32 } };
  for (const name of ["get_project", "get_project_composition", "get_projects", "delete_project",
    "generate_materials", "export_project", "update_upload_draft"]) {
    assert.equal(projectActivity({ ...call, name }, true), null);
  }
  assert.equal(projectActivity({ ...call, name: "set_project_clips", executed: false }, false), null);
  for (const id of ["32", -1, 0, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
    assert.equal(projectActivity({ ...call, name: "set_project_clips", args: { id } }, true), null);
  }
  for (const name of ["set_project_clips", "import_project_subtitles", "update_project_info", "update_project_output_settings"]) {
    assert.equal(projectActivity({ ...call, name }, true).phase, "running");
    assert.equal(projectActivity({ ...call, name }, false).projectId, 32);
    assert.equal(projectActivity({ ...call, name, error: "failed" }, false).phase, "failed");
  }
  assert.equal(projectActivity({ ...call, name: "create_project" }, true).projectId, null);
  assert.equal(projectActivity({ ...call, name: "create_project", writeReceipt: { project_id: 45 } }, false).projectId, 45);
});

test("the edit trace distinguishes dialogue timing and constrained zoom from exact frames and scale", async () => {
  const { projectActivity } = await loadActivity();
  const edit = projectActivity({ id: "beat", executed: true, name: "edit_project_composition", args: { id: 7, edits: [
    { op: "add", from_subtitle: { id: "line", edge: "end", delay_frames: 4 }, duration_frames: 60,
      item: { kind: "text", text: "慢了一步", animation: "pop" } },
    { op: "add", from_frame: 50, duration_frames: 25, item: { kind: "zoom", scale: 1.2,
      keep_visible: { left: 0.2, top: 0.1, right: 0.97, bottom: 0.99 } } },
    { op: "add", from_edit: { index: 0, edge: "start", delay_frames: 6 }, duration_frames: 80,
      item: { kind: "audio", audio_id: 4, duck_db: 10 } },
  ] } }, true);
  assert.deepEqual(edit.changes, [
    { label: "添加文字 · 「慢了一步」 · 弹入 · 对白结束后 · 延迟 4 帧 · 时长 60 帧", target: undefined },
    { label: "添加局部放大 · 保护画面 · 最多 1.2 倍 · 起始帧 50 · 时长 25 帧", target: undefined },
    { label: "添加音频 · 对白时降低 10 dB · 跟随第 1 项开始 · 延迟 6 帧 · 时长 80 帧", target: undefined },
  ]);
});

test("script-only projects show a scene list without treating the canvas as recorded footage", async () => {
  const { projectActivity } = await loadActivity();
  const saved = projectActivity({ executed: true, name: "create_project", writeReceipt: { project_id: 8 },
    args: { material_ids: [], story: { scenes: [
      { title: "看得越远，\n看见的就越早。", seconds: 4, group: {}, continue_motion: true, audio: { audio_id: 3 } },
      null, ...Array(11).fill({ seconds: 0 }),
    ] } } }, false);
  assert.equal(saved.projectId, 8);
  assert.equal(saved.operation, "制作图文视频");
  assert.equal(saved.changes.length, 12);
  assert.deepEqual(saved.changes[0], { label: "第 1 幕 · 看得越远， 看见的就越早。 · 4 秒 · 组件组 · 延续动画 · 音频 #3" });
  assert.deepEqual(saved.changes[1], { label: "第 2 幕 · undefined 秒" });
  assert.deepEqual(saved.changes[11], { label: "第 12 幕 · 0 秒" });
});

test("cutaway summary distinguishes original frame references from a new graphic project", async () => {
  const { projectActivity } = await loadActivity();
  const draft = projectActivity({ executed: true, name: "edit_project_composition",
    args: { id: 7, edits: [{ op: "remove" }], subtitle_style: {},
      explain: { from_frame: 60, frame_ref: 0, scenes: [{ title: "转向", seconds: 3 }] } } },
    false, { editedIds: ["still", "background", "title"], timeline: "draft" });
  assert.equal(draft.projectId, 7);
  assert.equal(draft.operation, "叠加全屏图解");
  assert.equal(draft.phase, "preview");
  assert.deepEqual(draft.changes, [
    { label: "第 60 帧起 · 定格第 0 帧 · 保留原声与字幕" },
    { label: "第 1 幕 · 转向 · 3 秒" },
  ]);
});

test("template summary leaves edit targets bound to their original indices", async () => {
  const { projectActivity } = await loadActivity();
  const edits = [
    { op: "add", from_frame: 0, duration_frames: 60,
      item: { kind: "text", graphic_role: "title", tracking: 0, text: "听声辨路", animation: "reveal" } },
    { op: "remove", item: { kind: "shape", shape: "ellipse" } },
    { op: "update", item: { kind: "motion", preset: "orbit", motion: { group: {}, seconds: 2 } } },
  ];
  const draft = projectActivity({ executed: true, name: "edit_project_composition",
    args: { id: 7, graphic_template: "live", edits, subtitle_style: {} } }, false,
    { editedIds: ["title-id", "deleted", "orbit-id"] });
  assert.deepEqual(draft.changes, [
    { label: "全片版式 · 直播角标" },
    { label: "添加文字 · 主标题 · 字距 0 em · 「听声辨路」 · 从左揭示 · 起始帧 0 · 时长 60 帧", target: "title-id" },
    { label: "移除图形 · 椭圆", target: undefined },
    { label: "调整动态组件 · 卫星环绕 · 组件组 · 演示 2 秒", target: "orbit-id" },
    { label: "调整工程字幕样式" },
  ]);
});

test("motion summaries distinguish held frames, replay and emphasis from dialogue", async () => {
  const { projectActivity } = await loadActivity();
  const edits = [
    { kind: "text", graphic_role: "card", text: "即时回放", card: { detail: "注意落点" } },
    { kind: "video", playback_rate: 0 }, { kind: "video", playback_rate: 0.5 },
    { kind: "subtitle", emphasis: { phrase: "落点" } },
    { kind: "callout", preset: "circle", keyframes: [{ frame: 0 }, { frame: 10, dx: 20 }] },
  ].map(item => ({ op: "add", item }));
  const draft = projectActivity({ executed: true, name: "edit_project_composition", args: { id: 7, edits } }, true);
  assert.deepEqual(draft.changes.map(change => change.label), [
    "添加文字 · 信息卡 · 「即时回放」 · 说明「注意落点」",
    "添加画中画 · 静音定格",
    "添加画中画 · 0.5 倍静音回放",
    "添加字幕 · 强调「落点」",
    "添加局部强调 · 手绘圈 · 2 个关键帧",
  ]);
});

test("layer details precede media settings and timing, including resets and zero frames", async () => {
  const { projectActivity } = await loadActivity();
  const edits = [
    { item: { kind: "transition", preset: "flash", frame_ref: 0, emphasis: null, animation: "none" } },
    { item: { kind: "callout", preset: "arrow", position: { x: 0, y: 1 }, card: { detail: "" }, keyframes: [] } },
    { item: { kind: "clip", scale: 2, ease_in_frames: 5, ease_out_frames: 6, index: 0, source_start_frame: 0,
      volume: 0.456, duck_db: 0, fade_in_frames: 0, fade_out_frames: 9 },
      from_frame: 0, from_subtitle: { edge: "start", delay_frames: 2 },
      from_edit: { index: 1, edge: "end", delay_frames: 3 }, duration_frames: 0 },
  ];
  const draft = projectActivity({ executed: true, name: "edit_project_composition", args: { id: 7, edits } }, true);
  assert.deepEqual(draft.changes.map(change => change.label), [
    "调整切点转场 · 定格主轨第 0 帧 · 闪白 · 取消强调 · 取消动效",
    "调整局部强调 · 指示箭头 · 目标 (0, 1) · 移除说明 · 清除关键帧 · 弹入",
    "调整主轨片段 · 2 倍 · 推近 5 帧 · 拉回 6 帧 · 移至第 1 段 · 素材入点 0 帧 · 音量 46% · 关闭对白避让 · 淡入 0 帧 · 淡出 9 帧" +
      " · 起始帧 0 · 对白开始时 · 延迟 2 帧 · 跟随第 2 项结束 · 延迟 3 帧 · 时长 0 帧",
  ]);
});

test("invalid scenes fall back to edits without filtering missing items or shifting targets", async () => {
  const { projectActivity } = await loadActivity();
  const call = { executed: true, name: "edit_project_composition", writeReceipt: { edited_ids: ["a", 4, "c"] } };
  const args = { id: 7, explain: { scenes: "invalid" }, graphic_template: "constructor", edits: [
    null,
    { op: "unknown", item: { kind: "unknown", shape: "constructor", animation: "unknown" },
      from_edit: { index: 1.5, delay_frames: 4 } },
    { op: "add", item: { kind: "callout", preset: "unknown", position: { x: "0", y: 1 }, keyframes: "bad" } },
  ] };
  assert.deepEqual(projectActivity({ ...call, args }, false).changes, [
    { label: "调整时间轴元素", target: "a" },
    { label: "调整时间轴元素 · 延迟 4 帧", target: undefined },
    { label: "添加局部强调", target: "c" },
  ]);
  assert.deepEqual(projectActivity({ ...call, args: { ...args, edits: "invalid" } }, false).changes, []);
});

test("callout previews name the editable sticker and distinguish default pop from a still", async () => {
  const { projectActivity } = await loadActivity();
  const edits = callouts.map(({ preset }, i) => ({
    op: "add", from_frame: i * 30, duration_frames: 30,
    item: { kind: "callout", preset, position: { x: 600, y: 440 }, animation: [undefined, "rise", "none"][i] },
  }));
  const draft = projectActivity({ executed: true, name: "edit_project_composition", args: { id: 7, edits } },
    false, { editedIds: ["one", "two", "three"] });
  assert.match(draft.changes[0].label, /添加局部强调.*四角标.*目标 \(600, 440\).*弹入/);
  assert.match(draft.changes[1].label, /手绘圈.*上浮/);
  assert.match(draft.changes[2].label, /指示箭头.*静止/);
  assert.equal(draft.changes[2].target, "three");
});

test("the editor follows independent operations in any order without inferring stages", async () => {
  const { projectActivity } = await loadActivity();
  let current = null;
  const advance = (name, args, meta = {}, preview) => {
    const call = { name, args, executed: true, id: name, ...meta };
    const started = projectActivity(call, true, undefined, current);
    current = projectActivity(call, false, preview, started);
    return current;
  };
  const id = 29;
  const banner = { id, comment_ids: ["verified"], dry_run: false };
  const saved = advance("highlight_danmu", banner, { writeReceipt: { id, edited_ids: ["line"] }, review: { cuts: 0 } });
  assert.equal(saved.operation, "突出观众弹幕");
  assert.equal(saved.review.cuts, 0);
  assert.equal(saved.changes[0].target, "line");
  assert.equal(advance("preview_project_frames", { id, frames: [70] }).phase, "inspected");
  assert.equal(advance("prepare_rough_subtitles", { id }, { writeReceipt: {
    id, visible_cues: 6, local_cues: 5, missing_material_ids: [42],
  } }).phase, "saved");
  assert.match(current.changes[0].label, /6 条可见字幕.*本地识别 5 条.*1 个素材/);
  assert.equal(projectActivity({ name: "get_project_composition", args: { id: 30 }, executed: true }, true, undefined, current), null);
  assert.equal(advance("analyze_material_rhythm", { id }).phase, "inspected");
  const cut = { id, mode: "remove", ranges: [{ from_frame: 60, duration_frames: 90 }] };
  const preview = { timeline: "draft", editedIds: ["c1", "c2"] };
  assert.equal(advance("cut_project_ranges", cut, {}, preview).phase, "preview");
  assert.deepEqual(current.changes.map(c => c.target), ["c1", "c2"]);
  assert.equal(advance("cut_project_ranges", { ...cut, dry_run: false }, { writeReceipt: { id, edited_ids: ["a", "b"] } }).phase, "saved");
  assert.deepEqual(current.changes.map(c => c.target), ["a", "b"]);
  assert.equal(current.preview, undefined);
  assert.equal(advance("get_project_composition", { id }, { review: { cuts: 1 } }).review.cuts, 1);
  assert.match(advance("preview_project_frames", { id }, { inspection: {
    frames: [1,2,3], page: 0, totalPages: 2, revision: "other",
  } }).operation, /连续抽查 1\/2 页 · 3 帧/);
  assert.equal(current.review, undefined);
  assert.equal(advance("cut_project_ranges", cut, {}, preview).phase, "preview");
  assert.equal(current.review, undefined);
});

test("custom style is user context only and the original conversation is unchanged", async () => {
  let request;
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": await loadLibModule("agent/messages"),
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": { streamAgentChat: async value => { request = value; return final; } },
  });
  const history = [{ kind: "human", content: "之前" }, { kind: "human", content: "剪一条" }];
  await agentChat(history, () => {}, { style: "custom", note: "保留笑声", graphicTemplate: "punch" });
  assert.equal(request.clipStyle, "custom");
  assert.equal(request.graphicTemplate, "punch");
  assert.equal(request.messages[0].content, "之前");
  assert.match(request.messages[1].content, /保留笑声/);
  assert.equal(history[1].content, "剪一条");
  await agentChat(history, () => {}, { style: "highlight", note: "保留笑声" });
  assert.equal(request.graphicTemplate, undefined);
  assert.equal(request.messages[1].content, "剪一条");
});

test("subtitle imports distinguish new cues from replaced drafts and focus the selected clip", async () => {
  const { projectActivity } = await loadActivity();
  const call = { id: "import", name: "import_project_subtitles", executed: true, args: { id: 5, clip_id: "cut" } };
  assert.equal(projectActivity(call, true).changes[0].label, "导入素材字幕到切片");
  const completed = imported_cues => projectActivity({ ...call, writeReceipt: { project_id: 5, imported_cues } }, false);
  assert.equal(completed(2).phase, "saved");
  assert.deepEqual(completed(2).changes, [{ label: "导入 2 条素材字幕", target: "cut" }]);
  assert.equal(completed(0).changes[0].label, "没有新增字幕");
  assert.equal(completed(0).changes[0].target, undefined);
  const replaced = projectActivity({ ...call, writeReceipt: { imported_cues: 5, replaced_local_cues: 3 } }, false);
  assert.deepEqual(replaced.changes, [{ label: "导入 5 条素材字幕 · 替换 3 条未修改的离线草稿", target: "cut" }]);
});

test("only completed dry runs supply a temporary timeline; saved edits focus the real IDs in request order", async () => {
  const { projectActivity } = await loadActivity();
  const args = { id: 5, edits: [
    { op: "add", item: { kind: "subtitle", text: "通关" }, from_frame: 15, duration_frames: 30 },
    { op: "remove", id: "old" },
    { op: "update", id: "sound", item: { kind: "audio", volume: 0.5 } },
  ] };
  const call = { name: "edit_project_composition", id: "edit", executed: true, args };
  const preview = { timeline: "only for this frame", editedIds: ["temp", "old", "sound"] };
  assert.equal(projectActivity(call, true, preview).preview, undefined);
  const draft = projectActivity(call, false, preview);
  assert.equal(draft.phase, "preview");
  assert.equal(draft.preview, preview.timeline);
  assert.deepEqual(draft.changes.map(change => change.target), ["temp", undefined, "sound"]);
  assert.match(draft.changes[0].label, /添加字幕.*通关.*15.*30/);
  assert.match(draft.changes[2].label, /音量 50%/);
  const saved = projectActivity({ ...call, args: { ...args, dry_run: false },
    writeReceipt: { id: 5, edited_ids: ["real", "old", "sound"] } }, false, preview);
  assert.equal(saved.phase, "saved");
  assert.equal(saved.preview, undefined);
  assert.equal(saved.changes[0].target, "real");
  const failed = projectActivity({ ...call, error: "stale" }, false, preview);
  assert.equal(failed.phase, "failed");
  assert.equal(failed.preview, undefined);
});

test("a project subtitle style is not a timed item and does not consume an edited ID", async () => {
  const { projectActivity } = await loadActivity();
  const args = { id: 5, subtitle_style: { font_size: 72 } };
  const call = { name: "edit_project_composition", id: "edit", executed: true, args };
  const style = { label: "调整工程字幕样式" };
  assert.deepEqual(projectActivity(call, false).changes, [style]);
  const edits = [{ op: "add", item: { kind: "text" } }];
  assert.deepEqual(projectActivity({ ...call, args: { ...args, edits } }, false,
    { timeline: "draft", editedIds: ["title"] }).changes, [{ label: "添加文字", target: "title" }, style]);
});

test("cuts wait for their own task's product, including the success-before-metadata race", async () => {
  const { projectActivity, projectTaskResult } = await loadActivity();
  const call = { name: "generate_materials", id: "cut", executed: true, args: { create_project: true },
    writeReceipt: { task_id: "job" } };
  assert.equal(projectActivity({ ...call, writeReceipt: { project_id: 22 } }, false).projectId, 22);
  const pending = projectActivity(call, false);
  assert.equal(pending.taskId, "job");
  const row = { id: "job", status: "success", metadata: '{"result":{"project_id":77}}' };
  assert.equal(projectTaskResult(pending, { ...row, id: "another" }), null);
  assert.equal(projectTaskResult(pending, { ...row, metadata: "{}" }), null);
  assert.equal(projectTaskResult(pending, { ...row, status: "processing" }), null);
  assert.equal(projectTaskResult(pending, { ...row, status: "cancelled" }).phase, "failed");
  const done = projectTaskResult(pending, row);
  assert.equal(done.projectId, 77);
  assert.equal(done.taskId, undefined);
  assert.equal(done.phase, "saved");
});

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

test("restoring an offline choice keeps the original cloud request paired with an explicit decline", async () => {
  const messages = await loadLibModule("agent/messages");
  let sent;
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": messages,
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": { streamAgentChat: async request => { sent = request.messages; return final; } },
  });
  const call = { id: "batch", name: "transcribe_project_materials",
    args: { id: 17, material_ids: [8], service: "moss", duration_seconds: 30, revision: "r1" } };
  const content = JSON.stringify({ offline_only: true, cloud_declined: true, result: { local_cues: 4 } });
  const history = messages.deserializeMessages([
    { kind: "assistant", content: "", toolCalls: [{ ...call, executed: false }] },
    { kind: "tool", name: call.name, toolCallId: call.id, resolution: "offline", content },
  ]);
  assert.equal(history[1].resolution, "offline");
  await agentChat(history, () => {});
  assert.deepEqual(sent[0].toolCalls, [call]);
  assert.deepEqual(sent[1], { role: "tool", toolCallId: call.id, content });
});

test("after an interrupted turn, resume from saved write receipts without replaying tools or errors", async () => {
  const messages = await loadLibModule("agent/messages");
  const calls = [
    { id: "1", name: "get_upload", executed: true, args: { id: 1 } },
    { id: "2", name: "generate_materials", executed: true, args: { cover: "image bytes" },
      writeReceipt: { task_id: "cut", status: "processing" } },
    { id: "3", name: "create_project", executed: true, args: { material_ids: [5] },
      writeReceipt: { project_id: 42 } },
    { id: "4", name: "edit_project_composition", executed: true, error: "stale revision" },
  ];
  const requests = [];
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": messages,
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": { streamAgentChat: async request => {
      requests.push(JSON.parse(JSON.stringify(request)));
      return { error: "turn limit", toolCalls: calls };
    } },
  });
  const user = { kind: "human", content: "剪辑", attachments: [] };
  const failure = await agentChat([user], () => {});
  const resume = { ...user, content: "继续" };
  for (const interrupted of [failure, { kind: "assistant", content: "断开", isError: true, toolCalls: calls }]) {
    await agentChat(messages.deserializeMessages([user, interrupted, resume]), () => {});
    const history = requests.at(-1).messages;
    assert.deepEqual(history.map(m => m.role), ["user", "assistant", "user"]);
    assert.deepEqual(history[1].toolCalls, []);
    assert.match(history[1].content, /generate_materials.*"task_id":"cut".*processing.*create_project.*"project_id":42/);
    assert.doesNotMatch(history[1].content, /image bytes|turn limit|断开|get_upload|edit_project_composition/);
  }
  await agentChat([user, { ...failure, toolCalls: [calls[0], calls[3]] }, resume], () => {});
  assert.deepEqual(requests.at(-1).messages.map(m => m.role), ["user", "user"]);
});

test("cloud subtitle consent retains project receipts without replaying writes or live progress", async () => {
  let sent;
  const { agentChat } = await loadLibModule("agent/agent", [], {
    "./messages": await loadLibModule("agent/messages"),
    "./attachments": { protocolPartsFromAttachments: () => [] },
    "./stream": { streamAgentChat: async request => { sent = request.messages; return final; } },
  });
  await agentChat([
    { kind: "human", content: "剪一条", attachments: [] },
    { kind: "assistant", content: "需要转写短素材", toolCalls: [
      { id: "a", name: "generate_materials", executed: true, args: { cover: "private" },
        progress: "running", writeReceipt: { project_id: 28, material_ids: [130] } },
      { id: "b", name: "generate_video_subtitle", executed: false, args: { id: 130 } },
    ] },
    { kind: "tool", toolCallId: "b", content: '{"task_id":"voice","status":"processing"}' },
  ], () => {});
  assert.equal(sent[1].toolCalls.length, 1);
  assert.equal(sent[1].toolCalls[0].id, "b");
  assert.match(sent[1].content, /需要转写短素材.*\n.*"project_id":28/);
  assert.doesNotMatch(JSON.stringify(sent), /private|running/);
  assert.equal(sent[2].toolCallId, "b");
});
