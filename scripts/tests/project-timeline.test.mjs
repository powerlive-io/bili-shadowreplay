import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

async function loadModule() {
  const source = await readFile(new URL("../../src/lib/project-timeline.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context: vm.createContext({ crypto: globalThis.crypto }) });
  await module.link(() => { throw new Error("Timeline editing must have no runtime dependencies"); });
  await module.evaluate();
  return module.namespace;
}

const api = await loadModule();
// Values created inside the VM context have its own prototypes.
const plain = (value) => JSON.parse(JSON.stringify(value));

function timeline(clips, subtitles = []) {
  return { ...api.emptyTimeline(), clips, subtitles };
}

const clip = (id, material_id, start, end) => ({ id, material_id, start, end });
const sub = (id, clip_id, start, end, text = id) => ({ id, clip_id, start, end, text });

test("output settings default for old projects and merge without losing local edits", () => {
  const base = api.parseTimeline('{"clips":[{"id":"a","material_id":1,"start":0,"end":30}]}');
  assert.deepEqual(plain(base.render_settings), { codec: "hevc", priority: "speed", bitrate_kbps: 10000, resolution: "original" });
  const remote = { ...base, render_settings: { codec: "h264", priority: "quality", bitrate_kbps: 12000, resolution: "2k" } };
  const local = api.trimClip(base, "a", "end", 20, 30);
  const merged = api.mergeRemoteTimeline(local, base, remote);
  assert.equal(merged.clips[0].end, 20);
  assert.deepEqual(plain(merged.render_settings), remote.render_settings);
  assert.deepEqual(plain(api.parseTimeline(JSON.stringify(merged)).render_settings), remote.render_settings);
});

test("legacy render settings gain codec and priority without losing a chosen bitrate", () => {
  for (const quality of ["high", "balanced", "compact"]) {
    for (const bitrate_kbps of [0, 12000]) {
      const timeline = api.parseTimeline(JSON.stringify({ render_settings: { quality, bitrate_kbps } }));
      assert.deepEqual(plain(timeline.render_settings), {
        codec: "hevc",
        priority: quality === "high" ? "quality" : "speed",
        bitrate_kbps: bitrate_kbps || 10000,
        resolution: "original",
      });
    }
  }
  const explicit = { codec: "h264", priority: "speed", bitrate_kbps: 6000, resolution: "1080p" };
  assert.deepEqual(plain(api.normalizeRenderSettings({ ...explicit, quality: "high" })), explicit);
  assert.deepEqual(plain(api.normalizeRenderSettings({ codec: "h264", quality: "high", bitrate_kbps: 0 })), {
    codec: "h264", priority: "speed", bitrate_kbps: 0, resolution: "original",
  });
});

test("clips play back to back and the later clip owns a cut", () => {
  const t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  assert.deepEqual(plain(api.placeClips(t).map((p) => p.offset)), [0, 10]);
  assert.equal(api.timelineDuration(t), 15);
  assert.equal(api.clipAt(t, 9.99).clip.id, "a");
  assert.equal(api.clipAt(t, 10).clip.id, "b");
  assert.equal(api.clipAt(t, 15).clip.id, "b");
  assert.equal(api.clipAt(api.emptyTimeline(), 0), null);
});

test("preview frame navigation waits for a valid project grid and round-trips fractional rates", () => {
  for (const [duration, fps] of [[0, 30], [10, 0], [1, NaN], [Infinity, 25]]) {
    assert.equal(api.previewFrames(duration, fps), null);
  }
  for (const fps of [24, 30000 / 1001, 59.94, 60, 120]) {
    const duration = 600 / fps + 1e-12;
    const frames = api.previewFrames(duration, fps);
    assert.equal(frames.count, 600);
    assert.equal(frames.timeOf(-1), 0);
    assert.equal(frames.timeOf(600), 599 / fps);
    assert.equal(frames.at(duration), 599);
    assert.equal(frames.step(duration, -1), 599 / fps);
    assert.equal(frames.step(599 / fps, 1), 599 / fps);
    assert.equal(frames.step(0, -1), 0);
    assert.equal(frames.step(53.75 / fps, 1), 54 / fps);
    let time = 0;
    for (let frame = 1; frame < frames.count; frame++) {
      time = frames.step(time, 1);
      assert.equal(frames.at(time), frame);
      assert.equal(frames.step(time, -1), (frame - 1) / fps);
    }
  }
});

test("reveal samples the visible fraction independently of the exit opacity", () => {
  const layer = { item: { kind: "text", animation: "reveal" }, start: 0, skip: 0.2, end: 2 };
  const at = n => api.artworkPoseAt(layer, n / 30, 30);
  assert.equal(at(0).reveal, 7 / 18);
  assert.equal(at(11).reveal ?? 1, 1);
  assert.equal(at(59).opacity, 0.2);
});

test("effect stickers cannot lengthen the main track and fade on its original frame grid", () => {
  const fps = 30000 / 1001;
  const t = timeline([clip("a", 1, 2 / fps, 1)]);
  const item = { id: "fx", kind: "sticker", clip_id: "a", start: 0, duration: 8 / fps, element: { src: "effect:flash" } };
  t.tracks = [{ id: "fx-track", items: [item] }];
  const [p] = api.placeOverlays(t);
  const opacity = frame => api.artworkPoseAt(p, frame / fps, fps).opacity;
  assert.deepEqual([0, 1, 2, 3, 4, 5].map(opacity), [0.75, 1, 1, 0.75, 0.5, 0.25]);
  assert.equal(api.overlayActive(p, 6 / fps, fps), false);
  const [moved] = api.placeOverlays(api.moveOverlay(t, "fx", 99, { track: 0 }, fps));
  assert.ok(Math.abs(moved.end - moved.start - (p.end - p.start)) < 1e-6);
  assert.equal(moved.end, api.mainDuration(t));
  item.element.src = "effect:fade-to-black";
  p.end = 5 / fps;
  assert.deepEqual([4, 1, 0, 3, 2].map(opacity), [0.25, 1, 0.75, 0.5, 0.75]);
  item.element.src = "effect:spotlight";
  assert.equal(opacity(0), 1);
  item.duration = 5;
  assert.equal(api.timelineDuration(t), api.mainDuration(t));
  assert.equal(api.placeOverlays(t)[0].end, api.mainDuration(t));
  item.element.src = "builtin:1f600";
  assert.ok(api.timelineDuration(t) > api.mainDuration(t));
});

test("a freeze uses the main picture at a cut, preserves sound and sits below the backing", () => {
  const base = timeline([clip("a", 7, 3.25, 4.25), clip("b", 8, 10.125, 13.125)]);
  assert.equal(api.holdAtPlayhead(base, 59, 60, 3).material_id, 7);
  const hold = api.holdAtPlayhead(base, 60, 60, 3);
  assert.deepEqual(plain(hold), { material_id: 8, source_start: 10.125, start: 1, duration: 3 });
  assert.equal(api.holdAtPlayhead(base, 180, 60, 3).duration, 1);
  assert.equal(api.holdAtPlayhead(base, 238, 60, 3), null);
  assert.equal(api.holdAtPlayhead(base, 240, 60, 3), null);
  const frozen = api.addOverlay(base, { kind: "video", material_id: 8, source_start: hold.source_start,
    playback_rate: 0, volume: 0, element: { x: 960, y: 540, width: 1920, rotation: 0 } }, 1, 3);
  const tinted = api.addOverlay(frozen.timeline, { kind: "sticker", element: { src: "effect:backdrop" } }, 1, 3);
  assert.deepEqual(plain(api.placeOverlays(tinted.timeline).map(p => p.item.id)), [frozen.id, tinted.id]);
  assert.equal(api.overlaySourceAt(api.findOverlay(tinted.timeline, frozen.id), 2.7), 10.125);
  assert.equal(tinted.timeline.clips, base.clips);
  assert.equal(tinted.timeline.audio_tracks, base.audio_tracks);
});

test("backdrops reopen below artwork, move and trim over 10s, and split without a fade at either edge", () => {
  const t = timeline([clip("a", 1, 4, 24), clip("b", 2, 0, 20)]);
  t.tracks = [{ id: "title", items: [{ id: "text", kind: "text", clip_id: "a", start: 4, duration: 15 }] }];
  const element = { kind: "sticker", id: 1, src: "effect:backdrop", x: 960, y: 540,
    size: 1920, aspect: 16 / 9, rotation: 0, flip: false, effect: { fill: "#4288FF", opacity: 0.35 } };
  const added = api.addOverlay(t, { kind: "sticker", element }, 5, 2);
  const id = added.id;
  const opened = api.parseTimeline(JSON.stringify(added.timeline));
  const [backing, title] = api.placeOverlays(opened);
  assert.equal(backing.item.id, id);
  assert.equal(title.item.id, "text");
  assert.equal(api.frameEffectLabel(backing.item), "全屏底色");
  const pip = api.addOverlay(opened, { kind: "video", source_start: 0, material_id: 3 }, 5, 2);
  assert.deepEqual(plain(api.placeOverlays(pip.timeline).map(p => p.item.id)), [id, pip.id, "text"]);
  const tail = api.trimOverlay(opened, id, "end", 33);
  assert.equal(api.findOverlay(tail, id).duration, 28);
  const extended = api.trimOverlay(tail, id, "start", -1);
  assert.equal(api.findOverlay(extended, id).duration, 33);
  const moved = api.moveOverlay(extended, id, 99, { track: 0 });
  const [placed] = api.placeOverlays(moved);
  assert.deepEqual([placed.start, placed.end], [7, 40]);
  const split = api.splitOverlay(moved, id, 22, 30);
  const [left, right] = api.placeOverlays(split.timeline);
  assert.deepEqual([left.end, right.start, right.item.clip_id, right.item.id], [22, 22, "b", split.id]);
  assert.notEqual(left.item.element.effect, right.item.element.effect);
  for (const p of [left, right]) {
    assert.deepEqual(plain(p.item.element), element);
    assert.equal(api.overlayActive(p, p.start, 30), true);
    assert.equal(api.overlayActive(p, p.end, 30), false);
    for (const at of [p.start, (p.start + p.end) / 2, p.end - 1 / 30]) {
      assert.equal(api.artworkPoseAt(p, at, 30).opacity, 1);
    }
  }
  assert.equal(api.findOverlay(api.trimOverlay(moved, id, "end", 60), id).duration, 33);
  const flash = api.editOverlay(opened, id, item => ({ ...item, element: { src: "effect:flash" } }));
  assert.equal(api.findOverlay(api.trimOverlay(flash, id, "end", 33), id).duration, 10);
});

test("artwork uses the original half-open project grid after a head trim, in any seek order", () => {
  const fps = 30000 / 1001;
  const t = timeline([clip("a", 1, 3 / fps, 5)]);
  const item = { id: "t", kind: "text", clip_id: "a", start: 0, duration: 30 / fps, animation: "rise" };
  t.tracks = [{ id: "track", items: [item] }];
  const [placed] = api.placeOverlays(api.parseTimeline(JSON.stringify(t)));
  const at = (frame) => plain(api.artworkPoseAt(placed, frame / fps, fps));
  const still = { scale: 1, dx: 0, dy: 0, opacity: 1 };
  assert.deepEqual(at(26), { scale: 1, dx: 0, dy: -20, opacity: 1 / 5 });
  assert.deepEqual(at(3), still);
  assert.deepEqual(at(0), { scale: 1, dx: 0, dy: 9, opacity: 4 / 7 });
  assert.deepEqual(at(0.99), at(0));
  assert.equal(api.overlayActive(placed, 26 / fps, fps), true);
  assert.equal(api.overlayActive(placed, 27 / fps, fps), false);
  placed.item.animation = "pop";
  assert.ok(at(0).scale > 1 && at(0).scale < 1.04);
  assert.deepEqual(at(3), still);
  assert.equal(at(26).scale, 0.92);
  placed.item.animation = "none";
  assert.deepEqual(at(0), still);
  delete placed.item.animation;
  assert.deepEqual(at(26), still);
});

test("motion stickers use absolute frame boundaries and keep a reversible clip trim separate from permanent edits", () => {
  const fps = 30000 / 1001;
  const t = timeline([clip("a", 1, 0, 300 / fps)]);
  const motion = { theme: "orbit", seconds: 1.3, delay: 0.4 };
  const item = { id: "m", kind: "sticker", clip_id: "a", start: 0.7 / fps, duration: 90 / fps,
    element: { kind: "sticker", src: "motion:flight", motion } };
  t.tracks = [{ id: "track", items: [item] }];
  const [p] = api.placeOverlays(t);
  assert.equal(api.overlayActive(p, 0.9 / fps, fps), false);
  assert.equal(api.overlayActive(p, 90.9 / fps, fps), true);
  assert.equal(api.overlayActive(p, 91 / fps, fps), false);
  for (const frame of [1, 60, 8, 90, 8]) {
    assert.equal(api.motionElapsed(p, (frame + 0.1) / fps, fps), (frame - 1) / fps);
  }
  const trimmed = api.trimClip(t, "a", "start", 8 / fps, 300 / fps, fps);
  const [visible] = api.placeOverlays(trimmed);
  assert.equal(api.motionElapsed(visible, 0, fps), 7 / fps);
  const restored = api.trimClip(trimmed, "a", "start", 0, 300 / fps, fps);
  assert.equal(api.motionElapsed(api.placeOverlays(restored)[0], 1 / fps, fps), 0);

  const delay = (timeline, id = "m") => api.findOverlay(timeline, id).element.motion.delay;
  const cut = 9.4 / fps;
  assert.equal(delay(api.trimOverlay(trimmed, "m", "start", cut, 0, fps)), 0.4 - 17 / fps);
  assert.equal(delay(api.trimOverlay(trimmed, "m", "end", cut, 0, fps)), 0.4 - 7 / fps);
  const split = api.splitOverlay(trimmed, "m", cut, fps);
  assert.equal(delay(split.timeline), 0.4);
  assert.equal(delay(split.timeline, split.id), 0.4 - 17 / fps);
  const moved = api.moveOverlay(trimmed, "m", 2, { track: 0 }, fps);
  assert.equal(delay(moved), 0.4 - 7 / fps);
  assert.equal(delay(api.moveOverlay(moved, "m", 1, { track: 0 }, fps)), delay(moved));
  assert.equal(delay(api.moveTimelineSelection(trimmed, selection({ overlays: ["m"] }), 2, undefined, fps)), delay(moved));
  assert.equal(delay(api.moveOverlay(trimmed, "m", 2, { track: 0 })), 0.4 - visible.skip);
  assert.equal(delay(t), 0.4);
  assert.equal(delay(trimmed), 0.4);
});

test("short sticker motions always leave a full-strength frame", () => {
  for (const fps of [24, 30, 60]) {
    const item = { kind: "sticker", animation: "pop" };
    const p = { item, start: 0, skip: 0, end: 3 / fps };
    const at = (frame) => api.artworkPoseAt(p, frame / fps, fps);
    assert.deepEqual([0, 1, 2].map((n) => at(n).scale), [0.8, 1, 0.92]);
    assert.deepEqual([0, 1, 2].map((n) => at(n).opacity), [0.5, 1, 0.5]);
    for (const frames of [1, 2]) {
      p.end = frames / fps;
      assert.deepEqual(plain(at(0)), { scale: 1, dx: 0, dy: 0, opacity: 1 });
    }
  }
});

test("artwork keyframes override presets, hold endpoints and stay on the original grid across clip edits", () => {
  const fps = 30000 / 1001;
  const t = timeline([clip("a", 1, 0, 60 / fps), clip("b", 2, 0, 60 / fps)]);
  const keys = [
    { frame: 2, dx: -160, dy: 80, scale: 0.5, opacity: 0, easing: "ease" },
    { frame: 10 },
    { frame: 14, dx: 40, dy: -20, scale: 2, opacity: 0.25 },
  ];
  t.tracks = [{ id: "track", items: [{ id: "s", kind: "sticker", clip_id: "a", start: 0, duration: 24 / fps, animation: "pop", keyframes: keys }] }];
  const at = (timeline, frame) => plain(api.artworkPoseAt(api.placeOverlays(timeline)[0], frame / fps, fps));
  assert.deepEqual(at(t, 0), { dx: -160, dy: 80, scale: 0.5, opacity: 0 });
  assert.deepEqual(at(t, 4.99), { dx: -135, dy: 67.5, scale: 0.578125, opacity: 0.15625 });
  assert.deepEqual(at(t, 12), { dx: 20, dy: -10, scale: 1.5, opacity: 0.625 });
  assert.deepEqual(at(t, 23), at(t, 14));
  const trimmed = api.trimClip(t, "a", "start", 4 / fps, 10, fps);
  assert.deepEqual(at(trimmed, 0), at(t, 4));
  const moved = api.moveClip(trimmed, "a", 1);
  assert.deepEqual(at(moved, 60), at(t, 4));
  assert.deepEqual(api.findOverlay(moved, "s").keyframes, keys);
  assert.equal(api.overlayActive(api.placeOverlays(moved)[0], 80 / fps, fps), false);
  assert.equal(api.slideKeyframes(1 / fps, fps), undefined);
  assert.equal(api.slideKeyframes(2 / fps, fps)[1].frame, 1);
});

test("permanent trims and splits preserve poses and keep relative keys inside the new item", () => {
  const fps = 30;
  const t = timeline([clip("a", 1, 0, 10)]);
  const keyframes = [{ frame: 0 }, { frame: 10, dx: 100 }, { frame: 20, dx: 200 }];
  t.tracks = [{ id: "track", items: [{ id: "s", kind: "text", clip_id: "a", start: 0, duration: 1, keyframes }] }];
  const trim = (edge, frame) => api.findOverlay(api.trimOverlay(t, "s", edge, frame / fps, 0, fps), "s").keyframes;
  const pairs = (keys) => plain(keys.map((k) => [k.frame, k.dx ?? 0]));
  assert.deepEqual(pairs(trim("start", 6)), [[0, 60], [4, 100], [14, 200]]);
  assert.deepEqual(pairs(trim("start", 10)), [[0, 100], [10, 200]]);
  assert.deepEqual(pairs(trim("end", 11)), [[0, 0], [10, 100]]);
  assert.deepEqual(pairs(trim("start", 25)), [[0, 200], [4, 200]]);
  assert.deepEqual(pairs(trim("end", 8)), [[0, 0], [7, 70]]);
  const split = api.splitOverlay(t, "s", 15 / fps, fps);
  assert.deepEqual(pairs(api.findOverlay(split.timeline, "s").keyframes), [[0, 0], [10, 100], [14, 140]]);
  assert.deepEqual(pairs(api.findOverlay(split.timeline, split.id).keyframes), [[0, 150], [5, 200]]);
  assert.deepEqual(pairs(keyframes), [[0, 0], [10, 100], [20, 200]]);
});

test("trimming, splitting and inserting keys retain every frame of an eased segment", () => {
  const fps = 30000 / 1001;
  const original = timeline([clip("a", 1, 0, 10)]);
  const keys = [
    { frame: 0, easing: "ease", opacity: 0, scale: 0.5 },
    { frame: 20, dx: 100, dy: -80, scale: 1.5, easing: "ease" },
    { frame: 30, dx: -40, dy: 50, opacity: 0.2 },
  ];
  original.tracks = [{ id: "t", items: [{ id: "s", kind: "text", clip_id: "a", start: 0, duration: 36 / fps, keyframes: keys }] }];
  const check = (project, from, until) => {
    const reopened = api.parseTimeline(JSON.stringify(project));
    const layers = api.placeOverlays(reopened);
    for (let frame = from; frame < until; frame++) {
      const time = frame / fps;
      const layer = layers.find(p => api.overlayActive(p, time, fps));
      const actual = api.artworkPoseAt(layer, time, fps);
      const expected = api.keyframePose(keys, frame);
      for (const prop of ["dx", "dy", "scale", "opacity"]) {
        assert.ok(Math.abs(actual[prop] - expected[prop]) < 1e-9, `frame ${frame}: ${prop}`);
      }
    }
  };
  const trim = (t, edge, frame) => api.trimOverlay(t, "s", edge, frame / fps, 0, fps);
  const head = trim(original, "start", 5);
  const shortened = api.findOverlay(head, "s").keyframes;
  assert.equal(api.keyframePose(shortened, 5).dx, 50);
  assert.deepEqual(plain(shortened[0].ease_range), [0.25, 1]);
  check(head, 5, 36);
  check(trim(original, "end", 14), 0, 14);
  check(trim(trim(head, "end", 17), "start", 8), 8, 17);
  const split = api.splitOverlay(head, "s", 13 / fps, fps);
  assert.ok(split.id);
  check(split.timeline, 5, 36);
  const inserted = api.insertArtworkKeyframe(shortened, 4);
  check(api.editOverlay(head, "s", item => ({ ...item, keyframes: inserted })), 5, 36);
  assert.deepEqual(plain(api.removeArtworkKeyframe(inserted, 1)), plain(shortened));
  assert.equal(api.removeArtworkKeyframe(shortened, 1)[0].ease_range, undefined);
  assert.deepEqual(plain(api.findOverlay(original, "s").keyframes), keys);
});

test("one video placement eases about a fixed focus on the fractional project grid", () => {
  const fps = 29.97;
  const motion = { from_x: 960, from_y: 540, from_width: 1920, ease_in_frames: 8, ease_out_frames: 4 };
  const element = { x: 720, y: 675, width: 2880, rotation: 0 };
  const video = {
    id: "zoom", kind: "video", clip_id: "a", material_id: 1, start: 10 / fps, duration: 15 / fps,
    source_start: 10 / fps, volume: 0, element, motion,
  };
  const t = timeline([clip("a", 1, 0, 10)]);
  t.tracks = [{ id: "v", kind: "video", items: [video] }];
  const [p] = api.placeOverlays(api.parseTimeline(JSON.stringify(t)));
  const at = (frame) => api.videoPlacementAt(p.item, p, frame / fps, fps);
  assert.equal(api.overlayActive(p, 9.99 / fps, fps), false);
  assert.equal(api.overlayActive(p, 10 / fps, fps), true);
  assert.equal(api.overlayActive(p, 25 / fps, fps), false);
  assert.deepEqual([10, 12, 14, 18, 20, 22, 24].map((f) => at(f).width), [1920, 2070, 2400, 2880, 2880, 2400, 1920]);
  for (let frame = 10; frame < 25; frame++) {
    const { x, y, width } = at(frame);
    assert.equal(x + 0.25 * width, 1440);
    assert.equal(y - 0.25 * width * 9 / 16, 270);
  }
  // The first four frames disappear with the head of the clip.
  t.clips[0].start = 14 / fps;
  const [trimmed] = api.placeOverlays(t);
  assert.equal(api.videoPlacementAt(video, trimmed, 0, fps).width, 2400);
  assert.deepEqual(plain(p.item.element), element);
  assert.equal(api.videoPlacementAt({ ...video, motion: undefined }, p, 10 / fps, fps), element);
  assert.equal(api.videoPlacementAt({ ...video, motion: { ...motion, ease_in_frames: 0 } }, p, 10 / fps, fps).width, 2880);
});

test("preview marks include both frames, follow the project grid and never extend past the timeline", () => {
  const frames = api.previewFrames(2.01, 60);
  assert.equal(frames.count, 121);
  assert.equal(frames.range({}), null);
  const out = api.markPreview({}, "end", 1);
  assert.deepEqual(plain(frames.range(out)), { from: 0, to: 60, start: 0, last: 1, end: 61 / 60 });
  const single = api.markPreview(out, "start", 1);
  assert.deepEqual(plain(frames.range(single)), { from: 60, to: 60, start: 1, last: 1, end: 61 / 60 });
  const later = api.markPreview(single, "start", 1.5);
  assert.deepEqual(plain(frames.range(later)), { from: 90, to: 120, start: 1.5, last: 2, end: 2.01 });
  assert.deepEqual(plain(api.markPreview(later, "end", 1)), { end: 1 });
  assert.deepEqual(plain(api.previewFrames(1, 24).range(later)), {
    from: 23, to: 23, start: 23 / 24, last: 23 / 24, end: 1,
  });
  assert.equal(api.previewFrames(3, 24).range(later).from, 36);
});

test("jumping to a fractional cut selects the next clip, not the last instant of the previous one", () => {
  const t = timeline([clip("a", 1, 0, 0.1), clip("b", 1, 0, 0.2), clip("c", 1, 0, 1)]);
  const frames = api.previewFrames(api.timelineDuration(t), 60);
  assert.equal(api.clipAt(t, frames.timeOf(18)).clip.id, "c");
});

test("subtitles follow their clip, are clipped to it and hide outside it", () => {
  const t = timeline(
    [clip("a", 1, 10, 20), clip("b", 2, 0, 5)],
    [sub("in-b", "b", 1, 2), sub("tail", "a", 18, 25), sub("hidden", "a", 1, 5), sub("lost", "x", 0, 1)],
  );
  const visible = api.visibleSubtitles(t).map(({ subtitle, start, end }) => [subtitle.id, start, end]);
  assert.deepEqual(plain(visible), [["tail", 8, 10], ["in-b", 11, 12]]);
  const moved = api.moveClip(t, "b", 0);
  assert.deepEqual(plain(api.visibleSubtitles(moved).map((s) => [s.subtitle.id, s.start])), [["in-b", 1], ["tail", 13]]);
  assert.deepEqual(plain(api.projectCues(t).map((cue) => cue.text)), ["tail", "in-b"]);
});

test("splitting moves later subtitles and duplicates the one crossing the cut", () => {
  const t = timeline([clip("a", 1, 10, 20)], [sub("before", "a", 11, 12), sub("across", "a", 14, 16), sub("after", "a", 17, 18)]);
  const { timeline: split, clipId } = api.splitClip(t, 5);
  assert.deepEqual(plain(split.clips.map((c) => [c.start, c.end])), [[10, 15], [15, 20]]);
  assert.equal(split.clips[1].id, clipId);
  const byClip = (id) => split.subtitles.filter((s) => s.clip_id === id).map((s) => s.text).sort();
  assert.deepEqual(plain(byClip("a")), ["across", "before"]);
  assert.deepEqual(plain(byClip(clipId)), ["across", "after"]);
  // The halves still read as one subtitle across the cut.
  assert.deepEqual(plain(api.visibleSubtitles(split).filter((s) => s.subtitle.text === "across").map((s) => [s.start, s.end])), [[4, 5], [5, 6]]);
  // Cuts at an edge would create an empty clip and are ignored.
  assert.equal(api.splitClip(t, 0.05).clipId, null);
  assert.equal(api.splitClip(t, 10).clipId, null);
});

test("local ASR provenance survives split and save until the editor changes a line", () => {
  const draft = { ...sub("s", "a", 1, 3, "听见了吗"), local_asr: "unscored" };
  const original = timeline([clip("a", 1, 0, 4)], [draft]);
  const split = api.splitClip(original, 2).timeline;
  const saved = api.parseTimeline(JSON.stringify(split));
  assert.deepEqual(plain(saved.subtitles.map((s) => s.local_asr)), ["unscored", "unscored"]);
  const unchanged = api.updateSubtitleText(saved, "s", draft.text);
  assert.equal(unchanged.subtitles[0].local_asr, "unscored");
  const edited = api.updateSubtitleText(unchanged, "s", "听清了吗");
  assert.deepEqual(plain(edited.subtitles[0]), sub("s", "a", 1, 3, "听清了吗"));
  assert.equal(edited.subtitles[1].local_asr, "unscored");
});

test("manual retiming protects local drafts, but no-ops and moving the parent clip do not", () => {
  const draft = { ...sub("s", "a", 1, 3), local_asr: "token_filtered" };
  const base = timeline([clip("a", 1, 0, 4), clip("b", 2, 0, 4)], [draft]);
  assert.equal(api.moveSubtitle(base, "s", 1).subtitles[0].local_asr, "token_filtered");
  assert.equal(api.resizeSubtitle(base, "s", "end", 3).subtitles[0].local_asr, "token_filtered");
  const carried = api.moveTimelineSelection(base, selection({ clips: ["a"], subtitles: ["s"] }), 4, 1);
  assert.equal(carried.subtitles[0].local_asr, "token_filtered");
  for (const edited of [
    api.moveSubtitle(base, "s", 5), // Same source seconds, different anchor.
    api.resizeSubtitle(base, "s", "start", 2),
    api.resizeSubtitle(base, "s", "end", 2),
    api.moveTimelineSelection(base, selection({ subtitles: ["s"] }), 1),
  ]) {
    assert.equal("local_asr" in edited.subtitles[0], false);
  }
  // Another window moved the line and then put it back. The times now
  // match, but its cleared draft marker must still reach this window.
  const remote = api.moveSubtitle(api.moveSubtitle(base, "s", 2), "s", 1);
  assert.equal(api.mergeSavedEdits(base, base, remote).subtitles[0].local_asr, undefined);
  assert.equal(draft.local_asr, "token_filtered");
});

test("trimming stays within the material and keeps a minimum length", () => {
  const t = timeline([clip("a", 1, 10, 20)]);
  assert.deepEqual(plain(api.trimClip(t, "a", "start", -5, 30).clips[0]), clip("a", 1, 0, 20));
  assert.deepEqual(plain(api.trimClip(t, "a", "end", 40, 30).clips[0]), clip("a", 1, 10, 30));
  assert.equal(api.trimClip(t, "a", "end", 5, 30).clips[0].end, 10 + api.MIN_CLIP_DURATION);
  assert.equal(api.trimClip(t, "a", "start", 25, 30).clips[0].start, 20 - api.MIN_CLIP_DURATION);
});

test("removing a clip removes its subtitles", () => {
  const t = timeline([clip("a", 1, 0, 5), clip("b", 1, 5, 10)], [sub("x", "a", 1, 2), sub("y", "b", 6, 7)]);
  const removed = api.removeClip(t, "a");
  assert.deepEqual(plain(removed.clips.map((c) => c.id)), ["b"]);
  assert.deepEqual(plain(removed.subtitles.map((s) => s.id)), ["y"]);
});

test("subtitle edits are made in project time and anchored to the clip below", () => {
  let t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  const added = api.addSubtitle(t, 12, 13, "new");
  t = added.timeline;
  assert.deepEqual(plain(t.subtitles[0]), { id: added.id, clip_id: "b", start: 2, end: 3, text: "new" });
  t = api.moveSubtitle(t, added.id, 3);
  assert.deepEqual(plain([t.subtitles[0].clip_id, t.subtitles[0].start, t.subtitles[0].end]), ["a", 13, 14]);
  // Edges stay inside the anchored clip and keep a minimum length.
  t = api.resizeSubtitle(t, added.id, "end", 14);
  assert.equal(t.subtitles[0].end, 20);
  t = api.resizeSubtitle(t, added.id, "start", 30);
  assert.equal(t.subtitles[0].start, 20 - api.MIN_SUBTITLE_DURATION);
  t = api.updateSubtitleText(t, added.id, "edited");
  assert.equal(t.subtitles[0].text, "edited");
  assert.equal(api.removeSubtitle(t, added.id).subtitles.length, 0);
  assert.equal(api.addSubtitle(api.emptyTimeline(), 0, 1).id, null);
});

test("clip subtitles are replaced by material cues and SRT is parsed", () => {
  const cues = api.parseSrt("1\r\n00:00:01,500 --> 00:00:02,000\r\nHello\r\nthere\r\n\r\n2\n00:01:00.25 --> 00:01:01,000\nWorld\n\nbroken");
  assert.deepEqual(plain(cues), [
    { start: 1.5, end: 2, text: "Hello\nthere" },
    { start: 60.25, end: 61, text: "World" },
  ]);
  const t = api.setClipSubtitles(timeline([clip("a", 1, 0, 90)], [sub("old", "a", 0, 1)]), "a", cues);
  assert.deepEqual(plain(t.subtitles.map((s) => s.text)), ["Hello\nthere", "World"]);
});

test("invalid timeline JSON falls back to an empty timeline", () => {
  assert.deepEqual(plain(api.parseTimeline("not json")), plain(api.emptyTimeline()));
  assert.deepEqual(plain(api.parseTimeline("").clips), []);
  assert.equal(api.parseTimeline('{"clips":[{"id":"a"}],"danmu":1}').danmu, true);
});

test("the backend's edits of the saved timeline are merged into unsaved local edits", () => {
  const base = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5), clip("c", 3, 0, 4)], [sub("s1", "a", 1, 2)]);
  // The backend switched danmaku on, removed deleted material 2 and filled
  // clip c with recognized subtitles; locally clip a was trimmed and clip b captioned.
  const remote = { ...timeline([clip("a", 1, 0, 10), clip("c", 3, 0, 4)], [sub("s1", "a", 1, 2), sub("r1", "c", 0, 1)]), danmu: true };
  const local = timeline([clip("a", 1, 0, 8), clip("b", 2, 0, 5), clip("c", 3, 0, 4)], [sub("s1", "a", 1, 2), sub("s2", "b", 1, 2)]);

  const merged = plain(api.mergeRemoteTimeline(local, base, remote));
  assert.equal(merged.danmu, true);
  assert.deepEqual(merged.clips.map((c) => [c.id, c.end]), [["a", 8], ["c", 4]]);
  assert.deepEqual(merged.subtitles.map((s) => s.id), ["s1", "r1"]);
});

