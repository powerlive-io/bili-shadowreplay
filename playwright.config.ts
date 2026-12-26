import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  globalSetup: "./e2e/build.ts",
  timeout: 120_000,
  expect: { timeout: 12_000 },
  workers: 1,
  preserveOutput: "failures-only",
  forbidOnly: !!process.env.CI,
  reporter: [["list"], ["html", { open: "never" }]],
  use: {
    actionTimeout: 15_000,
    // Chrome includes the H.264/AAC decoders needed by DVR and the editor.
    channel: "chrome",
    locale: "zh-CN",
    viewport: { width: 1600, height: 1000 },
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "retain-on-failure",
  },
});
