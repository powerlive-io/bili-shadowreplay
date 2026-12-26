import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

export default async function buildHeadless() {
  // Ask Cargo for the actual executable (including custom target dirs).
  // Never fall back to an installed BSR or a stale production build.
  const output = execFileSync(
    "cargo",
    [
      "build",
      "--locked",
      "--no-default-features",
      "--features",
      "e2e",
      "--bin",
      "bili-shadowreplay",
      "--message-format=json-render-diagnostics",
    ],
    {
      cwd: "src-tauri",
      encoding: "utf8",
      maxBuffer: 16 << 20,
      stdio: ["ignore", "pipe", "inherit"],
      env: { ...process.env, SENTRY_ENDPOINT: "", CARGO_PROFILE_DEV_DEBUG: "0" },
    },
  );
  const binary = output
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line))
    .find((line) => line.target?.name === "bili-shadowreplay" && line.executable);
  if (!binary) throw new Error("Cargo did not produce the headless E2E binary");
  process.env.BSR_E2E_BINARY = binary.executable;
  // Run Vite outside Playwright's TS loader (Tailwind loads its own config).
  process.env.BSR_E2E_DIST = resolve("test-results/web");
  execFileSync(
    process.execPath,
    ["node_modules/vite/bin/vite.js", "build", "--logLevel", "error", "--outDir", process.env.BSR_E2E_DIST],
    { stdio: "inherit" },
  );
}