test("competing subtitle additions keep the draft and refuse a silent overwrite", () => {
  const base = timeline([clip("a", 1, 0, 10)]);
  const remote = timeline([clip("a", 1, 0, 10)], [sub("r1", "a", 1, 2)]);
  const typed = timeline([clip("a", 1, 0, 10)], [sub("mine", "a", 3, 4)]);
  assert.throws(() => api.mergeRemoteTimeline(typed, base, remote), /字幕已在其他窗口修改/);
  assert.equal(typed.subtitles[0].id, "mine");
  // Subtitles the editor already knew about and deleted stay deleted.
  const cleared = timeline([clip("a", 1, 0, 10)]);
  assert.equal(api.mergeRemoteTimeline(cleared, remote, remote), cleared);
});

test("a remote cue edit or deletion survives a local trim, but conflicting edits are rejected", () => {
  const base = timeline([clip("a", 1, 0, 10)], [sub("s", "a", 1, 2, "old")]);
  const trimmed = api.trimClip(base, "a", "end", 8, 10, 30);
  const corrected = api.updateSubtitleText(base, "s", "corrected");
  for (const remote of [corrected, api.removeSubtitle(base, "s")]) {
    const merged = api.mergeRemoteTimeline(trimmed, base, remote);
    assert.equal(merged.clips[0].end, 8);
    assert.deepEqual(plain(merged.subtitles), plain(remote.subtitles));
    assert.throws(() => api.mergeRemoteTimeline(api.updateSubtitleText(trimmed, "s", "mine"), base, remote));
  }
});

