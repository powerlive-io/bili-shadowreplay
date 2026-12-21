// Build one edge per release. The previous release still hosts its own patch;
// only the small, independently signed descriptors travel forward in latest.json.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const run = (cmd, args, options = {}) => execFileSync(cmd, args, {
  encoding: "utf8", windowsHide: true, ...options,
});
const readJson = (file) => JSON.parse(fs.readFileSync(file, "utf8"));
const stable = /^\d+\.\d+\.\d+$/;

function sha256(file) {
  const hash = createHash("sha256");
  const fd = fs.openSync(file, "r");
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  try {
    for (;;) {
      const n = fs.readSync(fd, buffer);
      if (!n) return hash.digest("hex");
      hash.update(buffer.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
}

// Must match delta/stage.rs. Use UTF-8 byte order, slash separators and LF
// regardless of the runner, and never follow links outside a bundle.
export function inventory(root) {
  const names = [];
  function collect(relative) {
    for (const item of fs.readdirSync(path.join(root, relative), { withFileTypes: true })) {
      const file = relative ? `${relative}/${item.name}` : item.name;
      if (/[\r\n\\]/.test(file)) throw new Error(`Unsupported name: ${file}`);
      if (item.isDirectory()) collect(file);
      else if (item.isFile()) names.push(file);
      else throw new Error(`Unsupported file type: ${file}`);
    }
  }
  collect("");
  names.sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
  const tree = createHash("sha256");
  let size = 0;
  for (const name of names) {
    const file = path.join(root, name);
    tree.update(`${sha256(file)}  ${name}\n`);
    size += fs.statSync(file).size;
  }
  return { hash: tree.digest("hex"), size, names };
}

export function extract(bundle, destination, windows) {
  fs.mkdirSync(destination);
  if (windows) {
    // NSIS also contains installer plugins and an installation-specific
    // uninstaller. Neither belongs to the application payload.
    run("7z", ["x", "-y", `-o${destination}`, "-x!$PLUGINSDIR", "-x!uninstall.exe", bundle]);
    return destination;
  }
  run("tar", ["-xzf", bundle, "-C", destination]);
  return path.join(destination, "bili-shadowreplay.app");
}

function checkMac(app) {
  const team = process.env.APPLE_TEAM_ID;
  if (!/^[A-Z0-9]{10}$/.test(team)) throw new Error("Missing Apple Team ID");
  for (const name of ["bili-shadowreplay", "hpatchz"]) {
    fs.accessSync(path.join(app, "Contents/MacOS", name), fs.constants.X_OK);
  }
  const requirement = `anchor apple generic and certificate leaf[subject.OU] = "${team}" and ! (entitlement["com.apple.security.cs.disable-library-validation"] exists)`;
  run("codesign", ["--verify", "--strict", "--deep", `-R=${requirement}`, app,
    path.join(app, "Contents/MacOS/hpatchz"),
    ...fs.readdirSync(path.join(app, "Contents/Frameworks")).filter((f) => f.endsWith(".dylib"))
      .map((f) => path.join(app, "Contents/Frameworks", f))]);
  run("xcrun", ["stapler", "validate", app]);
  run("spctl", ["--assess", "--type", "execute", app]);
}

export function buildPatch({ tools, oldRoot, newRoot, output, target, from, to, fullSize }) {
  const windows = target.startsWith("windows-");
  const old = inventory(oldRoot);
  const next = inventory(newRoot);
  if (windows && JSON.stringify(old.names) !== JSON.stringify(next.names)) {
    // NSIS needs to update its own uninstall instructions for layout changes.
    console.log("Windows install layout changed; start a new chain with the full installer");
    return null;
  }
  const patch = path.join(output, `${target}_${from}_to_${to}.hdiff`);
  const rebuilt = path.join(output, windows ? "rebuilt" : "rebuilt.app");
  const suffix = process.platform === "win32" ? ".exe" : "";
  run(path.join(tools, `hdiffz${suffix}`), ["-m", "-c-zstd-19", "-p-4", oldRoot, newRoot, patch]);
  run(path.join(tools, `hpatchz${suffix}`), [oldRoot, patch, rebuilt]);
  if (inventory(rebuilt).hash !== next.hash) throw new Error("Patch round-trip mismatch");
  const size = fs.statSync(patch).size;
  if (size >= fullSize) {
    console.log("Full installer is cheaper; start a new chain");
    return null;
  }
  const payload = JSON.stringify({
    target, from, to, base: old.hash, result: next.hash, sha256: sha256(patch),
    size, fullSize, unpackedSize: next.size,
  });
  return { patch, rebuilt, payload };
}

export function sign(payload, dir, credentials) {
  const file = path.join(dir, "delta.json");
  fs.writeFileSync(file, payload);
  run(process.execPath, ["scripts/tauri.mjs", "signer", "sign", file], {
    env: { ...process.env, ...credentials },
  });
  return { payload, signature: fs.readFileSync(`${file}.sig`, "utf8").trim() };
}

function publish(manifest, dir, credentials) {
  const { version: to, platforms } = manifest;
  const [[target, entry]] = Object.entries(platforms);
  const windows = target.startsWith("windows-");
  const helper = windows ? "hpatchz.exe" : "Contents/MacOS/hpatchz";
  const tools = path.resolve("src-tauri/target/hdiffpatch");
  const bundle = JSON.parse(process.env.UPDATER_ARTIFACTS)
    .find((file) => file.endsWith(windows ? "-setup.exe" : ".app.tar.gz"));
  const newRoot = extract(bundle, path.join(dir, "new"), windows);
  if (!fs.existsSync(path.join(newRoot, helper))) throw new Error(`Missing packaged ${helper}`);
  entry.deltas = [];
  // GitHub's latest published stable release, never a prerelease/draft or an
  // arbitrary preceding git tag. A release with no delta support is a boundary.
  const previous = JSON.parse(run("gh", ["api", "repos/{owner}/{repo}/releases/latest"]));
  const from = previous.tag_name.replace(/^v/, "");
  if (!stable.test(from) || !stable.test(to) ||
      from.localeCompare(to, "en", { numeric: true }) >= 0) {
    throw new Error(`Invalid stable upgrade: ${from} -> ${to}`);
  }
  function download(name) {
    const asset = previous.assets.find((item) => item.name === name);
    if (!asset?.digest) throw new Error(`Missing prior release asset or digest: ${name}`);
    const file = path.join(dir, name);
    run("gh", ["release", "download", previous.tag_name, "-p", name, "-O", file]);
    if (`sha256:${sha256(file)}` !== asset.digest) throw new Error(`Checksum mismatch: ${name}`);
    return file;
  }
  if (!previous.assets.some((item) => item.name === "latest.json")) return;
  const prior = readJson(download("latest.json"));
  const history = prior.platforms?.[target]?.deltas;
  if (prior.version !== from || !Array.isArray(history)) return;
  const name = path.basename(new URL(entry.url).pathname).replace(`_${to}_`, `_${from}_`);
  const oldRoot = extract(download(name), path.join(dir, "old"), windows);
  const delta = buildPatch({
    tools, oldRoot, newRoot, output: dir, target, from, to, fullSize: fs.statSync(bundle).size,
  });
  if (!delta) return;
  if (!windows) checkMac(delta.rebuilt);
  const record = sign(delta.payload, dir, credentials);
  run("gh", ["release", "upload", `v${to}`, delta.patch, "--clobber"]);
  entry.deltas = [...history, record];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const file = process.argv[2];
  const manifest = readJson(file);
  const credentials = {
    TAURI_PRIVATE_KEY: process.env.TAURI_PRIVATE_KEY,
    TAURI_PRIVATE_KEY_PASSWORD: process.env.TAURI_PRIVATE_KEY_PASSWORD,
  };
  delete process.env.TAURI_PRIVATE_KEY;
  delete process.env.TAURI_PRIVATE_KEY_PASSWORD;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bsr-delta-"));
  try {
    publish(manifest, dir, credentials);
    fs.writeFileSync(file, JSON.stringify(manifest, null, 2) + "\n");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
