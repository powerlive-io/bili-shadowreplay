import { expect, test as base } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { makeMedia } from "./media";
import { startPlatform } from "./platform";

type Platform = Awaited<ReturnType<typeof startPlatform>>;
type Server = {
  platform: Platform;
  media: string;
  start(): Promise<string>;
  stop(): Promise<void>;
};
type Bsr = Pick<Platform, "cdn" | "live" | "roomId" | "submission"> & {
  media: string;
  url: string;
  restart(): Promise<void>;
  invoke<T>(command: string, args?: object): Promise<T>;
};

export { expect };
export const test = base.extend<{ bsr: Bsr; server: Server }>({
  // Register teardown before starting BSR. Playwright can time out while
  // waiting for the listener or connecting the UI, before `bsr` reaches use().
  server: async ({}, use, info) => {
    const dir = info.outputPath("server");
    mkdirSync(dir, { recursive: true });
    symlinkSync(process.env.BSR_E2E_DIST!, join(dir, "dist"), "junction");
    writeFileSync(
      join(dir, "config.toml"),
      "status_check_interval = 10\n" + readFileSync("src-tauri/config.example.toml", "utf8"),
    );
    const media = makeMedia(dir);
    const platform = await startPlatform(dir, media);
    let child: ChildProcess;
    const serverLog: string[] = [];

    async function start() {
      const server = spawn(process.env.BSR_E2E_BINARY!, [], {
        cwd: dir,
        env: {
          ...process.env,
          BSR_E2E_PORT: String(platform.port),
          BSR_API_BIND: "127.0.0.1",
          BSR_API_ALLOWED_ORIGINS: undefined,
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
          HTTP_PROXY: "http://127.0.0.1:1",
          HTTPS_PROXY: "http://127.0.0.1:1",
        },
      });
      child = server;
      serverLog.push(`Starting headless BSR (pid ${server.pid})\n`);
      return new Promise<string>((ready, reject) => {
        let listening = false;
        let boot = "";
        function capture(chunk: Buffer) {
          serverLog.push(chunk.toString());
          if (listening) return;
          boot += chunk;
          const match = boot.match(/API server listening on (http:\/\/127\.0\.0\.1:\d+)\s/);
          if (match) {
            listening = true;
            ready(match[1]);
          }
        }
        server.stdout.on("data", capture);
        server.stderr.on("data", capture);
        server.once("error", reject);
        server.once("exit", (code) => {
          if (!listening) reject(new Error(`BSR exited (${code}):\n${boot}`));
        });
      });
    }
    async function stop() {
      if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return;
      const exited = once(child, "exit");
      child.kill("SIGTERM");
      const timer = setTimeout(() => child.kill("SIGKILL"), 8000);
      await exited;
      clearTimeout(timer);
    }
    try {
      await use({ platform, media, start, stop });
    } finally {
      await stop();
      platform.close();
      if (info.status !== info.expectedStatus) {
        await info.attach("headless.log", { body: serverLog.join(""), contentType: "text/plain" });
      }
    }
  },
  bsr: async ({ page, request, server }, use) => {
    const { platform, media, start, stop } = server;
    let url = await start();

    async function connect() {
      await page.goto(url);
      // A restart may reuse the same ephemeral port (and browser storage).
      if (await page.evaluate(() => !localStorage.getItem("endpoint"))) {
        await page.getByRole("button", { name: "使用当前站点地址" }).click();
        await page.getByRole("button", { name: "连接并进入" }).click();
      }
      await expect(page.getByRole("navigation", { name: "主导航" })).toBeVisible();
    }
    async function invoke<T>(command: string, data = {}): Promise<T> {
      const response = await request.post(`${url}/api/${command}`, { data });
      if (!response.ok()) throw new Error(`${command}: ${response.status()} ${await response.text()}`);
      const result = await response.json();
      if (result.code !== 0) throw new Error(`${command}: ${result.message}`);
      return result.data;
    }
    await invoke("add_account", {
      platform: "bilibili",
      cookies: "DedeUserID=12345; SESSDATA=e2e; bili_jct=e2e",
    });
    await connect();
    await use({
      media,
      get url() {
        return url;
      },
      invoke,
      roomId: platform.roomId,
      live: platform.live,
      cdn: platform.cdn,
      submission: platform.submission,
      async restart() {
        await stop();
        url = await start();
        await connect();
      },
    });
  },
});