test("a subtitle drag keeps subtitles merged in while dragging, also when undone", () => {
  const atDragStart = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 10)], [sub("s1", "a", 1, 2)]);
  // Recognition fills clip b mid-drag; the editor merges it into the live timeline.
  const merged = api.mergeRemoteTimeline(atDragStart, atDragStart, timeline(atDragStart.clips, [sub("s1", "a", 1, 2), sub("r1", "b", 0, 1)]));
  // Previews apply to the live timeline, so the release commits it with both.
  const released = api.moveSubtitle(merged, "s1", 3, 4);
  assert.deepEqual(plain(released.subtitles).map((s) => [s.id, s.start]), [["s1", 3], ["r1", 0]]);
  // The undo step is the live timeline with only the dragged subtitle put back.
  const before = plain(api.withSubtitleFrom(released, atDragStart, "s1"));
  assert.deepEqual(before.subtitles.map((s) => [s.id, s.start]), [["s1", 1], ["r1", 0]]);
});

const text = (id, clip_id, start, duration, x = 960) => ({
  id, clip_id, start, duration, kind: "text", element: { kind: "text", id: 0, x, y: 540, rotation: 0, content: id },
});
const pip = (id, clip_id, start, duration, material_id = 9, source_start = 0) => ({
  id, clip_id, start, duration, kind: "video", material_id, source_start, volume: 1,
  element: { x: 1500, y: 800, width: 640, rotation: 0 },
});
const track = (id, ...items) => ({ id, items });
const withTracks = (t, ...tracks) => ({ ...t, tracks });
const spans = (t) => plain(api.placeOverlays(t).map((p) => [p.item.id, p.track, p.start, p.end, p.skip]));

