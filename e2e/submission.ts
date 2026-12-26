import { readFile, stat } from "node:fs/promises";
import type { IncomingMessage, ServerResponse } from "node:http";
import { buffer, text } from "node:stream/consumers";

export const title = "E2E 本地视频投稿";
export const bvid = "BV1BSRE2E001";
const category = {
  parent: 0,
  parent_name: "",
  description: "",
  desc: "",
  intro_original: "",
  intro_copy: "",
  notice: "",
  copy_right: 1,
  show: true,
  rank: 1,
  max_video_count: 1,
  request_id: "e2e",
};
const localCategory = { ...category, id: 999, parent: 1, parent_name: "E2E", name: "E2E 本地分区" };

/** Hold the final response until the test observes the real in-flight task. */
export class Submission {
  private parts = new Set<string>();
  private complete = false;
  private pending?: ServerResponse;

  constructor(private media: string) {}

  get received() {
    return !!this.pending;
  }

  reply(code: number) {
    if (!this.pending) throw new Error("No validated submission to acknowledge");
    this.pending
      .writeHead(200, { "Content-Type": "application/json" })
      .end(JSON.stringify(code === 0 ? { code, data: { aid: 1, bvid } } : { code }));
    this.pending = undefined;
  }

  async handle(req: IncomingMessage, res: ServerResponse): Promise<boolean> {
    const { pathname, searchParams } = new URL(req.url ?? "/", "http://127.0.0.1");
    const cover = `http://127.0.0.1:${req.socket.localPort}/cover.jpg`;
    function reply(body: object) {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(body));
      return true;
    }

    switch (`${req.method} ${pathname}`) {
      case "GET /x/vupre/web/archive/pre": {
        const typelist = [{ ...category, id: 1, name: "E2E", children: [localCategory] }];
        return reply({ code: 0, message: "", ttl: 1, data: { typelist } });
      }
      case "POST /x/vu/web/cover/up": {
        const form = new URLSearchParams(await text(req));
        if (!form.get("cover")?.startsWith("data:image/jpeg;base64,/9j/")) return reply({ code: -400 });
        return reply({ code: 0, data: { url: cover } });
      }
      case "GET /preupload":
        return reply({
          endpoint: "//unused.invalid",
          upos_uri: "upos://e2e/video.mp4",
          auth: "e2e",
          biz_id: 42,
          chunk_size: Math.ceil((await stat(this.media)).size / 2),
        });
      case "POST /e2e/video.mp4": {
        if (searchParams.has("uploads")) {
          return reply({ bucket: "e2e", key: "video.mp4", upload_id: "local" });
        }
        const { parts } = JSON.parse(await text(req));
        this.complete =
          this.parts.size === 2 &&
          parts?.length === 2 &&
          parts[0]?.partNumber === 1 &&
          parts[1]?.partNumber === 2;
        return reply({ OK: this.complete ? 1 : 0 });
      }
      case "PUT /e2e/video.mp4": {
        const video = await readFile(this.media);
        const split = Math.ceil(video.length / 2);
        const part = searchParams.get("partNumber");
        const expected = part === "1" ? video.subarray(0, split) : video.subarray(split);
        const bytes = await buffer(req);
        const valid =
          (part === "1" || part === "2") && req.headers["x-upos-auth"] === "e2e" && expected.equals(bytes);
        if (valid) this.parts.add(part);
        return reply({ OK: valid ? 1 : 0 });
      }
      case "POST /x/vu/web/add/v3": {
        const post = JSON.parse(await text(req));
        if (
          !this.complete ||
          searchParams.get("csrf") !== "e2e" ||
          !req.headers.cookie?.includes("SESSDATA=e2e") ||
          post.title !== title ||
          post.cover !== cover ||
          post.tid !== localCategory.id ||
          post.videos?.length !== 1 ||
          post.videos[0]?.filename !== "video" ||
          post.videos[0].cid !== 42
        ) {
          return reply({ code: -400 });
        }
        this.pending = res;
        return true;
      }
      default:
        return false;
    }
  }
}
