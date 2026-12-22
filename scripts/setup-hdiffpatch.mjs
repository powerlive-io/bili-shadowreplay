// Release CI only. Run after restoring the Cargo cache, before tauri-action.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const version = "5.1.3";
// https://github.com/sisong/HDiffPatch/releases/tag/v5.1.3
// Recheck the hpatchz plugins and licenses/HDiffPatch.txt on upgrades.
const digests = {
  macos: "9e9d7318db1ea5607dbdde41e6614cfe5b73c589034b38ee91a79f4ca80a940c",
  windows64: "77f141386e5d8f785c1c846e10fbbc19b6c05aa00e3f59cc44670fb3f0e2ae94",
};
const windows = process.platform === "win32";
if (!(windows && process.arch === "x64") &&
    !(process.platform === "darwin" && ["arm64", "x64"].includes(process.arch))) {
  throw new Error(`Unsupported HDiffPatch platform: ${process.platform}-${process.arch}`);
}
const platform = windows ? "windows64" : "macos";
const url = `https://github.com/sisong/HDiffPatch/releases/download/v${version}/hdiffpatch_v${version}_bin_${platform}.zip`;
const destination = fileURLToPath(new URL("../src-tauri/target/hdiffpatch", import.meta.url));
fs.mkdirSync(path.dirname(destination), { recursive: true });
const temporary = fs.mkdtempSync(`${destination}.`);
try {
  const archive = path.join(temporary, "tools.zip");
  execFileSync("curl", ["--fail", "--location", "--silent", "--show-error", "--retry", "3",
    "--proto", "=https", "--output", archive, url], { stdio: "inherit" });
  const digest = createHash("sha256").update(fs.readFileSync(archive)).digest("hex");
  if (digest !== digests[platform]) throw new Error(`SHA256 mismatch for ${url}: ${digest}`);

  // Use the OS-provided bsdtar (Git for Windows' GNU tar cannot read ZIPs).
  const tar = windows ? path.join(process.env.SystemRoot, "System32/tar.exe") : "/usr/bin/tar";
  const tools = ["hdiffz", "hpatchz"].map(name => `${platform}/${name}${windows ? ".exe" : ""}`);
  execFileSync(tar, ["-xf", archive, "-C", temporary, ...tools], { stdio: "inherit" });
  for (const tool of tools) {
    const file = path.join(temporary, tool);
    if (!windows) fs.chmodSync(file, 0o755);
    execFileSync(file, ["-v"], { stdio: "inherit" });
  }
  fs.rmSync(destination, { recursive: true, force: true });
  fs.renameSync(path.join(temporary, platform), destination);
  console.log(`Installed HDiffPatch in ${destination}`);
  // Never opt local builds into packaging just because staged tools exist.
  if (process.env.GITHUB_ENV) fs.appendFileSync(process.env.GITHUB_ENV, "BSR_BUNDLE_HDIFFPATCH=1\n");
} finally {
  fs.rmSync(temporary, { recursive: true, force: true });
}