test("overlays follow the moment of their clip and run on over later clips", () => {
  // a shows 10-20 of material 1 at 0-10, b shows 0-5 of material 2 at 10-15.
  const t = withTracks(timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]), track("t1", text("x", "a", 18, 4), text("y", "b", 1, 1)));
  assert.deepEqual(spans(t), [["x", 0, 8, 12, 0], ["y", 0, 11, 12, 0]]);
  // Swapping the clips carries each overlay along with its clip, x on past
  // the end of the main track.
  assert.deepEqual(spans(api.moveClip(t, "b", 0)), [["x", 0, 13, 17, 0], ["y", 0, 1, 2, 0]]);
  // Trimming the head of a clip past an anchor hides that part; trimming the
  // tail past it hides the whole overlay.
  const headTrimmed = withTracks(t, track("t1", text("x", "a", 9, 3)));
  assert.deepEqual(spans(headTrimmed), [["x", 0, 0, 2, 1]]);
  assert.deepEqual(spans(api.trimClip(t, "a", "end", 17, 30)), [["y", 0, 8, 9, 0]]);
  // It runs on past the end of the main track, which the project lasts until.
  const long = withTracks(t, track("t1", text("x", "b", 4, 9)));
  assert.deepEqual(spans(long), [["x", 0, 14, 23, 0]]);
  assert.equal(api.mainDuration(long), 15);
  assert.equal(api.timelineDuration(long), 23);
});

test("an overlay running past the main track is trimmed past it but split only over it", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 10)]), track("t1", text("x", "a", 8, 4)));
  // Its end goes on as far as asked, its start stays over the main track.
  assert.deepEqual(spans(api.trimOverlay(t, "x", "end", 20)), [["x", 0, 8, 20, 0]]);
  const late = spans(api.trimOverlay(t, "x", "start", 11))[0];
  assert.deepEqual([late[0], late[2].toFixed(3), late[3]], ["x", "9.900", 12]);
  // The part after a cut past the main track would start where nothing holds it.
  assert.equal(api.splitOverlay(t, "x", 11).id, null);
  assert.notEqual(api.splitOverlay(t, "x", 9).id, null);
});

test("adding an overlay anchors it at the time given on the lowest free track", () => {
  let t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  const content = { kind: "text", element: { content: "hi" } };
  const first = api.addOverlay(t, content, 12, 3);
  t = first.timeline;
  assert.deepEqual(plain(api.findOverlay(t, first.id)), { ...content, id: first.id, clip_id: "b", start: 2, duration: 3 });
  // Taken there: a new track above; free again later: back on the bottom one.
  const second = api.addOverlay(t, content, 13, 1);
  assert.equal(second.timeline.tracks.length, 2);
  assert.equal(second.timeline.tracks[1].items[0].id, second.id);
  const third = api.addOverlay(second.timeline, content, 4, 2);
  assert.equal(third.timeline.tracks[0].items[1].id, third.id);
  // Running on past the end of the main track, but starting over it; nothing
  // to anchor to without clips.
  const late = api.addOverlay(t, content, 14.5, 3);
  assert.equal(api.findOverlay(late.timeline, late.id).duration, 3);
  assert.equal(api.timelineDuration(late.timeline), 17.5);
  const after = api.addOverlay(t, content, 30, 3);
  assert.equal(api.placeOverlays(after.timeline).find((p) => p.item.id === after.id).start.toFixed(3), "14.900");
  assert.equal(api.addOverlay(api.emptyTimeline(), content, 0, 1).id, null);
});

test("moving an overlay re-anchors it and lands on a new track where the target is taken", () => {
  const t = withTracks(
    timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 10)]),
    track("t1", text("x", "a", 1, 2), text("y", "a", 5, 2)),
    track("t2", pip("v", "b", 0, 3)),
  );
  const moved = api.moveOverlay(t, "x", 12, { track: 0 });
  assert.deepEqual(plain([api.findOverlay(moved, "x").clip_id, api.findOverlay(moved, "x").start]), ["b", 2]);
  assert.deepEqual(spans(moved), [["y", 0, 5, 7, 0], ["x", 0, 12, 14, 0], ["v", 1, 10, 13, 0]]);
  // Onto y: x gets a track between.
  const stacked = api.moveOverlay(t, "x", 6, { track: 0 });
  assert.deepEqual(plain(stacked.tracks.map((tr) => tr.items.map((i) => i.id))), [["y"], ["x"], ["v"]]);
  // Moving the only item off a track removes the track; it starts no later
  // than the end of the main track, and runs on past it.
  const lifted = api.moveOverlay(t, "v", 30, { insert: 0 });
  assert.deepEqual(plain(lifted.tracks.map((tr) => tr.items.map((i) => i.id))), [["v"], ["x", "y"]]);
  assert.deepEqual(spans(lifted)[0].map((value) => (typeof value === "number" ? Number(value.toFixed(3)) : value)), ["v", 0, 19.9, 22.9, 0]);
});

test("a video overlay moved or trimmed keeps showing the same material", () => {
  // The clip's head was trimmed past the overlay's anchor: 1 s of it is hidden.
  const t = withTracks(timeline([clip("a", 1, 5, 15)]), track("t1", pip("v", "a", 4, 3, 9, 20), text("x", "a", 9, 2)));
  assert.deepEqual(spans(t)[0], ["v", 0, 0, 2, 1]);
  const moved = api.findOverlay(api.moveOverlay(t, "v", 1, { track: 0 }), "v");
  assert.deepEqual(plain([moved.start, moved.duration, moved.source_start]), [6, 2, 21]);
  // Its start goes back no further than the material's start, its end no
  // further than the material's end or the next item on the track.
  const early = api.findOverlay(api.trimOverlay(t, "v", "start", -30, 60), "v");
  assert.deepEqual(plain([early.start, early.duration, early.source_start]), [5, 2, 21]);
  const shifted = withTracks(t, track("t1", pip("v", "a", 6, 2, 9, 21), text("x", "a", 12, 2)));
  const extended = api.findOverlay(api.trimOverlay(shifted, "v", "start", 0, 60), "v");
  assert.deepEqual(plain([extended.start, extended.duration, extended.source_start]), [5, 3, 20]);
  assert.equal(api.findOverlay(api.trimOverlay(shifted, "v", "end", 9, 60), "v").duration, 6);
  assert.equal(api.findOverlay(api.trimOverlay(shifted, "v", "end", 9, 22.5), "v").duration, 1.5);
  const shortest = api.findOverlay(api.trimOverlay(shifted, "v", "end", 0, 60), "v").duration;
  assert.ok(Math.abs(shortest - api.MIN_OVERLAY_DURATION) < 1e-9);
});

test("replay trim, split, drag and group reorder keep one scaled source clock, even for a hold", () => {
  for (const rate of [0, 0.25, 0.5, 1, 2, 4]) {
    const item = { ...pip("v", "a", 4, 5, 9, 1), playback_rate: rate, volume: 0 };
    const t = withTracks(timeline([clip("a", 1, 5, 15)]), track("t", item));
    const placed = api.placeOverlays(t)[0];
    assert.equal(api.overlaySourceAt(item, placed.skip + 2), 1 + 3 * rate);
    const moved = api.moveOverlay(t, "v", 10, { track: 0 });
    assert.deepEqual(spans(moved), [["v", 0, 6, 10, 0]]);
    assert.equal(api.findOverlay(moved, "v").source_start, 1 + rate);
    const group = api.moveTimelineSelection(t, { clips: [], subtitles: [], overlays: ["v"], audio: [] }, 10);
    assert.deepEqual(spans(group), spans(moved));
    assert.equal(api.findOverlay(group, "v").source_start, 1 + rate);
    const cut = api.trimOverlay(t, "v", "start", 1.5, 30);
    assert.equal(api.findOverlay(cut, "v").source_start, 1 + 2.5 * rate);
    const [left, right] = api.splitOverlay(t, "v", 2).timeline.tracks[0].items;
    assert.equal(left.source_start, 1);
    assert.equal(right.source_start, 1 + 3 * rate);
    assert.equal(right.playback_rate, rate);
    assert.equal(api.overlayToClip(t, "v", 0, 30).clipId, null);
    const shorter = api.trimClip(t, "a", "end", 8, 15);
    assert.equal(api.timelineDuration(shorter), 3);
    assert.deepEqual(spans(shorter), [["v", 0, 0, 3, 1]]);
  }
});

test("replay extension respects available source time, project end and crop proportions", () => {
  for (const rate of [0, 0.25, 4]) {
    const item = { ...pip("v", "a", 5, 1, 9, 1), playback_rate: rate, volume: 0 };
    const t = withTracks(timeline([clip("a", 1, 0, 25)]), track("t", item));
    const head = api.findOverlay(api.trimOverlay(t, "v", "start", 0, 5), "v");
    assert.equal(head.start, rate ? 5 - 1 / rate : 0);
    assert.equal(head.source_start, rate ? 0 : 1);
    const tail = api.findOverlay(api.trimOverlay(t, "v", "end", 99, 5), "v");
    assert.equal(tail.duration, rate ? 4 / rate : 20);
  }
  const crop = { left: 0.5, top: 0.25, right: 0.75, bottom: 0.75 };
  assert.deepEqual(plain(api.videoWindow({ crop }, 16 / 9)),
    { aspect: 8 / 9, left: -2, top: -0.5, width: 4, height: 2 });
});

test("splitting an overlay leaves two items that play on from each other", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 10)]), track("t1", pip("v", "a", 2, 6, 9, 30)));
  const { timeline: split, id } = api.splitOverlay(t, "v", 5);
  const [left, right] = split.tracks[0].items;
  assert.deepEqual(plain([left.start, left.duration, left.source_start]), [2, 3, 30]);
  assert.deepEqual(plain([right.id, right.start, right.duration, right.source_start]), [id, 5, 3, 33]);
  assert.equal(api.splitOverlay(t, "v", 2.05).id, null);
});

test("clip edits carry overlays along with their clips", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 10)]), track("t1", text("x", "a", 2, 1), text("y", "a", 6, 1), pip("v", "b", 1, 1, 2)));
  const { timeline: split, clipId } = api.splitClip(t, 5);
  assert.deepEqual(plain(split.tracks[0].items.map((i) => [i.id, i.clip_id])), [["x", "a"], ["y", clipId], ["v", "b"]]);
  // Removing a clip removes what is anchored to it, and an emptied track.
  assert.deepEqual(plain(api.removeClip(t, "a").tracks.map((tr) => tr.items.map((i) => i.id))), [["v"]]);
  assert.deepEqual(plain(api.removeClip(api.removeClip(t, "a"), "b").tracks), []);
});

test("settling lifts overlays that clip edits made overlap onto new tracks", () => {
  // Clip a ends with x running on over clip b, where y starts.
  const t = withTracks(timeline([clip("a", 1, 0, 4), clip("b", 2, 0, 10)]), track("t1", text("x", "a", 2, 3), text("y", "b", 2, 2)), track("t2", text("z", "a", 0, 1)));
  assert.equal(api.settleOverlays(t), t);
  // Trimming a shortens it, so y comes closer and meets x.
  const trimmed = api.trimClip(t, "a", "end", 2.5, 4);
  const settled = api.settleOverlays(trimmed);
  assert.deepEqual(plain(settled.tracks.map((tr) => tr.items.map((i) => i.id))), [["x"], ["y"], ["z"]]);
  assert.equal(settled.tracks[0].id, "t1");
  assert.equal(api.settleOverlays(settled), settled);
  assert.deepEqual(plain(api.settleOverlays(withTracks(t, track("t1"), ...t.tracks)).tracks.map((tr) => tr.id)), ["t1", "t2"]);
});

