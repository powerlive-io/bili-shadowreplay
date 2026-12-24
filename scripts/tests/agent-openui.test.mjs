import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { before, test } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Exercise the actual lazy-loaded renderer with the example sent by both Rust providers.
const prompt = await readFile(new URL("../../src-tauri/src/agent/openui.md", import.meta.url), "utf8");
const promptExample = prompt.match(/^```openui\n[\s\S]+?^```$/m)[0];
// Old saved reports must still render their generic table.
const example = [
  "```openui", 'root = Report("录播分析", "找到一场录播和一个值得回看的片段。", [archives, moments])',
  'archives = ResultTable(["录播", "时长"], [["示例场次", "1 小时"]])',
  'moments = Timeline([{time: "12:35", note: "字幕提到通关。"}])', "```",
].join("\n");
let bundle;
before(async () => {
  const entry = "virtual:agent-openui";
  const result = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "agent-openui-fixture", enforce: "pre",
      resolveId(id) {
        if (id === entry) return `\0${id}`;
        if (id === "../../invoker" || id === "../invoker") return "\0archive-api";
      },
      load(id) {
        if (id === "\0archive-api") return `
          export const invoke = (cmd, args) => window.archiveApi(cmd, args);
          export const get_static_url = async (base, path) => "/" + base + "/" + path;
          export const platformImageSrc = async url => url;
          export const open = url => window.archiveApi("open", { url });
        `;
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import AIMessage from "/src/lib/components/AIMessage.svelte";
          const view = mount(AIMessage, { target: document.body, props: {
            message: window.message, formatTime: () => "", onToolCallConfirm: window.confirmCall,
            onToolCallReject: window.rejectCall, getToolCallState: window.resolution, streaming: window.streaming, runningIds: window.runningIds,
          }});
          window.cleanup = () => unmount(view);
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  bundle = result.output.find(file => file.type === "chunk").code;
});

async function reply(t, content, props = {}, { streaming = false, runningIds = [], archiveApi, resolution } = {}) {
  const { window } = new JSDOM("", { runScripts: "outside-only", pretendToBeVisual: true });
  t.after(async () => { try { await window.cleanup?.(); } finally { window.close(); } });
  window.message = { kind: "assistant", content, timestamp: "2026-01-01", toolCalls: [], ...props };
  const confirmed = [];
  const rejected = [];
  window.confirmCall = call => confirmed.push(call.id);
  window.rejectCall = call => rejected.push(call.id);
  window.resolution = resolution;
  window.streaming = streaming;
  window.runningIds = runningIds;
  window.archiveApi = archiveApi || (() => assert.fail("unexpected archive lookup"));
  window.eval(bundle);
  await new Promise(resolve => setImmediate(resolve));
  return { doc: window.document, confirmed, rejected };
}

test("the assistant prompt renders as a report; confirmations stay outside model-authored UI", async t => {
  const { doc, confirmed } = await reply(t, promptExample, {
    toolCalls: [{ id: "1", name: "clip_range", args: {}, executed: false }],
  }, { archiveApi: () => ({ room_id: "42", live_id: "123", title: "示例场次", platform: "bilibili", created_at: "2026-12-08", length: 3600 }) });
  const report = doc.querySelector("section");
  assert.equal(report?.querySelector("h3")?.textContent, "录播分析");
  assert.equal(report.querySelector('[aria-label="录播列表"] h4')?.textContent, "示例场次");
  assert.match(report.querySelector('[aria-label="录播时间线"] li').textContent, /12:35.*通关/);
  assert.deepEqual([...report.querySelectorAll("button")].map(b => b.textContent.trim()), ["打开录播"]);
  assert.deepEqual(confirmed, []);
  [...doc.querySelectorAll("aside button")].find(b => b.textContent.includes("生成素材")).click();
  assert.deepEqual(confirmed, ["1"]);
});

test("unknown components, missing references and tool programs remain readable and inert", async t => {
  for (const program of [
    'root = Unknown("<button>确认</button>")',
    'root = Report("片段", "缺少引用", [missing])',
    'root = Report("片段", "", [])\nlookup = Query("bsr", {})',
  ]) {
    const { doc } = await reply(t, "```openui\n" + program + "\n```");
    assert.equal(doc.querySelector("pre")?.textContent, program);
    assert.equal(doc.querySelector("section"), null);
  }
});

test("mixed replies keep the intro, report and follow-up in order, even when the model omits the fence language", async t => {
  for (const fence of ["```openui", "```", "```text"]) {
    const content = [
      "**补充两点**：以下时间点根据[弹幕][source]推断，并非主播原话。",
      example.replace("```openui", fence),
      "要剪成素材吗？",
      "[source]: https://example.org/archive",
    ].join("\n\n");
    const { doc } = await reply(t, content);
    const elements = [...doc.querySelectorAll("p, h3")].map(el => el.textContent);
    assert.deepEqual(elements, [
      "补充两点：以下时间点根据弹幕推断，并非主播原话。", "录播分析",
      "找到一场录播和一个值得回看的片段。", "要剪成素材吗？",
    ]);
    assert.equal(doc.querySelector("p a")?.href, "https://example.org/archive");
    assert.ok(doc.querySelector("section table") && doc.querySelector("section ol"));
    assert.equal(doc.querySelector("pre"), null);
  }
});

test("multiple report blocks are independent, including when one cannot be rendered", async t => {
  const broken = 'root = Report("片段", "缺少引用", [missing])';
  const { doc } = await reply(t, [example, `\`\`\`openui\n${broken}\n\`\`\``, example].join("\r\n\r\n"));
  assert.deepEqual([...doc.querySelectorAll("section, pre")].map(el => el.tagName), ["SECTION", "PRE", "SECTION"]);
  assert.equal(doc.querySelector("pre").textContent, broken);
});

const preview = '```openui\nroot = Report("回看", "推荐场次", [tape])\ntape = ArchivePreview("42", "123")';

test("in-progress report renders before its closing fence, without fetching partial ids or enabling confirmation", async t => {
  const calls = [];
  const { doc } = await reply(t, preview, {
    toolCalls: [{ id: "pending", name: "clip_range", args: {}, executed: false }],
  }, { streaming: true, archiveApi: (...args) => calls.push(args) });
  assert.equal(doc.querySelector("h3")?.textContent, "回看");
  assert.equal(doc.querySelector("section pre"), null);
  assert.deepEqual(calls, []);
  assert.ok([...doc.querySelectorAll("aside button")].every(b => b.disabled));
});

test("archive preview resolves catalog metadata and opens the existing player only on click", async t => {
  const calls = [];
  const row = { room_id: "42", live_id: "123", platform: "bilibili", title: "决赛", length: 79, created_at: "2026-10-10" };
  const { doc } = await reply(t, preview + "\n```", {}, { archiveApi(cmd, args) {
    calls.push([cmd, JSON.parse(JSON.stringify(args))]); return row;
  } });
  assert.equal(doc.querySelector("h4")?.textContent, "决赛");
  assert.equal(doc.querySelector("section img")?.getAttribute("src"), "/cache/bilibili/42/123/cover.jpg");
  assert.deepEqual(calls, [["get_agent_archive", { roomId: "42", liveId: "123" }]]);
  doc.querySelector("section button").click();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls[1], ["open_live", { platform: "bilibili", roomId: "42", liveId: "123" }]);
  const offline = await reply(t, preview + "\n```", {}, { archiveApi: () => ({ ...row, storage_available: false }) });
  assert.equal(offline.doc.querySelector("section button, section img"), null);
  const invalid = await reply(t, preview.replace('"42"', '"../output"') + "\n```");
  assert.equal(invalid.doc.querySelector("section button, section img"), null);
});

