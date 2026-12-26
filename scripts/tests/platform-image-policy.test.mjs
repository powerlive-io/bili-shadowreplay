import assert from "node:assert/strict";
import test from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Some CDNs reject the BSR page's Referer. Exercise the rendered web views,
// including a cover returned by a status refresh, without depending on a live CDN.
test("platform images in every web view render directly with no-referrer", async t => {
  const entry = "virtual:platform-image-views";
  const bundle = await build({
    configFile: false, publicDir: false, logLevel: "silent",
    resolve: { conditions: ["browser", "module", "svelte"] },
    plugins: [svelte(), {
      name: "platform-image-fixture", enforce: "pre",
      resolveId(id) { if (id === entry || id === "socket.io-client") return `\0${id}`; },
      load(id) {
        if (id === "\0socket.io-client") return "export const io = () => ({ on() {}, onAny() {} });";
        if (id === `\0${entry}`) return `
          import { mount, unmount } from "svelte";
          import Account from "/src/page/Account.svelte";
          import Room from "/src/page/Room.svelte";
          import Status from "/src/lib/components/RoomStatusModal.svelte";
          const views = [
            mount(Account, { target: document.querySelector("#accounts") }),
            mount(Room, { target: document.querySelector("#rooms") }),
            mount(Status, { target: document.querySelector("#status"), props: { room: window.room, onclose() {} } }),
          ];
          window.cleanup = () => Promise.all(views.map(view => unmount(view)));
        `;
      },
    }],
    build: { write: false, rollupOptions: { input: entry, output: { format: "iife", inlineDynamicImports: true } } },
  });
  const dom = new JSDOM('<div id="accounts"></div><div id="rooms"></div><div id="status"></div>', {
    url: "https://bsr.example", runScripts: "outside-only", pretendToBeVisual: true,
  });
  const w = dom.window;
  t.after(async () => { try { await w.cleanup?.(); } finally { w.close(); } });
  w.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  w.matchMedia = () => Object.assign(new w.EventTarget(), { matches: false });
  w.localStorage.setItem("endpoint", w.location.origin);
  const cdn = "https://cdn.example";
  w.room = {
    room_info: { platform: "bilibili", room_id: "1", room_title: "Room", room_cover: `${cdn}/cover`, status: false },
    user_info: { user_id: "2", user_name: "Streamer", user_avatar: `${cdn}/streamer` },
  };
  const missingImages = {
    room_info: { ...w.room.room_info, platform: "unknown", room_cover: "" },
    user_info: { ...w.room.user_info, user_avatar: "" },
  };
  const responses = {
    get_accounts: { accounts: [
      { uid: "3", name: "Account", platform: "bilibili", avatar: `${cdn}/account` },
      { uid: "4", platform: "youtube", avatar: "" },
      { uid: "5", platform: "unknown", avatar: "invalid" },
    ] },
    get_recorder_list: { count: 2, recorders: [w.room, missingImages] },
    get_recorder_status: { recorder: { ...w.room, room_info: { ...w.room.room_info, room_cover: `${cdn}/fresh-cover` } } },
    get_storage_initialization_status: { loading: false },
    get_archives: [], get_config: {},
  };
  const unexpectedFetches = [];
  w.fetch = async url => {
    const command = new URL(url).pathname.split("/").pop();
    const data = responses[command];
    if (!data || url !== `${w.location.origin}/api/${command}`) unexpectedFetches.push(url);
    return { ok: true, json: async () => w.JSON.parse(JSON.stringify({ code: 0, data })) };
  };
  w.eval(bundle.output.find(file => file.type === "chunk").code);
  await new Promise(resolve => setImmediate(resolve));

  for (const [view, image] of [["accounts", "account"], ["rooms", "streamer"], ["rooms", "cover"], ["status", "fresh-cover"]]) {
    const img = w.document.querySelector(`#${view} img[src="${cdn}/${image}"]`);
    assert.ok(img, `${view} must display ${image} without a proxy or blob URL`);
    assert.equal(img.getAttribute("referrerpolicy"), "no-referrer", `${view}: ${image}`);
    assert.equal(img.hasAttribute("crossorigin"), false, `${view}: CDN must not need CORS`);
  }
  assert.ok(w.document.querySelector('#accounts img[src="/imgs/youtube.svg"]'));
  assert.ok(w.document.querySelector('#accounts img[src="/imgs/bilibili_avatar.png"]'));
  assert.ok(w.document.querySelector('#rooms img[alt="avatar"][src="/imgs/huya_avatar.png"]'));
  // A missing cover uses the resolved avatar before the platform's dedicated cover.
  assert.ok(w.document.querySelector('#rooms img[alt="cover"][src="/imgs/huya_avatar.png"]'));
  assert.deepEqual(unexpectedFetches, []);
});