test("overlays move between layers, onto new tracks where a neighbouring one is taken", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 10)]), track("t1", text("x", "a", 0, 2), text("y", "a", 5, 2)), track("t2", text("z", "a", 1, 2)));
  const ids = (next) => plain(next.tracks.map((tr) => tr.items.map((i) => i.id)));
  assert.deepEqual(ids(api.shiftOverlay(t, "y", 1)), [["x"], ["z", "y"]]);
  assert.deepEqual(ids(api.shiftOverlay(t, "x", 1)), [["y"], ["x"], ["z"]]);
  assert.deepEqual(ids(api.shiftOverlay(t, "x", -1)), [["x"], ["y"], ["z"]]);
  assert.deepEqual(ids(api.shiftOverlay(t, "z", -1)), [["x", "y"], ["z"]]);
  // The only item of the top track has nowhere further up to go.
  assert.equal(api.canShiftOverlay(t, "z", 1), false);
  assert.equal(api.canShiftOverlay(t, "x", -1), true);
  const copy = api.duplicateOverlay(t, "x", (item) => ({ ...item, element: { ...item.element, x: item.element.x + 40 } }));
  assert.deepEqual(ids(copy.timeline), [["x", "y"], [copy.id], ["z"]]);
  assert.equal(api.findOverlay(copy.timeline, copy.id).element.x, 1000);
  assert.deepEqual(ids(api.removeOverlay(t, "z")), [["x", "y"]]);
});

test("overlays of a material the backend deleted are dropped when merging", () => {
  const clips = [clip("a", 1, 0, 10), clip("b", 2, 0, 5)];
  const base = withTracks(timeline(clips), track("t1", pip("only", "a", 1, 2, 3)));
  // Material 3 was only used by a video overlay; material 2's clip had a text.
  const local = withTracks(timeline(clips), track("t1", pip("only", "a", 1, 2, 3), text("x", "b", 1, 1)), track("t2", text("keep", "a", 5, 1)));
  const remote = timeline([clip("a", 1, 0, 10)]);
  const merged = api.mergeRemoteTimeline(local, base, remote);
  assert.deepEqual(plain(merged.tracks.map((tr) => tr.items.map((i) => i.id))), [["keep"]]);
  assert.deepEqual([...api.timelineMaterials(local)].sort(), [1, 2, 3]);
  assert.equal(api.mergeRemoteTimeline(local, local, local), local);
  // Old timelines without tracks parse to none.
  assert.deepEqual(plain(api.parseTimeline('{"clips":[]}').tracks), []);
});

test("deleting a middle material brings overlays together, and settling lifts them apart", () => {
  // x on clip a runs on over b; once b goes, it meets y on clip c.
  const clips = [clip("a", 1, 0, 4), clip("b", 2, 0, 3), clip("c", 3, 0, 10)];
  const local = withTracks(timeline(clips), track("t1", text("x", "a", 2, 4), text("y", "c", 1, 2)));
  const merged = api.mergeRemoteTimeline(local, local, api.removeClip(local, "b"));
  assert.deepEqual(spans(merged), [["x", 0, 2, 6, 0], ["y", 0, 5, 7, 0]]);
  const settled = api.settleOverlays(merged);
  assert.deepEqual(plain(settled.tracks.map((tr) => tr.items.map((i) => i.id))), [["x"], ["y"]]);
});

test("an overlay drag keeps changes merged in while dragging, also when undone", () => {
  const clips = [clip("a", 1, 0, 10), clip("b", 2, 0, 10)];
  const atDragStart = withTracks(timeline(clips), track("t1", text("x", "a", 1, 2)), track("t2", pip("v", "b", 0, 3, 2)));
  // Material 2 is deleted mid-drag; the editor merges that into the live timeline.
  const merged = api.mergeRemoteTimeline(atDragStart, atDragStart, api.removeClip(atDragStart, "b"));
  const trimmed = api.trimOverlay(api.withOverlayFrom(merged, atDragStart, "x"), "x", "end", 5);
  assert.deepEqual(plain(trimmed.tracks.map((tr) => tr.items.map((i) => [i.id, i.duration]))), [[["x", 4]]]);
  // The undo step puts back only the dragged overlay, not the deleted video.
  const before = plain(api.withOverlayFrom(trimmed, atDragStart, "x"));
  assert.deepEqual(before.tracks.map((tr) => tr.items.map((i) => [i.id, i.duration])), [[["x", 2]]]);
  assert.equal(api.withOverlayFrom(merged, atDragStart, "v"), merged);
});

/** Frames at `fps` each clip lasts, as export cuts them: by where they fall in the project. */
function exportFrames(t, fps) {
  return api.placeClips(t).map((p) => Math.round((p.offset + p.duration) * fps) - Math.round(p.offset * fps));
}

const isWhole = (duration, fps) => Math.abs(duration * fps - Math.round(duration * fps)) < 1e-6;

test("with a frame rate, trims and splits leave clips of whole frames within their material", () => {
  for (const fps of [30, 29.97, 60]) {
    const t = timeline([clip("a", 1, 10, 10 + 300 / fps), clip("b", 2, 0, 5)]);
    const trimmed = api.trimClip(t, "a", "end", 13.4567, 30, fps).clips[0];
    assert.ok(isWhole(trimmed.end - trimmed.start, fps), `${fps}: ${trimmed.end - trimmed.start}`);
    assert.ok(Math.abs(trimmed.end - 13.4567) <= 0.5 / fps + 1e-9);
    const started = api.trimClip(t, "a", "start", 11.2345, 30, fps).clips[0];
    assert.ok(isWhole(started.end - started.start, fps));
    // Within the material, and no shorter than the shortest clip.
    const longest = api.trimClip(t, "a", "end", 99, 30.01, fps).clips[0];
    assert.ok(longest.end <= 30.01 && isWhole(longest.end - longest.start, fps));
    assert.ok(api.trimClip(t, "a", "start", -5, 30, fps).clips[0].start >= 0);
    // Never past the material: with less than a frame of it left, all of it.
    const sliver = api.trimClip(timeline([clip("s", 1, 29.995, 30)]), "s", "end", 31, 30, fps).clips[0];
    assert.ok(sliver.end <= 30 && sliver.end > sliver.start);
    const near = api.trimClip(timeline([clip("s", 1, 0, 0.003)]), "s", "start", -1, 30, fps).clips[0];
    assert.ok(near.start >= 0 && near.end - near.start > 0);
    const shortest = api.trimClip(t, "a", "end", 0, 30, fps).clips[0];
    assert.ok(shortest.end - shortest.start >= api.MIN_CLIP_DURATION - 1e-9 && isWhole(shortest.end - shortest.start, fps));
    const { timeline: split } = api.splitClip(t, 4.321, fps);
    assert.ok(split.clips.slice(0, 2).every((c) => isWhole(c.end - c.start, fps)));
  }
});

test("a trim moves the clips after it by whole frames, which export cuts the same", () => {
  const fps = 29.97;
  const t = api.insertClips(api.emptyTimeline(), [1, 2, 3, 4].map((m) => ({ material_id: m, start: 0.37 * m, end: 4.71 * m })), 0, fps);
  assert.ok(t.clips.every((c) => isWhole(c.end - c.start, fps)));
  const before = exportFrames(t, fps);
  const trimmed = api.trimClip(t, t.clips[1].id, "end", t.clips[1].end - 0.8123, 0, fps);
  const after = exportFrames(trimmed, fps);
  assert.notEqual(after[1], before[1]);
  assert.deepEqual(plain([after[0], ...after.slice(2)]), plain([before[0], ...before.slice(2)]));
  // Every clip after it moved by whole frames.
  const offsets = (timeline) => api.placeClips(timeline).map((p) => p.offset * fps);
  const moved = offsets(trimmed).map((offset, index) => offset - offsets(t)[index]);
  assert.ok(moved.slice(2).every((frames) => isWhole(frames / fps, fps) && Math.abs(frames - moved[2]) < 1e-6));
});

test("deleting or moving a clip of whole frames keeps the others' frames", () => {
  const fps = 30;
  const t = api.snapClips(timeline([clip("a", 1, 0.5, 3.217), clip("b", 2, 1, 4.4), clip("c", 3, 0, 2.05), clip("d", 4, 2, 6)]), fps);
  const frames = (timeline) => Object.fromEntries(api.placeClips(timeline).map((p, i) => [p.clip.id, exportFrames(timeline, fps)[i]]));
  const before = frames(t);
  const removed = frames(api.removeClip(t, "a"));
  assert.deepEqual(plain(removed), plain({ b: before.b, c: before.c, d: before.d }));
  assert.deepEqual(plain(frames(api.moveClip(t, "d", 0))), plain(before));
  assert.ok(api.placeClips(api.removeClip(t, "a")).every((p) => isWhole(p.offset, fps)));
});

test("snapping shortens clips to whole frames by less than one, once", () => {
  const t = timeline([clip("a", 1, 0.5, 3.21), clip("b", 2, 0, 2)]);
  const snapped = api.snapClips(t, 30);
  assert.deepEqual(plain(snapped.clips.map((c) => Math.round((c.end - c.start) * 30))), [81, 60]);
  assert.ok(t.clips[0].end - snapped.clips[0].end < 1 / 30);
  assert.equal(snapped.clips[1], t.clips[1]);
  assert.equal(api.snapClips(snapped, 30), snapped);
  assert.equal(api.snapClips(t, 0), t);
  // A file of 360 frames at 30000/1001 FPS, rounded to 12.012 s and 29.97 FPS,
  // keeps all of them.
  const ntsc = api.snapClips(timeline([clip("n", 1, 0, 12.012)]), 29.97);
  assert.equal(Math.round((ntsc.clips[0].end - ntsc.clips[0].start) * 29.97 * 1e6) / 1e6, 360);
  const inserted = api.insertClips(api.emptyTimeline(), [{ material_id: 1, start: 0, end: 12.012 }], 0, 29.97).clips[0];
  assert.equal(Math.round((inserted.end - inserted.start) * 29.97), 360);
  const full = api.trimClip(timeline([clip("n", 1, 0, 6)]), "n", "end", 99, 12.012, 29.97).clips[0];
  assert.equal(Math.round(full.end * 29.97), 360);
});

test("subtitle cues sit between frames and move by whole frames with their clip", () => {
  const fps = 60;
  // An ASS document has centiseconds; the frame a time shows first, from it.
  const firstFrame = (time) => Math.ceil((Math.round(time * 100) / 100) * fps - 1e-6);
  const frames = (lead) => {
    const t = timeline([clip("a", 1, 0, lead), clip("b", 2, 0, 9)], [sub("s", "b", 1.2345, 2.0123), sub("t", "b", 5.5, 7.77)]);
    return api.projectCues(t, fps).flatMap((cue) => [firstFrame(cue.startTime), firstFrame(cue.endTime)]);
  };
  const before = frames(2);
  for (let moved = 1; moved <= 12; moved++) {
    assert.deepEqual(plain(frames(2 + moved / fps)), plain(before.map((frame) => frame + moved)), `moved by ${moved} frames`);
  }
  // Each shows from the first frame at or after its time.
  assert.deepEqual(plain(before.slice(0, 2)), [Math.ceil(3.2345 * fps), Math.ceil(4.0123 * fps)]);
  assert.equal(api.midFrame(0, fps), 0);
  assert.equal(api.midFrame(1.2345, 0), 1.2345);
});

test("what plays at a time is one key that only changes at an edge", () => {
  const items = [
    { id: "a", start: 0, end: 2 },
    { id: "b", start: 1, end: 3 },
    { id: "c", start: 5, end: 6 },
  ];
  const at = (time) => api.idsAt(items, time, (item) => item.id);
  assert.equal(at(0.5), "a");
  // Overlapping, both; the same key all along, so nothing derived from it changes.
  assert.equal(at(1.2), "a\nb");
  assert.equal(at(1.9), at(1.2));
  // An end is not part of it.
  assert.equal(at(2), "b");
  assert.equal(at(4), "");
  assert.equal(at(5), "c");
});