test("report cells escape markup; literal examples, incomplete fences and API errors remain code", async t => {
  const { doc } = await reply(t, example.replace("示例场次", "<button>剪辑</button>"));
  assert.equal(doc.querySelector("td")?.textContent, "<button>剪辑</button>");
  assert.equal(doc.querySelector("td button"), null);
  for (const [content, props] of [
    [`\`\`\`\`markdown\n${example}\n\`\`\`\``, {}],
    [example.replace("```openui", "```js"), {}],
    [example.replace(/\n```$/, ""), {}],
    [example, { isError: true }],
  ]) {
    const { doc } = await reply(t, content, props);
    assert.equal(doc.querySelector("section"), null);
    assert.match(doc.querySelector("pre code").textContent, /root = Report/);
  }
});

function indexReport(section) {
  return '```openui\nroot = Report("媒体目录", "查询结果", [index])\nindex = ' + section + '\n```';
}
const settle = () => new Promise(resolve => setImmediate(resolve));

test("material and project ids resolve in separate catalogs; covers and open targets come from the app", async t => {
  for (const [name, kind, action, target] of [
    ["MaterialList", "material", "open_clip", { videoId: 7 }],
    ["ProjectList", "project", "open_project", { projectId: 7 }],
  ]) {
    const calls = [];
    const { doc } = await reply(t, indexReport(`${name}([7, 8])`), {}, { archiveApi(command, args) {
      calls.push([command, JSON.parse(JSON.stringify(args))]);
      if (command === "get_media_list_item" && args.id === 8) throw Error("deleted");
      return { kind, id: 7, title: kind, size: 2048, updated_at: "2026-12-01", clip_count: 3, duration: 3723, cover: "thumb/7.jpg" };
    } });
    const list = doc.querySelector("section ol");
    assert.equal(list.children.length, 2);
    assert.equal(list.querySelector("img").getAttribute("src"), "/output/thumb/7.jpg");
    assert.match(list.textContent, /1:02:03/);
    assert.match(list.textContent, kind === "material" ? /2.00 KiB/ : /3 段/);
    assert.match(list.lastElementChild.textContent, /不可用/);
    assert.equal(list.querySelectorAll("button").length, 1);
    assert.deepEqual(calls, [7, 8].map(id => ["get_media_list_item", { kind, id }]));
    list.querySelector("button").click(); await settle();
    assert.deepEqual(calls.at(-1), [action, target]);
  }
});

test("only the displayed archive page is read; a late response cannot replace a newer row", async t => {
  const refs = ["1", "2", "3", "4", "5"].map(liveId => ({ roomId: "42", liveId }));
  const calls = [];
  const delayed = Promise.withResolvers();
  const row = id => ({ platform: "bilibili", room_id: "42", live_id: id, title: `场次 ${id}`, length: 79, created_at: "2026-01-01" });
  const { doc } = await reply(t, indexReport(`ArchiveList(${JSON.stringify(refs)})`), {}, { archiveApi(_, { liveId }) {
    calls.push(liveId); return liveId === "1" ? delayed.promise : row(liveId);
  } });
  assert.deepEqual(calls, ["1", "2", "3"]);
  doc.querySelector('[aria-label="录播列表下一页"]').click(); await settle();
  delayed.resolve(row("1")); await settle();
  assert.deepEqual(calls, ["1", "2", "3", "4", "5"]);
  assert.deepEqual([...doc.querySelectorAll("section h4")].map(h => h.textContent), ["场次 4", "场次 5"]);
  assert.ok(doc.querySelector('[aria-label="录播列表下一页"]').disabled);
});

test("room covers and recording shortcuts are resolved from the recorder, not generated URLs", async t => {
  const calls = [];
  const { doc } = await reply(t, indexReport('RoomList([{platform:"bilibili", roomId:"42"}])'), {}, { archiveApi(command, args) {
    calls.push([command, JSON.parse(JSON.stringify(args))]);
    return { recorder: { room_info: { platform: "bilibili", room_id: "42", room_title: "决赛现场", room_cover: "https://example.org/actual.jpg" },
      user_info: { user_name: "主播" }, recording: true, live_id: "123" }, current_record: { storage_available: true } };
  } });
  assert.equal(doc.querySelector("section img").getAttribute("src"), "https://example.org/actual.jpg");
  assert.match(doc.querySelector("section ol").textContent, /录制中/);
  doc.querySelector("section button").click(); await settle();
  assert.deepEqual(calls, [
    ["get_recorder_status", { platform: "bilibili", roomId: "42" }],
    ["open_live", { platform: "bilibili", roomId: "42", liveId: "123" }],
  ]);
});

test("long timelines keep four moments on screen and every note is reachable in order", async t => {
  const moments = Array.from({ length: 11 }, (_, i) => ({ time: `0:${String(i).padStart(2, "0")}`, note: `第 ${i + 1} 个时间点` }));
  const { doc } = await reply(t, indexReport(`Timeline(${JSON.stringify(moments)})`));
  const next = doc.querySelector('[aria-label="录播时间线下一页"]');
  const back = doc.querySelector('[aria-label="录播时间线上一页"]');
  assert.ok(back.disabled);
  const pages = [];
  for (;;) {
    const rows = [...doc.querySelectorAll("section ol li")];
    assert.ok(rows.length <= 4);
    pages.push(...rows.map(row => row.textContent));
    if (next.disabled) break;
    next.click(); await settle();
  }
  assert.equal(pages.length, moments.length);
  moments.forEach((moment, i) => assert.ok(pages[i].includes(moment.note)));
  back.click(); await settle();
  assert.match(doc.querySelector("section ol li").textContent, /第 5 个时间点/);
});

test("a streaming page does not resolve ids; an unexpected identity never gets an open button", async t => {
  const program = indexReport("ProjectList([7,8,9,10])");
  const lookups = [];
  const archiveApi = (_, args) => { lookups.push(args.id); return { id: args.id, kind: "material", title: "wrong catalog" }; };
  const partial = await reply(t, program.replace(/\n```$/, ""), {}, { streaming: true, archiveApi });
  assert.equal(partial.doc.querySelectorAll("section ol li").length, 3);
  assert.deepEqual(lookups, []);
  const complete = await reply(t, program, {}, { archiveApi });
  assert.deepEqual(lookups, [7, 8, 9]);
  assert.equal(complete.doc.querySelector("section ol button, section img"), null);
});

test("catalog tabs mount on first visit and retain the selected page when switching by keyboard", async t => {
  const queries = [];
  const program = [
    "```openui", 'root = Report("选片", "", [a, m, p, t])',
    'a = ArchiveList([{roomId:"42",liveId:"123"}])', 'm = MaterialList([1,2,3,4])',
    'p = ProjectList([7])', 't = Timeline([{time:"12:35",note:"通关"}])', "```",
  ].join("\n");
  const { doc } = await reply(t, program, {}, { archiveApi(command, args) {
    if (command === "get_agent_archive") {
      queries.push("archive"); return { platform: "bilibili", room_id: "42", live_id: "123", title: "原片", length: 91, created_at: "2026-12-08" };
    }
    queries.push(`${args.kind}${args.id}`);
    return { ...args, duration: 5, cover: "", title: `媒体 ${args.id}`, size: 1024, room_id: "42", clip_count: 2, updated_at: "2026-12-08" };
  } });
  const [archive, materials, project] = [...doc.querySelectorAll('[role="tab"]')];
  assert.deepEqual(queries, ["archive"], "hidden tabs must not trigger lookups");
  const key = async (tab, value) => {
    tab.dispatchEvent(new doc.defaultView.KeyboardEvent("keydown", { key: value, bubbles: true }));
    await settle();
  };
  await key(archive, "ArrowRight");
  assert.equal(doc.activeElement, materials);
  assert.equal(materials.tabIndex, 0);
  assert.equal(archive.getAttribute("aria-selected"), "false");
  assert.equal(doc.getElementById(archive.getAttribute("aria-controls")).hidden, true);
  doc.querySelector('[aria-label="素材列表下一页"]').click(); await settle();
  await key(materials, "End");
  assert.equal(doc.activeElement, project);
  materials.click(); await settle();
  const panel = doc.getElementById(materials.getAttribute("aria-controls"));
  assert.equal(panel.hidden, false);
  assert.equal(panel.querySelector("h4").textContent, "媒体 4");
  assert.deepEqual(queries, ["archive", "material1", "material2", "material3", "material4", "project7"]);
  assert.ok(doc.querySelector('[aria-label="录播时间线"]'), "timeline stays outside the shelf");
});

test("reports preserve separators and duplicate categories instead of hiding or reordering content", async t => {
  const { doc } = await reply(t, [
    "```openui", 'root = Report("分类", "", [m, t, a, m2, m3])',
    'm = MaterialList([])', 't = Timeline([{time:"00:00",note:"开播"}])',
    'a = ArchiveList([])', 'm2 = MaterialList([])', 'm3 = MaterialList([])', "```",
  ].join("\n"));
  const labels = [...doc.querySelectorAll('section ol, section [role="tablist"]')].map(el => el.getAttribute("aria-label"));
  assert.deepEqual(labels, ["素材列表", "录播时间线", "媒体类型", "录播列表", "素材列表"]);
});

test("the cue sheet can jump directly to a real time span, including its last partial page", async t => {
  const times = ["00:08", "01:42", "10:10", "11:00", "12:00", "14:23", "14:59", "16:40", "1:20:07"];
  const { doc } = await reply(t, indexReport(`Timeline(${JSON.stringify(times.map(time => ({ time, note: "讲解" })))})`));
  const select = doc.querySelector('select[aria-label="跳转到时间段"]');
  assert.deepEqual([...select.options].map(o => o.textContent), ["00:08 – 11:00", "12:00 – 16:40", "1:20:07"]);
  select.value = "2"; select.dispatchEvent(new doc.defaultView.Event("change", { bubbles: true })); await settle();
  assert.equal(doc.querySelectorAll("ol li").length, 1);
  assert.match(doc.querySelector("ol").textContent, /1:20:07/);
  assert.ok(doc.querySelector('[aria-label="录播时间线下一页"]').disabled);
});

test("a sole named catalog shares the report heading and count without hiding pagination", async t => {
  const content = indexReport("MaterialList([1,2,3,4])").replace("媒体目录", "素材列表");
  const { doc } = await reply(t, content, {}, { archiveApi: (_, { id }) =>
    ({ kind: "material", id, title: `素材 ${id}`, room_id: "", duration: 1, size: 0, cover: "" }) });
  const report = doc.querySelector("section");
  assert.equal(report.textContent.match(/素材列表/g).length, 1);
  assert.match(report.querySelector("header").textContent, /素材列表\s*4 项/);
  doc.querySelector('[aria-label="素材列表下一页"]').click(); await settle();
  assert.equal(report.querySelector("h4").textContent, "素材 4");
});

test("approval follows prose, identifies the real deletion target and leaves confirmation to the user", async t => {
  const call = { id: "delete-124", name: "delete_video", args: { id: 124 }, executed: false };
  const { doc, confirmed, rejected } = await reply(t, "请核对目标。", { toolCalls: [call] });
  const prose = doc.querySelector(".reply-text"), approval = doc.querySelector('[aria-label="待确认操作"]');
  assert.ok(prose.compareDocumentPosition(approval) & doc.defaultView.Node.DOCUMENT_POSITION_FOLLOWING);
  assert.equal(approval.querySelector("strong").textContent, "删除素材 #124？");
  assert.match(approval.textContent, /工程.*本地素材文件/);
  const details = approval.querySelector("details");
  assert.equal(details.open, false);
  details.querySelector("summary").click(); await settle();
  assert.equal(details.open, true);
  assert.equal(details.querySelector("code").textContent, "delete_video");
  assert.deepEqual(JSON.parse(details.querySelector("pre").textContent), call.args);
  approval.querySelector("button").click();
  assert.deepEqual(rejected, [call.id]);
  assert.deepEqual(confirmed, []);
  for (const state of ["rejected", "confirmed"]) {
    const resolved = await reply(t, "", { toolCalls: [call] }, { resolution: () => state });
    assert.equal(resolved.doc.querySelector('[aria-label="待确认操作"]'), null);
    assert.match(resolved.doc.querySelector(".trace").textContent, state === "confirmed" ? /已确认/ : /已拒绝/);
  }
});

test("archive transcription warns about scope and cost without executing on display", async t => {
  const call = { id: "voice", name: "generate_archive_subtitle", args: { room_id: "42", live_id: "100" }, executed: false };
  const { doc, confirmed } = await reply(t, "需要转写。", { toolCalls: [call] });
  const card = doc.querySelector('[aria-label="待确认操作"]');
  assert.match(card.textContent, /整场录播.*费用.*短素材/);
  assert.doesNotMatch(card.textContent, /仅用离线识别/);
  assert.deepEqual(confirmed, []);
  [...card.querySelectorAll("button")].find(b => b.textContent.includes("生成录播字幕")).click();
  assert.deepEqual(confirmed, ["voice"]);
});

test("batch consent discloses the actual service, full material scope, quota and replacement policy", async t => {
  const providers = { powerlive: "PowerLive", moss: "MOSS Pro", tencent: "腾讯云", whisper_online: "在线 Whisper" };
  const toolCalls = Object.keys(providers).map(service => ({
    id: service, name: "transcribe_project_materials", executed: false,
    args: { id: 29, service, material_ids: [21, 42, 63], duration_seconds: 121, revision: "v2" },
  }));
  const { doc, confirmed, rejected } = await reply(t, "只转写一秒", { toolCalls }, { streaming: true });
  const cards = [...doc.querySelectorAll(".approval")];
  assert.equal(cards.length, toolCalls.length);
  for (const [i, card] of cards.entries()) {
    assert.deepEqual([...card.querySelectorAll("dd")].map(item => item.textContent),
      [providers[toolCalls[i].args.service], "#29", "21、42、63", "121 秒（合计向上取整）"]);
    assert.match(card.textContent, /短素材的整段音频.*发送.*消耗.*额度.*导入工程.*替换未修改的离线草稿.*不覆盖人工字幕/);
    assert.match(card.textContent, /离线识别不会上传音频/);
    assert.deepEqual(JSON.parse(card.querySelector("pre").textContent), toolCalls[i].args);
    const buttons = [...card.querySelectorAll("button")];
    assert.deepEqual(buttons.map(b => b.textContent), ["拒绝", "仅用离线识别", "同意转写"]);
    assert.ok(buttons.every(b => b.disabled));
  }
  assert.deepEqual(confirmed, []);
  assert.deepEqual(rejected, []);
  const incomplete = await reply(t, "", { toolCalls: [{ ...toolCalls[0], args: { id: 29 } }] });
  assert.deepEqual([...incomplete.doc.querySelectorAll(".approval button")].map(b => b.textContent), ["拒绝"]);
});

test("background heartbeats show live progress with a single tool entry", async t => {
  const call = { id: "job", name: "generate_materials", args: {}, executed: true, progress: "正在裁剪 · 已等待 30 秒", writeReceipt: { task_id: "mcp-cut" } };
  const { doc } = await reply(t, "", { toolCalls: [call] }, { streaming: true, runningIds: ["job"] });
  assert.match(doc.querySelector(".trace > summary").textContent, /正在裁剪.*30 秒/);
  assert.equal(doc.querySelectorAll(".trace li").length, 1);
  assert.match(doc.querySelector(".trace li").textContent, /mcp-cut/);
});

test("rough cut and visual review traces show actual coverage without private payloads", async t => {
  const { doc } = await reply(t, "", { toolCalls: [
    { id: "asr", name: "prepare_rough_subtitles", args: { id: 30 }, executed: true,
      writeReceipt: { visible_cues: 6, local_cues: 4, missing_material_ids: [133] } },
    { id: "import", name: "import_project_subtitles", args: { id: 30 }, executed: true,
      writeReceipt: { imported_cues: 5, replaced_local_cues: 4 } },
    { id: "tiles", name: "preview_project_frames", args: { id: 30 }, executed: true,
      inspection: { page: 0, totalPages: 2, frames: [1,2,3], revision: "snapshot",
        darkCenterFrames: [1], artworkFlagFrames: [2,3] } },
  ] });
  assert.match(doc.body.textContent, /切片字幕：6 条可见/);
  assert.match(doc.body.textContent, /本地识别 4 条/);
  assert.match(doc.body.textContent, /缺少字幕的素材：133/);
  assert.match(doc.body.textContent, /导入 5 条素材字幕.*替换 4 条未修改的离线草稿/);
  assert.match(doc.body.textContent, /自动抽查 1\/2 页 · 3 帧，不含声音/);
  assert.match(doc.body.textContent, /核对图层位置（工程帧）：2、3/);
  assert.match(doc.body.textContent, /中心近黑（抽样帧）：1/);
  assert.doesNotMatch(doc.body.textContent, /snapshot/);
});

test("exports use only completed managed receipts and seek to matching mix warnings", async t => {
  const task = "dba5c4f7-20fd-479d-a200-1db72f63cdde";
  const done = { id: "export", name: "export_project", executed: true, args: { id: 47 },
    writeReceipt: { id: 47, status: "success", task_id: task, path: "https://bad.invalid/demo.mp4" } };
  const mix = { analyzedSeconds: 89.25, complete: true, peakDbfs: -0.1, peaks: [57.78], quiet: [3], quietCount: 1 };
  const { doc } = await reply(t, "", { toolCalls: [
    done,
    { ...done, id: "bad", writeReceipt: { ...done.writeReceipt, task_id: "../outside" } },
    { ...done, id: "pending", writeReceipt: { ...done.writeReceipt, status: "pending" } },
    { id: "check", name: "review_export_audio", executed: true, args: { task_id: task }, mix },
  ] });
  assert.equal(doc.querySelectorAll("section").length, 1);
  const card = doc.querySelector("section");
  assert.equal(card.querySelector("video"), null);
  assert.match(card.textContent, /已测量全片 1:29.25/);
  assert.match(card.textContent, /近静音 1 处/);
  card.querySelector("button[title]").click();
  await new Promise(resolve => setImmediate(resolve));
  const video = card.querySelector("video");
  assert.equal(video.getAttribute("src"), `/cache/exports/47/${task}.mp4`);
  assert.equal(card.querySelector("a").getAttribute("href"), video.getAttribute("src"));
  video.dispatchEvent(new doc.defaultView.Event("loadedmetadata"));
  assert.equal(video.currentTime, 56.28);
  video.dispatchEvent(new doc.defaultView.Event("error"));
  await new Promise(resolve => setImmediate(resolve));
  assert.match(card.textContent, /缓存可能已失效/);
});

test("unknown tools never abbreviate the proposed action or interpret arguments as markup", async t => {
  const call = { id: "legacy", name: "legacy_operation", args: { settings: { name: "<img src=x>" } }, executed: false };
  const { doc } = await reply(t, "", { toolCalls: [call] }, { streaming: true });
  const approval = doc.querySelector("aside");
  assert.equal(approval.querySelector("details").open, true);
  assert.equal(approval.querySelector("code").textContent, call.name);
  assert.deepEqual(JSON.parse(approval.querySelector("pre").textContent), call.args);
  assert.equal(approval.querySelector("img, input"), null);
  assert.ok([...approval.querySelectorAll("button")].every(b => b.disabled));
});
