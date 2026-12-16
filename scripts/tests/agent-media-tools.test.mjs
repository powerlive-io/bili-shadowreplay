import assert from "node:assert/strict";
import { test } from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

async function fixture(result = "completed") {
  const calls = [];
  const tools = await loadLibModule("agent/tools", [], {
    "../invoker": { invoke: async (command, args) => {
      calls.push({ command, args });
      return result;
    } },
    "./messages": await loadLibModule("agent/messages"),
  });
  return { invoke: tools.invokeToolByName, calls };
}

test("approved tools use one fixed command, never a model-selected API route", async () => {
  const f = await fixture();
  for (const name of ["generate_video_subtitle", "update_project_info", "generic_ffmpeg_command", "__proto__"]) {
    await f.invoke(name, { id: 42 });
    const { command, args } = f.calls.at(-1);
    assert.equal(command, "confirm_agent_tool");
    assert.equal(args.name, name);
    assert.equal(args.args.id, 42);
  }
  assert.equal(f.calls.length, 4);
});

test("media and project confirmations preserve nested options and the backend result", async () => {
  const result = { response: { timestamps: [0] }, parts: [{ type: "image", data: "AA==" }] };
  const f = await fixture(result);
  assert.equal(await f.invoke("extract_video_frames", { videoId: 42 }), result);
  const settings = { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" };
  await f.invoke("encode_video_subtitle", { id: 42, srt_style: "", renderSettings: settings });
  await f.invoke("merge_videos", {
    videoIds: [42, 43], outputTitle: "Joined", outputNote: "", transition: "fade", renderSettings: settings,
  });
  await f.invoke("set_project_clips", { id: 9, clips: [{ clipId: "a", materialId: 42, start: 0 }] });
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls.map(c => c.args.args))), [
    { video_id: 42 },
    { id: 42, srt_style: "", render_settings: settings },
    { video_ids: [42, 43], output_title: "Joined", output_note: "", transition: "fade", render_settings: settings },
    { id: 9, clips: [{ clip_id: "a", material_id: 42, start: 0 }] },
  ]);
});

test("argument keys stay data and canonical names win throughout nested parameters", async () => {
  const source = `{"clipRangeParams": {
    "__proto__": {"title": "inherited"}, "Title": "explicit", "Constructor": "metadata",
    "roomId": "alias", "room_id": "canonical",
    "ranges": [{"__proto__": {"start": 99}, "Start": 1, "End": 2}, {"Start": 4, "start": 3, "End": 5}]
  }}`;
  for (const args of [source, JSON.parse(source)]) {
    const f = await fixture();
    await f.invoke("clip_range", args);
    const params = f.calls[0].args.args.clip_range_params;
    assert.deepEqual(JSON.parse(JSON.stringify(params)), {
      ["__proto__"]: { title: "inherited" },
      title: "explicit",
      constructor: "metadata",
      room_id: "canonical",
      ranges: [{ ["__proto__"]: { start: 99 }, start: 1, end: 2 }, { start: 3, end: 5 }],
    });
    assert.equal(Object.getPrototypeOf(params.ranges[0]), Object.getPrototypeOf(params));
  }
});