// ---- Audio tracks -----------------------------------------------------------

const music = (start, duration, more = {}) => ({ kind: "file", audio_id: 9, source_start: 1, volume: 0.5, ...more, start, duration });

function withAudio(t, tracks) {
  return {
    ...t,
    audio_tracks: tracks.map((items, index) => ({ id: `a${index}`, items: items.map((item, at) => ({ id: `s${index}${at}`, ...item })) })),
  };
}

test("clean editors adopt structural changes; dirty editors keep their drafts and reject stale saves", () => {
  const base = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 5)]);
  const local = api.trimClip(base, "a", "end", 9, 10);
  for (const remote of [
    api.trimClip(base, "a", "end", 8, 10),
    api.moveClip(base, "b", 0),
    api.splitClip(base, 3, 30).timeline,
    { ...base, clips: [{ ...base.clips[0], volume: 0.5 }, base.clips[1]] },
    withTracks(base, track("t", text("x", "a", 1, 2))),
    withAudio(base, [[{ clip_id: "a", ...music(1, 2) }]]),
    { ...base, subtitle_style: { fontSize: 48 } },
    api.trimClip(api.removeClip(base, "b"), "a", "end", 7, 10),
  ]) {
    assert.equal(api.mergeRemoteTimeline(plain(base), base, remote), remote);
    assert.throws(() => api.mergeRemoteTimeline(local, base, remote), /时间轴已在其他窗口修改/);
    assert.equal(local.clips[0].end, 9);
    assert.equal(base.clips[0].end, 10);
  }
});

test("audio tracks and clip volumes are read and saved, and old timelines read as without them", () => {
  const json = JSON.stringify({
    clips: [{ id: "c", material_id: 1, start: 0, end: 9, volume: 0.25 }],
    audio_tracks: [{ id: "t", items: [{ id: "m", clip_id: "c", ...music(1, 4, { fade_in: 1.5 }) }] }],
  });
  const parsed = api.parseTimeline(json);
  assert.equal(parsed.clips[0].volume, 0.25);
  assert.deepEqual(plain(parsed.audio_tracks[0].items[0]), { id: "m", clip_id: "c", ...music(1, 4, { fade_in: 1.5 }) });
  assert.deepEqual(plain(api.parseTimeline(JSON.stringify({ clips: [] })).audio_tracks), []);
  assert.deepEqual(plain(api.emptyTimeline().audio_tracks), []);
});

test("audio is added onto the top track free, follows its clip and is heard like an overlay", () => {
  // a shows 10-20 at 0-10, b shows 0-5 at 10-15.
  let t = timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]);
  const first = api.addAudio(t, music(0, 0), 2, 20);
  t = first.timeline;
  // Playing on past the end of the main track.
  assert.deepEqual(plain(api.placeAudio(t).map((p) => [p.item.id, p.track, p.start, p.end])), [[first.id, 0, 2, 22]]);
  assert.equal(api.timelineDuration(t), 22);
  const second = api.addAudio(t, { kind: "material", material_id: 3, source_start: 0, volume: 1 }, 5, 2);
  t = second.timeline;
  // The top track is taken there, so it goes on a new one below.
  assert.deepEqual(plain(api.placeAudio(t).map((p) => [p.item.id, p.track])), [[first.id, 0], [second.id, 1]]);
  assert.deepEqual(plain([...api.timelineMaterials(t)]), [1, 2, 3]);
  assert.deepEqual(plain([...api.timelineAudio(t)]), [9]);
  // Moving clip b first moves the sound that starts over a along with a.
  const moved = api.moveClip(t, "b", 0);
  assert.deepEqual(plain(api.placeAudio(moved).find((p) => p.item.id === second.id)).start, 10);
});

test("an audio item moved, trimmed or split keeps playing the same sound", () => {
  let t = withAudio(timeline([clip("a", 1, 0, 30)]), [[{ clip_id: "a", ...music(4, 10, { fade_in: 1, fade_out: 2 }) }]]);
  const id = "s00";
  // The source time heard at each project time.
  const heard = (timeline, time, item = id) => {
    const placed = api.placeAudio(timeline).find((p) => p.item.id === item && time >= p.start && time < p.end);
    return placed ? placed.item.source_start + placed.skip + time - placed.start : null;
  };
  assert.equal(heard(t, 6), 3);
  const trimmed = api.trimAudio(t, id, "start", 6, 20);
  assert.deepEqual(plain(api.placeAudio(trimmed).map((p) => [p.start, p.end])), [[6, 14]]);
  assert.equal(heard(trimmed, 6), 3);
  // No earlier than the start of its source, nor later than its end.
  assert.equal(api.placeAudio(api.trimAudio(t, id, "start", 0, 20))[0].start, 3);
  assert.equal(api.placeAudio(api.trimAudio(t, id, "end", 40, 20))[0].end, 23);
  const moved = api.moveAudio(t, id, 10, { track: 0 });
  assert.equal(heard(moved, 12), 3);
  const split = api.splitAudio(t, id, 8);
  const parts = api.placeAudio(split.timeline).map((p) => [p.start, p.end, p.item.fade_in ?? 0, p.item.fade_out ?? 0]);
  // The fade in stays before the cut and the fade out after it.
  assert.deepEqual(plain(parts), [[4, 8, 1, 0], [8, 14, 0, 2]]);
  assert.equal(api.placeAudio(split.timeline)[1].item.id, split.id);
  assert.equal(heard(split.timeline, 9, split.id), 6);
  t = api.editAudio(t, id, (item) => ({ ...item, volume: 0.1 }));
  assert.equal(api.findAudio(t, id).volume, 0.1);
  assert.equal(api.removeAudio(t, id).audio_tracks.length, 0);
});

test("audio of a deleted clip plays on over the clip after it, as the backend moves it", () => {
  // a shows 10-20 at 0-10, b shows 0-5 at 10-15.
  const t = withAudio(timeline([clip("a", 1, 10, 20), clip("b", 2, 0, 5)]), [
    [
      // Heard from 5 s into clip a.
      { clip_id: "a", ...music(15, 8) },
      // Its first 2 s are cut off with the head of clip a.
      { clip_id: "a", ...music(8, 5) },
      { clip_id: "b", ...music(1, 2) },
    ],
  ]);
  const removed = api.removeClip(t, "a");
  const items = removed.audio_tracks[0].items.map((item) => [item.clip_id, item.start, item.source_start, item.duration]);
  assert.deepEqual(plain(items), [["b", 0, 1, 8], ["b", 0, 3, 3], ["b", 1, 1, 2]]);
  // With no clip after it, the sound goes with its clip.
  assert.deepEqual(plain(api.removeClip(removed, "b").audio_tracks), []);
  // Settled onto tracks of their own, as they now overlap.
  assert.equal(api.settleTracks(removed).audio_tracks.length, 3);
});

test("splitting a clip anchors the audio after the cut to the new clip, which keeps the clip's volume", () => {
  const t = withAudio(timeline([{ ...clip("a", 1, 0, 10), volume: 0.5 }]), [[{ clip_id: "a", ...music(2, 1) }, { clip_id: "a", ...music(6, 1) }]]);
  const { timeline: split, clipId } = api.splitClip(t, 5);
  assert.deepEqual(plain(split.clips.map((c) => c.volume)), [0.5, 0.5]);
  assert.deepEqual(plain(split.audio_tracks[0].items.map((item) => item.clip_id)), ["a", clipId]);
  assert.deepEqual(plain(api.placeAudio(split).map((p) => p.start)), [2, 6]);
});

test("sounds of deleted materials and audio files leave a timeline being edited", () => {
  const base = withAudio(timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 10)]), [
    [{ clip_id: "a", ...music(1, 2) }, { clip_id: "b", kind: "material", material_id: 3, source_start: 0, volume: 1, start: 1, duration: 2 }],
    [{ clip_id: "a", ...music(5, 2, { audio_id: 4 }) }],
  ]);
  // The backend deleted material 1, so clip a, and material 3 and audio file 9.
  // The backend keeps both the surviving track's id and its item's id.
  const kept = base.audio_tracks[1];
  const remote = { ...timeline([clip("b", 2, 0, 10)]), audio_tracks: [
    { ...kept, items: [{ ...kept.items[0], clip_id: "b", start: 0 }] },
  ] };
  const local = api.editAudio(base, "s10", (item) => ({ ...item, volume: 1 }));
  const merged = api.mergeRemoteTimeline(local, base, remote);
  // The sound of file 4, edited here, moved onto clip b with clip a gone.
  assert.deepEqual(plain(merged.audio_tracks.map((track) => track.items.map((item) => [item.id, item.clip_id, item.volume]))), [[["s10", "b", 1]]]);
  assert.equal(api.mergeRemoteTimeline(base, base, base), base);
});

test("ducking follows visible audible dialogue, merging overlaps and brief pauses once", () => {
  const t = timeline(
    [clip("a", 1, 10, 15), clip("b", 2, 0, 2), { ...clip("c", 1, 0, 2), volume: 0 }],
    [sub("later", "a", 12.5, 13), sub("nested", "a", 11.5, 11.8), sub("first", "a", 11, 12),
      sub("trim", "a", 14, 16), sub("hidden", "a", 8, 10), sub("silent", "b", 0, 2),
      sub("muted", "c", 0, 2), sub("gone", "missing", 0, 99), sub("blank", "a", 10, 15, "  \n")],
  );
  const spans = api.dialogueSpans(api.visibleSubtitles(t), new Set([1]));
  assert.deepEqual(plain(spans), [{ start: 1, end: 3 }, { start: 4, end: 5 }]);
  const low = 10 ** (-12 / 20);
  const item = music(0, 6, { duck_db: 12 });
  const points = api.duckEnvelope({ item, start: 0.925, end: 3.225 }, spans);
  assert.equal(points.length, 4);
  assert.deepEqual(plain(points.slice(1, 3)), [[1, low], [3, low]]);
  for (const i of [0, 3]) assert.ok(Math.abs(points[i][1] - (1 + low) / 2) < 1e-10);
  assert.deepEqual(plain(api.duckEnvelope({ item, start: 1.5, end: 2.8 }, spans)), [[1.5, low], [2.8, low]]);
  for (const [start, end] of [[0, 0.85], [5.45, 9], [2, 2]]) {
    assert.equal(api.duckEnvelope({ item, start, end }, spans), undefined);
  }
  for (const duck_db of [undefined, 0, -1, 0.5, NaN, 25]) {
    assert.equal(api.duckEnvelope({ item: { ...item, duck_db }, start: 0, end: 9 }, spans), undefined);
  }
  assert.equal(api.duckEnvelope({ item: { ...item, volume: 0 }, start: 0, end: 9 }, spans), undefined);
  assert.equal(api.duckEnvelope({ item, start: 0, end: 9 }, []), undefined);
});

test("ducking survives save, trim and audio split without baking in gain or source time", () => {
  const t = withAudio(timeline([clip("a", 1, 10, 15)], [sub("speech", "a", 9, 12)]), [
    [{ clip_id: "a", ...music(9, 5, { duck_db: 24, fade_in: 1, fade_out: 1 }) }],
  ]);
  const restored = api.parseTimeline(JSON.stringify(t));
  const spans = api.dialogueSpans(api.visibleSubtitles(restored), new Set([1]));
  const [placed] = api.placeAudio(restored);
  assert.equal(placed.skip, 1);
  assert.deepEqual(plain(api.duckEnvelope(placed, spans)), [[0, 10 ** -1.2], [2, 10 ** -1.2], [2.45, 1], [4, 1]]);
  const split = api.splitAudio(restored, placed.item.id, 1.5);
  const [left, right] = api.placeAudio(split.timeline);
  for (const part of [left, right]) {
    assert.equal(part.item.duck_db, 24);
    assert.equal(part.item.volume, 0.5);
    assert.equal(api.duckEnvelope(part, spans)[0][1], 10 ** -1.2);
  }
});

