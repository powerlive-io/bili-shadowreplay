import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

async function loadModule() {
  const source = await readFile(new URL("../../src/lib/platform.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const module = new vm.SourceTextModule(outputText, { context: vm.createContext({}) });
  await module.link(() => { throw new Error("platform helpers must have no runtime dependencies"); });
  await module.evaluate();
  return module.namespace;
}

test("platform labels fall back to the id, and to 未知 when missing", async () => {
  const { platformLabel } = await loadModule();
  assert.equal(platformLabel("bilibili"), "B站");
  assert.equal(platformLabel("Douyu"), "斗鱼");
  assert.equal(platformLabel("youtube"), "YouTube");
  assert.equal(platformLabel("rtmp"), "RTMP 推流");
  assert.equal(platformLabel("someplace"), "someplace");
  assert.equal(platformLabel(undefined), "未知");
  assert.equal(platformLabel(""), "未知");
});

test("unknown platform labels cannot resolve inherited object properties", async () => {
  const { platformLabel } = await loadModule();
  for (const platform of ["constructor", "Constructor", "__proto__", "__PROTO__"]) {
    assert.equal(platformLabel(platform), platform);
  }
});

test("room and account dialogs keep their platform order and full Bilibili label", async () => {
  const { roomPlatformOptions, accountPlatformOptions } = await loadModule();
  const tabs = options => Array.from(options, ({ id, label }) => [id, label]);
  assert.deepEqual(tabs(roomPlatformOptions), [
    ["bilibili", "哔哩哔哩"], ["douyin", "抖音"], ["douyu", "斗鱼"],
    ["huya", "虎牙"], ["kuaishou", "快手"], ["tiktok", "TikTok"],
    ["twitch", "Twitch"], ["youtube", "YouTube"], ["rtmp", "RTMP 推流"],
  ]);
  assert.deepEqual(tabs(accountPlatformOptions), [
    ["bilibili", "哔哩哔哩"], ["douyin", "抖音"], ["huya", "虎牙"],
    ["kuaishou", "快手"], ["tiktok", "TikTok"],
  ]);
});

test("room images and account avatars keep distinct platform support and fallbacks", async () => {
  const { defaultRoomImages, defaultAccountAvatar } = await loadModule();
  for (const [id, avatar, cover, account] of [
    ["bilibili", "bilibili_avatar.png", "bilibili.png", "bilibili_avatar.png"],
    ["douyin", "douyin.png", "douyin.png", "douyin.png"],
    ["douyu", "douyu.svg", "douyu.svg", "bilibili_avatar.png"],
    ["huya", "huya_avatar.png", "huya.png", "huya_avatar.png"],
    ["kuaishou", "kuaishou.svg", "kuaishou.svg", "kuaishou.svg"],
    ["tiktok", "tiktok.png", "tiktok.png", "tiktok.png"],
    ["twitch", "twitch.svg", "twitch.svg", "bilibili_avatar.png"],
    ["youtube", "youtube.svg", "youtube.svg", "youtube.svg"],
    ["rtmp", "rtmp.svg", "rtmp.svg", "bilibili_avatar.png"],
  ]) {
    const room = defaultRoomImages(id);
    assert.equal(room.avatar, `/imgs/${avatar}`, id);
    assert.equal(room.cover, `/imgs/${cover}`, id);
    assert.equal(defaultAccountAvatar(id), `/imgs/${account}`, id);
  }
  for (const id of ["unknown", "Douyin", "", "constructor", "__proto__"]) {
    const room = defaultRoomImages(id);
    assert.equal(room.avatar, "/imgs/huya_avatar.png", id);
    assert.equal(room.cover, "/imgs/huya.png", id);
    assert.equal(defaultAccountAvatar(id), "/imgs/bilibili_avatar.png", id);
  }
});

test("room deep links distinguish dialog prefill from page navigation", async () => {
  const { parseRoomDeepLink } = await loadModule();
  for (const [target, platform, canNavigate] of [
    ["live.bilibili.com/123?ref=home", "bilibili", true],
    ["live.bilibili.com/?ref=home", "bilibili", false],
    ["live.douyin.com/123", "douyin", true],
    ["www.douyu.com/?rid=123", "douyu", true],
    ["live.douyu.com/123/", "douyu", true],
    ["live.kuaishou.com/u/", "kuaishou", false],
    ["live.kuaishou.com/u/name", "kuaishou", true],
    ["live.tiktok.com/@name", "tiktok", true],
    ["twitch.tv/", "twitch", false],
    ["www.twitch.tv/name/videos", "twitch", true],
    ["m.twitch.tv/name", "twitch", true],
    ["www.youtube.com/watch?v=123", "youtube", true],
    ["youtube.com/@name/live", "youtube", true],
    ["youtu.be/123", "youtube", true],
  ]) {
    const link = parseRoomDeepLink(`bsr://${target}`);
    assert.equal(link?.platform, platform, target);
    assert.equal(link?.canNavigate, canNavigate, target);
  }
  for (const url of ["https://twitch.tv/name", "bsr://twitch.tv", "bsr://twitch.tv.example/name", "bsr://powerlive/login"]) {
    assert.equal(parseRoomDeepLink(url), null, url);
  }
});

test("live room urls follow each platform's room page", async () => {
  const { liveRoomUrl } = await loadModule();
  assert.equal(liveRoomUrl("bilibili", "167537"), "https://live.bilibili.com/167537");
  assert.equal(liveRoomUrl("douyin", "200525029536"), "https://live.douyin.com/200525029536");
  assert.equal(liveRoomUrl("douyu", "9999"), "https://www.douyu.com/9999");
  assert.equal(liveRoomUrl("huya", "660000"), "https://www.huya.com/660000");
  assert.equal(liveRoomUrl("kuaishou", "abc"), "https://live.kuaishou.com/u/abc");
  assert.equal(liveRoomUrl("tiktok", "@someone"), "https://www.tiktok.com/@someone/live");
  assert.equal(liveRoomUrl("twitch", "streamer"), "https://www.twitch.tv/streamer");
  assert.equal(liveRoomUrl("BiliBili", "1"), "https://live.bilibili.com/1");
});

test("youtube room ids map to channel, handle, legacy and video pages", async () => {
  const { liveRoomUrl } = await loadModule();
  assert.equal(liveRoomUrl("youtube", "legacy-c-Name"), "https://www.youtube.com/c/Name/live");
  assert.equal(liveRoomUrl("youtube", "legacy-user-Name"), "https://www.youtube.com/user/Name/live");
  assert.equal(liveRoomUrl("youtube", "dQw4w9WgXcQ"), "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
  assert.equal(
    liveRoomUrl("youtube", "UCxxxxxxxxxxxxxxxxxxxxxx"),
    "https://www.youtube.com/channel/UCxxxxxxxxxxxxxxxxxxxxxx/live",
  );
  assert.equal(liveRoomUrl("youtube", "handle"), "https://www.youtube.com/@handle/live");
  assert.equal(liveRoomUrl("youtube", "@handle"), "https://www.youtube.com/@handle/live");
});

test("url room ids pass through and unknown platforms have no page", async () => {
  const { liveRoomUrl } = await loadModule();
  const url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
  assert.equal(liveRoomUrl("youtube", url), url);
  assert.equal(liveRoomUrl("imported", "123"), null);
  assert.equal(liveRoomUrl("rtmp", "rtmp-obs"), null);
  assert.equal(liveRoomUrl(undefined, "123"), null);
});
