import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { WebSocketServer } from "ws";
import { makeStream } from "./media";
import { Submission } from "./submission";

function fixture(name: string) {
  return JSON.parse(readFileSync(`src-tauri/crates/recorder/tests/fixtures/bilibili_${name}.json`, "utf8"));
}

function danmuPacket() {
  const body = Buffer.from(
    JSON.stringify({
      cmd: "DANMU_MSG",
      info: [[0, 1, 25, 16777215, Date.now()], "E2E danmu", [42, "Viewer"], []],
    }),
  );
  // Bilibili binary header: length, header size, plain JSON, message, sequence.
  const header = Buffer.alloc(16);
  header.writeUInt32BE(16 + body.length);
  header.writeUInt16BE(16, 4);
  header.writeUInt32BE(5, 8);
  header.writeUInt32BE(1, 12);
  return Buffer.concat([header, body]);
}

export async function startPlatform(dir: string, media: string) {
  const submission = new Submission(media);
  const room = fixture("room_info");
  const user = fixture("user_info");
  const play = fixture("play_url");
  const cover = readFileSync("src-tauri/crates/ffmpeg_utils/src/image/fixtures/still.jpg");
  const cdn = { disconnected: false, dropped: 0, discoveries: 0, lastSegment: -1 };
  let started = 0;

  const server = createServer(async (req, res) => {
    const { pathname, searchParams } = new URL(req.url!, origin);
    function json(data: unknown) {
      res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(data));
    }
    switch (pathname) {
      case "/x/web-interface/nav":
        return json({
          code: 0,
          data: {
            wbi_img: {
              img_url: `${origin}/wbi/${"a".repeat(32)}.png`,
              sub_url: `${origin}/wbi/${"b".repeat(32)}.png`,
            },
          },
        });
      case "/x/space/wbi/acc/info":
        return json(
          searchParams.get("mid") === "12345"
            ? { code: 0, data: { mid: 12345, name: "E2E", face: user.data.face } }
            : user,
        );
      case "/room/v1/Room/get_info":
      case "/room/v1/Room/room_init":
        return json(room);
      case "/xlive/web-room/v1/index/getDanmuInfo":
        return json({ code: 0, data: { token: "test", host_list: [{ host: serverHost }] } });
      case "/xlive/web-room/v2/index/getRoomPlayInfo":
        cdn.discoveries++;
        return json(play);
      case "/cover.jpg":
        res.writeHead(200, { "Content-Type": "image/jpeg" }).end(cover);
        return;
      case "/index.m3u8": {
        if (!started) return void res.writeHead(404).end();
        if (cdn.disconnected) {
          cdn.dropped++;
          return req.socket.destroy();
        }
        // Reveal an advancing, eight-segment live window, not a finished VOD.
        const last = Math.min(119, 7 + Math.floor((Date.now() - started) / 1000));
        const first = last - 7;
        const lines = [
          "#EXTM3U",
          "#EXT-X-VERSION:3",
          "#EXT-X-TARGETDURATION:1",
          `#EXT-X-MEDIA-SEQUENCE:${first}`,
        ];
        for (let i = first; i <= last; i++) lines.push("#EXTINF:1.000,", `live${i}.ts`);
        res.writeHead(200, { "Content-Type": "application/vnd.apple.mpegurl" }).end(lines.join("\n") + "\n");
        return;
      }
    }
    const segment = /^\/live(\d+)\.ts$/.exec(pathname);
    if (segment && Number(segment[1]) < 120) {
      cdn.lastSegment = Number(segment[1]);
      res.writeHead(200, { "Content-Type": "video/mp2t" }).end(readFileSync(join(dir, pathname)));
      return;
    }
    if (!(await submission.handle(req, res))) res.writeHead(404).end();
  });
  const sockets = new WebSocketServer({ server, path: "/sub" });
  sockets.on("connection", (socket) => {
    socket.once("message", () => {
      const timer = setInterval(() => {
        if (started && socket.readyState === socket.OPEN) socket.send(danmuPacket());
      }, 600);
      socket.once("close", () => clearInterval(timer));
    });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address() as AddressInfo;
  const serverHost = `127.0.0.1:${port}`;
  const origin = `http://${serverHost}`;
  room.data.live_status = 0;
  room.data.user_cover = room.data.keyframe = user.data.face = `${origin}/cover.jpg`;
  // Never offer fallback CDN hosts from a future fixture refresh.
  const playurl = play.data.playurl_info.playurl;
  const [stream] = playurl.stream;
  const [format] = stream.format;
  const codec = { ...format.codec[0], base_url: "/index.m3u8", url_info: [{ host: origin, extra: "" }] };
  playurl.stream = [{ protocol_name: stream.protocol_name, format: [{ format_name: "ts", codec: [codec] }] }];
  return {
    port,
    cdn,
    submission,
    roomId: room.data.room_id as number,
    live(on: boolean) {
      if (on) makeStream(media, dir);
      started = on ? Date.now() : 0;
      room.data.live_status = Number(on);
    },
    close() {
      for (const socket of sockets.clients) socket.terminate();
      sockets.close();
      server.closeAllConnections();
      server.close();
    },
  };
}