test("audio fades use the heard duration without changing the saved item", () => {
  for (const [fade_in, fade_out, length, expected] of [
    [undefined, undefined, 4, { fadeIn: 0, fadeOut: 0 }],
    [1, 2, 4, { fadeIn: 1, fadeOut: 2 }],
    [6, 2, 4, { fadeIn: 3, fadeOut: 1 }],
    [6, 2, 1, { fadeIn: 0.75, fadeOut: 0.25 }],
    [-1, 6, 4, { fadeIn: 0, fadeOut: 4 }],
    [6, -1, 4, { fadeIn: 4, fadeOut: 0 }],
    [6, 2, 0, { fadeIn: 0, fadeOut: 0 }],
  ]) {
    const item = Object.freeze({ ...music(0, 20), fade_in, fade_out });
    const placed = Object.freeze({ item, track: 0, start: 2, end: 2 + length, skip: 0 });
    assert.deepEqual(plain(api.audioFades(placed)), expected);
  }
});

test("an audio item fades over the part heard, as export fades it", () => {
  const placed = (fade_in, fade_out) => ({ item: { ...music(0, 4), fade_in, fade_out }, track: 0, start: 2, end: 6, skip: 0 });
  const gains = (item) => [2, 2.5, 3, 4, 5.5, 6].map((time) => api.fadeGain(item, time));
  assert.deepEqual(gains(placed(1, 1)), [0, 0.5, 1, 1, 0.5, 0]);
  assert.deepEqual(gains(placed(0, 0)), [1, 1, 1, 1, 1, 1]);
  // Fades longer than the item share it: here 3 s in and 1 s out.
  assert.deepEqual(gains(placed(6, 2)), [0, 0.5 / 3, 1 / 3, 2 / 3, 0.5, 0]);
});

const kinded = (id, kind, ...items) => ({ id, kind, items });
const layout = (t) => plain(t.tracks.map((tr) => [tr.kind, tr.items.map((i) => i.id)]));

test("tracks from before kinds split into a video track with a sticker track over it", () => {
  const json = JSON.stringify({
    clips: [clip("a", 1, 0, 10)],
    tracks: [
      { id: "mixed", items: [text("x", "a", 0, 1), pip("v", "a", 2, 1), text("y", "a", 4, 1)] },
      { id: "texts", items: [text("z", "a", 0, 1)] },
      { id: "kept", kind: "video", items: [pip("w", "a", 0, 1)] },
    ],
  });
  const parsed = api.parseTimeline(json);
  assert.deepEqual(layout(parsed), [["video", ["v"]], ["sticker", ["x", "y"]], ["sticker", ["z"]], ["video", ["w"]]]);
  assert.deepEqual(plain(parsed.tracks.map((tr) => tr.id)), ["mixed", "mixeds", "texts", "kept"]);
  // Drawn in the same order as before.
  assert.deepEqual(plain(api.placeOverlays(parsed).map((p) => p.item.id)), ["v", "x", "y", "z", "w"]);
  assert.deepEqual(layout(api.parseTimeline(JSON.stringify(parsed))), layout(parsed));
});

test("overlays are added onto tracks of their kind, a new video track just over the main one", () => {
  let t = withTracks(timeline([clip("a", 1, 0, 10)]), kinded("s", "sticker", text("x", "a", 0, 2)));
  const video = { kind: "video", material_id: 9, source_start: 0, volume: 1, element: { x: 960, y: 540, width: 1920, rotation: 0 } };
  const first = api.addOverlay(t, video, 5, 1);
  t = first.timeline;
  assert.deepEqual(layout(t), [["video", [first.id]], ["sticker", ["x"]]]);
  // Free on the sticker track, but a sticker track does not take a video.
  const second = api.addOverlay(t, video, 5.5, 1);
  assert.deepEqual(layout(second.timeline), [["video", [first.id]], ["video", [second.id]], ["sticker", ["x"]]]);
  // A text skips the video tracks below for the sticker track; aimed at a
  // video track, it gets a sticker track of its own above it.
  const third = api.addOverlay(t, { kind: "text", element: { content: "t" } }, 5, 1);
  assert.deepEqual(layout(third.timeline), [["video", [first.id]], ["sticker", ["x", third.id]]]);
  const aimed = api.addOverlay(t, { kind: "text", element: { content: "t" } }, 5, 1, { track: 0 });
  assert.deepEqual(layout(aimed.timeline), [["video", [first.id]], ["sticker", [aimed.id]], ["sticker", ["x"]]]);
  assert.deepEqual(plain(api.overlayTarget(t, "sticker", { track: 0 }, 0, 1)), { insert: 1 });
  assert.deepEqual(plain(api.overlayTarget(t, "sticker", { track: 1 }, 3, 4)), { track: 1 });
  // Moved onto a video track, a text lands on a new sticker track above it.
  assert.deepEqual(layout(api.moveOverlay(t, "x", 0, { track: 0 })), [["video", [first.id]], ["sticker", ["x"]]]);
  // Lifted apart by settling, a track keeps its kind.
  const crowded = withTracks(t, kinded("v", "video", pip("p", "a", 0, 3), pip("q", "a", 1, 3)));
  assert.deepEqual(layout(api.settleOverlays(crowded)), [["video", ["p"]], ["video", ["q"]]]);
});

test("moving a layer up or down passes a track of the other kind", () => {
  const t = withTracks(
    timeline([clip("a", 1, 0, 10)]),
    kinded("v", "video", pip("p", "a", 0, 2)),
    kinded("s", "sticker", text("x", "a", 0, 2), text("y", "a", 5, 2)),
    kinded("w", "video", pip("q", "a", 5, 2)),
  );
  // The only item of its track swaps places with the sticker track.
  assert.deepEqual(layout(api.shiftOverlay(t, "p", 1)), [["sticker", ["x", "y"]], ["video", ["p"]], ["video", ["q"]]]);
  // One of two goes onto a track of its own past the neighbour.
  assert.deepEqual(layout(api.shiftOverlay(t, "y", 1)), [["video", ["p"]], ["sticker", ["x"]], ["video", ["q"]], ["sticker", ["y"]]]);
  assert.deepEqual(layout(api.shiftOverlay(t, "x", -1)), [["sticker", ["x"]], ["video", ["p"]], ["sticker", ["y"]], ["video", ["q"]]]);
  assert.equal(api.canShiftOverlay(t, "q", 1), false);
  assert.equal(api.canShiftOverlay(t, "p", -1), false);
  // A copy goes onto a new track of its kind just above.
  const copy = api.duplicateOverlay(t, "p");
  assert.deepEqual(layout(copy.timeline)[1], ["video", [copy.id]]);
});

test("a clip lifted off the main track shows on a video track and takes what is anchored to it along", () => {
  // a 0-10, b (2-8 of material 2) 10-16, c 16-26.
  const t = withAudio(
    {
      ...withTracks(
        timeline([clip("a", 1, 0, 10), { ...clip("b", 2, 2, 8), volume: 0.5 }, clip("c", 3, 0, 10)], [
          sub("sa", "a", 1, 2),
          { ...sub("sb", "b", 3, 4), local_asr: "unscored" },
          sub("hidden", "b", 0, 1),
        ]),
        kinded("s", "sticker", text("on-b", "b", 4, 1), text("on-c", "c", 1, 1)),
      ),
    },
    [[{ clip_id: "b", ...music(2, 3) }]],
  );
  const element = { x: 960, y: 540, width: 1920, rotation: 0 };
  const result = api.clipToOverlay(t, "b", 3, { insert: 0 }, element);
  const next = result.timeline;
  // The main track closes up: a 0-10, c 10-20.
  assert.deepEqual(plain(next.clips.map((c) => c.id)), ["a", "c"]);
  const pipSpan = api.placeOverlays(next).find((p) => p.item.id === result.id);
  assert.deepEqual(plain([pipSpan.track, pipSpan.start, pipSpan.end]), [0, 3, 9]);
  assert.deepEqual(
    plain(api.findOverlay(next, result.id)),
    { id: result.id, kind: "video", clip_id: "a", start: 3, duration: 6, material_id: 2, source_start: 2, volume: 0.5, element },
  );
  // Its subtitle and sticker show where they did over it; the hidden subtitle goes.
  assert.deepEqual(plain(api.visibleSubtitles(next).map((s) => [s.subtitle.id, s.start, s.end])), [["sa", 1, 2], ["sb", 4, 5]]);
  assert.equal(next.subtitles.find((s) => s.id === "sb").local_asr, undefined);
  assert.deepEqual(spans(next).filter(([id]) => id !== result.id), [["on-b", 1, 5, 6, 0], ["on-c", 1, 11, 12, 0]]);
  assert.deepEqual(plain(api.placeAudio(next).map((p) => [p.start, p.end, p.item.source_start])), [[3, 6, 1]]);
  // The main track keeps a clip.
  assert.equal(api.canLiftClip(t, "b"), true);
  assert.equal(api.clipToOverlay(timeline([clip("a", 1, 0, 10)]), "a", 0, { insert: 0 }, element), null);
  // Nor when what stays is too short to show it over.
  const short = timeline([clip("a", 1, 0, 10), clip("b", 2, 0, 0.05)]);
  assert.equal(api.canLiftClip(short, "a"), false);
  assert.equal(api.canLiftClip(short, "b"), true);
});

test("a video overlay dropped on the main track becomes a clip of what it shows", () => {
  // v shows 21-24 of material 9 from 4 of clip a, which starts at 5: 1 s is hidden.
  const t = withTracks(timeline([clip("a", 1, 5, 15), clip("b", 2, 0, 5)]), kinded("v", "video", { ...pip("v", "a", 4, 3, 9, 20), volume: 0.3 }));
  const { timeline: next, clipId } = api.overlayToClip(t, "v", 1, 0);
  assert.deepEqual(plain(next.clips.map((c) => [c.id === clipId ? "new" : c.id, c.material_id, c.start, c.end, c.volume ?? 1])), [
    ["a", 1, 5, 15, 1],
    ["new", 9, 21, 23, 0.3],
    ["b", 2, 0, 5, 1],
  ]);
  assert.deepEqual(plain(next.tracks), []);
  assert.equal(api.overlayToClip(withTracks(t, kinded("s", "sticker", text("x", "a", 6, 1))), "x", 0, 0).clipId, null);
});

const selection = (more = {}) => ({ clips: [], subtitles: [], overlays: [], audio: [], ...more });
const subtitleSpans = (t) => plain(api.visibleSubtitles(t).map(({ subtitle, start, end }) => [subtitle.id, start, end]));
const audioSpans = (t) => plain(api.placeAudio(t).map(({ item, start, end }) => [item.id, start, end]));
const sound = (id, clip_id, start, duration, source_start = 0) => ({
  id, clip_id, ...music(start, duration, { source_start }),
});

test("group secondary movement clamps one shared delta at both ends", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 0, 20)], [sub("s", "a", 10, 13), sub("unselected", "a", 2, 3)]),
      track("v", pip("v", "a", 1, 2))),
    audio_tracks: [track("music", sound("m", "a", 5, 3))],
    danmu: true,
  };
  const chosen = selection({ subtitles: ["s"], overlays: ["v"], audio: ["m"] });
  const before = plain(t);
  const left = api.moveTimelineSelection(t, chosen, -100);
  assert.deepEqual(subtitleSpans(left), [["unselected", 2, 3], ["s", 9, 12]]);
  assert.deepEqual(spans(left), [["v", 0, 0, 2, 0]]);
  assert.deepEqual(audioSpans(left), [["m", 4, 7]]);
  const right = api.moveTimelineSelection(t, chosen, 100);
  assert.deepEqual(subtitleSpans(right), [["unselected", 2, 3], ["s", 17, 20]]);
  assert.deepEqual(spans(right), [["v", 0, 8, 10, 0]]);
  assert.deepEqual(audioSpans(right), [["m", 12, 15]]);
  assert.equal(right.tracks[0].id, "v");
  assert.equal(right.audio_tracks[0].id, "music");
  assert.equal(right.subtitles[1], t.subtitles[1]);
  assert.equal(right.clips, t.clips);
  assert.equal(right.danmu, true);
  assert.equal(right.render_settings, t.render_settings);
  assert.deepEqual(plain(t), before);
});

test("track groups limit starts, not ends, to the main track", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 0, 10)]), track("v", pip("v", "a", 7, 6))),
    audio_tracks: [track("music", sound("m", "a", 8, 5))],
  };
  const moved = api.moveTimelineSelection(t, selection({ overlays: ["v"], audio: ["m"] }), 20);
  const videoStart = api.placeOverlays(moved)[0].start;
  const audioStart = api.placeAudio(moved)[0].start;
  assert.ok(Math.abs(audioStart - (10 - api.MIN_OVERLAY_DURATION)) < 1e-9);
  assert.ok(Math.abs(videoStart - 8.9) < 1e-9);
  assert.equal(api.findOverlay(moved, "v").duration, 6);
  assert.equal(api.findAudio(moved, "m").duration, 5);
  assert.ok(api.timelineDuration(moved) > 10);
});

test("selected neighbours move simultaneously before collision settling", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 0, 20)]),
      track("stickers", text("x", "a", 1, 2), text("y", "a", 3, 2), text("fixed", "a", 8, 2))),
    audio_tracks: [track("music", sound("m1", "a", 1, 2), sound("m2", "a", 3, 2), sound("fixed-m", "a", 8, 2))],
  };
  const chosen = selection({ overlays: ["x", "y"], audio: ["m1", "m2"] });
  const moved = api.moveTimelineSelection(t, chosen, 2);
  assert.equal(moved.tracks.length, 1);
  assert.equal(moved.audio_tracks.length, 1);
  assert.equal(moved.tracks[0].id, "stickers");
  assert.equal(moved.audio_tracks[0].id, "music");
  assert.deepEqual(spans(moved), [["x", 0, 3, 5, 0], ["y", 0, 5, 7, 0], ["fixed", 0, 8, 10, 0]]);
  assert.deepEqual(audioSpans(moved), [["m1", 3, 5], ["m2", 5, 7], ["fixed-m", 8, 10]]);
  const collided = api.moveTimelineSelection(t, chosen, 4);
  assert.equal(collided.tracks.length, 2);
  assert.deepEqual(spans(collided), [["x", 0, 5, 7, 0], ["y", 0, 7, 9, 0], ["fixed", 1, 8, 10, 0]]);
  assert.equal(collided.tracks[0].id, "stickers");
  assert.equal(collided.audio_tracks.length, 2);
  assert.deepEqual(audioSpans(collided), [["m1", 5, 7], ["m2", 7, 9], ["fixed-m", 8, 10]]);
  assert.equal(collided.audio_tracks[1].items[0].id, "fixed-m");
});

test("batch movement preserves the visible source after head trims", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 10, 30)], [sub("s", "a", 9, 12)]),
      track("v", pip("v", "a", 9, 4, 9, 20))),
    audio_tracks: [track("music", sound("m", "a", 8, 5, 30))],
  };
  const moved = api.moveTimelineSelection(t, selection({ subtitles: ["s"], overlays: ["v"], audio: ["m"] }), 4);
  assert.deepEqual(subtitleSpans(moved), [["s", 4, 6]]);
  assert.deepEqual(spans(moved), [["v", 0, 4, 7, 0]]);
  assert.deepEqual(audioSpans(moved), [["m", 4, 7]]);
  assert.equal(api.findOverlay(moved, "v").source_start, 21);
  assert.equal(api.findAudio(moved, "m").source_start, 32);
  assert.equal(api.findAudio(moved, "m").duration, 3);
  assert.equal(api.findOverlay(t, "v").source_start, 20);
});

test("secondary groups re-anchor across cuts using current subtitle rules", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 10, 15), clip("b", 2, 20, 25)], [sub("s", "a", 11, 14)]),
      track("v", pip("v", "a", 11, 3, 9, 7))),
    audio_tracks: [track("music", sound("m", "a", 11, 3, 9))],
  };
  const chosen = selection({ subtitles: ["s"], overlays: ["v"], audio: ["m"] });
  const moved = api.moveTimelineSelection(t, chosen, 5);
  assert.deepEqual(plain(moved.subtitles[0]), sub("s", "b", 21, 24));
  assert.deepEqual(subtitleSpans(moved), [["s", 6, 9]]);
  assert.equal(api.findOverlay(moved, "v").clip_id, "b");
  assert.equal(api.findOverlay(moved, "v").source_start, 7);
  assert.equal(api.findAudio(moved, "m").clip_id, "b");
  assert.deepEqual(audioSpans(moved), [["m", 6, 9]]);
  // The persisted subtitle model is clipped to one anchor clip, unlike media.
  const acrossCut = api.moveTimelineSelection(t, chosen, 2);
  assert.deepEqual(subtitleSpans(acrossCut), [["s", 3, 5]]);
  assert.deepEqual(spans(acrossCut), [["v", 0, 3, 6, 0]]);
});

test("main selection reorders in original order among unselected clips and carries anchors once", () => {
  const t = {
    ...withTracks(timeline([
      clip("a", 1, 10, 14), clip("b", 2, 20, 23), clip("c", 3, 30, 32), clip("d", 4, 40, 45),
    ], [sub("attached", "a", 11, 12), sub("follow", "d", 41, 42)]),
    track("v", pip("attached-v", "c", 30, 1), pip("follow-v", "d", 41, 1))),
    audio_tracks: [track("music", sound("attached-m", "a", 11, 1), sound("follow-m", "d", 41, 1))],
  };
  // mainIndex=1 is between b and d after removing a and c. delta is only a
  // drag signal here: actual displacement of first selected a is +3, not +99.
  const chosen = selection({
    clips: ["c", "a", "a"], subtitles: ["attached", "follow"],
    overlays: ["attached-v", "follow-v"], audio: ["attached-m", "follow-m"],
  });
  const moved = api.moveTimelineSelection(t, chosen, 99, 1);
  assert.deepEqual(plain(moved.clips.map((c) => c.id)), ["b", "a", "c", "d"]);
  assert.deepEqual(plain(api.placeClips(moved).map((c) => c.offset)), [0, 3, 7, 9]);
  assert.equal(api.mainDuration(moved), api.mainDuration(t));
  assert.deepEqual(subtitleSpans(moved), [["attached", 4, 5], ["follow", 13, 14]]);
  assert.deepEqual(spans(moved), [["attached-v", 0, 7, 8, 0], ["follow-v", 0, 13, 14, 0]]);
  assert.deepEqual(audioSpans(moved), [["attached-m", 4, 5], ["follow-m", 13, 14]]);
  assert.equal(moved.subtitles[0], t.subtitles[0]);
  assert.equal(api.findOverlay(moved, "attached-v"), api.findOverlay(t, "attached-v"));
  assert.equal(api.findAudio(moved, "attached-m"), api.findAudio(t, "attached-m"));
});

test("contiguous main selection keeps its anchors and source trims unchanged", () => {
  const t = {
    ...withTracks(timeline([clip("a", 1, 10, 15), clip("b", 2, 20, 24), clip("c", 3, 30, 33)],
      [sub("s", "a", 11, 12)]), track("v", pip("v", "a", 9, 3, 9, 7))),
    audio_tracks: [track("music", sound("m", "b", 19, 3, 8))],
  };
  const moved = api.moveTimelineSelection(t, selection({ clips: ["b", "a"], subtitles: ["s"], overlays: ["v"], audio: ["m"] }), 1, 1);
  assert.deepEqual(plain(moved.clips.map((c) => c.id)), ["c", "a", "b"]);
  assert.deepEqual(plain(api.placeClips(moved).map((c) => c.offset)), [0, 3, 8]);
  assert.deepEqual(subtitleSpans(moved), [["s", 4, 5]]);
  assert.deepEqual(spans(moved), [["v", 0, 3, 5, 1]]);
  assert.deepEqual(audioSpans(moved), [["m", 8, 10]]);
  assert.equal(moved.tracks, t.tracks);
  assert.equal(moved.audio_tracks, t.audio_tracks);
  assert.equal(moved.subtitles, t.subtitles);
});

test("main reorder rejects out-of-bounds explicit secondary offsets without partial edits", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 5), clip("b", 2, 0, 5)],
    [sub("tail", "b", 4, 5)]), track("v", pip("head", "a", 0, 2)));
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["a"], subtitles: ["tail"] }), 1, 1), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["b"], overlays: ["head"] }), -1, 0), t);
});

test("secondary anchors elsewhere are restored even when first main offset stays the same", () => {
  const t = withTracks(timeline([clip("a", 1, 0, 5), clip("b", 2, 0, 5), clip("c", 3, 0, 5)],
    [sub("s", "b", 1, 2)]), track("v", pip("v", "b", 2, 1)));
  const moved = api.moveTimelineSelection(t, selection({ clips: ["a", "c"], subtitles: ["s"], overlays: ["v"] }), 1, 0);
  assert.deepEqual(plain(moved.clips.map((c) => c.id)), ["a", "c", "b"]);
  assert.deepEqual(subtitleSpans(moved), [["s", 6, 7]]);
  assert.deepEqual(spans(moved), [["v", 0, 7, 8, 0]]);
  assert.equal(moved.subtitles[0].clip_id, "c");
  assert.equal(api.findOverlay(moved, "v").clip_id, "c");
});

test("batch movement no-ops retain identity and ignore unknown or hidden IDs", () => {
  const t = withTracks(timeline([clip("a", 1, 10, 20)], [sub("hidden-s", "a", 0, 1)]),
    track("v", pip("v", "a", 10, 2), pip("hidden-v", "a", 20, 1)));
  for (const delta of [0, NaN, Infinity, -Infinity]) {
    assert.equal(api.moveTimelineSelection(t, selection({ overlays: ["v"] }), delta), t);
  }
  assert.equal(api.moveTimelineSelection(t, selection(), 2), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["missing"], subtitles: ["missing"], overlays: ["missing"], audio: ["missing"] }), 2), t);
  assert.equal(api.moveTimelineSelection(t, selection({ subtitles: ["hidden-s"], overlays: ["hidden-v"] }), 2), t);
  assert.equal(api.moveTimelineSelection(t, selection({ overlays: ["v"] }), -10), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["a"], overlays: ["v"] }), 2), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["a"] }), 2, NaN), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["a"] }), 2, 0), t);
  assert.equal(api.moveTimelineSelection(t, selection({ clips: ["a"] }), 0, 1), t);
  const empty = api.emptyTimeline();
  assert.equal(api.moveTimelineSelection(empty, selection({ clips: ["missing"] }), 2), empty);
  const moved = api.moveTimelineSelection(t, selection({ overlays: ["missing", "v", "v"] }), 2);
  assert.equal(api.placeOverlays(moved)[0].start, 2);
  assert.equal(api.findOverlay(moved, "hidden-v"), api.findOverlay(t, "hidden-v"));
});

test("fixed output canvases are independent of source orientation and survive reopening", () => {
  for (const [resolution, width, height] of [
    ["4k", 3840, 2160], ["2k", 2560, 1440], ["1080p", 1920, 1080],
    ["portrait", 1080, 1920], ["square", 1080, 1080],
  ]) {
    for (const [sourceWidth, sourceHeight] of [[1280, 720], [720, 1280], [1080, 1080]]) {
      assert.deepEqual(plain(api.renderDimensions(resolution, sourceWidth, sourceHeight)), { width, height });
    }
    assert.equal(api.parseTimeline(JSON.stringify({ render_settings: { resolution } })).render_settings.resolution, resolution);
  }
});

test("original resolution preserves source dimensions and rounds up to even sizes", () => {
  assert.deepEqual(plain(api.renderDimensions("original", 1280, 720)), { width: 1280, height: 720 });
  assert.deepEqual(plain(api.renderDimensions("original", 720, 1280)), { width: 720, height: 1280 });
  assert.deepEqual(plain(api.renderDimensions("original", 853, 479)), { width: 854, height: 480 });
  assert.deepEqual(plain(api.renderDimensions("original", 479, 853)), { width: 480, height: 854 });
  assert.deepEqual(plain(api.renderDimensions("original", 1080, 1080)), { width: 1080, height: 1080 });
  assert.equal(api.normalizeRenderSettings({ resolution: "unknown" }).resolution, "original");
});
