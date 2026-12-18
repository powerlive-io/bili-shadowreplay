import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";

const sub = "src-tauri/crates/whisper-cpp-rs/whisper.cpp";
const unix = { skip: process.platform === "win32" };

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "agents-prepare-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const primary = path.join(root, "primary");
  const source = path.join(primary, sub);
  const checkout = path.join(root, "checkout");
  const dest = path.join(checkout, sub);
  const env = {
    HOME: root,
    PATH: `${root}:${process.env.PATH}`,
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_ALLOW_PROTOCOL: "file",
  };
  const git = (cwd, ...args) => execFileSync("git", [
    "-c", "user.name=Test", "-c", "user.email=test@example.org", ...args,
  ], { cwd, env, encoding: "utf8" }).trim();
  for (const dir of [primary, source, checkout]) git(root, "init", "-q", dir);
  for (const tool of ["cargo", "yarn", "prek"]) {
    fs.writeFileSync(path.join(root, tool), `#!/bin/sh\necho ${tool} >> steps\n`, { mode: 0o755 });
  }
  fs.mkdirSync(path.join(checkout, ".agents"));
  fs.copyFileSync(new URL("../../.agents/prepare", import.meta.url), path.join(checkout, ".agents/prepare"));
  fs.mkdirSync(path.join(checkout, "src-tauri"));
  fs.copyFileSync(new URL("../../src-tauri/.gitignore", import.meta.url), path.join(checkout, "src-tauri/.gitignore"));
  git(checkout, "remote", "add", "local", path.join(primary, ".git"));
  git(checkout, "config", "-f", ".gitmodules", "submodule.whisper.path", sub);
  git(checkout, "config", "-f", ".gitmodules", "submodule.whisper.url", source);
  git(checkout, "add", ".gitmodules");
  fs.mkdirSync(path.join(source, "src"));
  fs.writeFileSync(path.join(source, "CMakeLists.txt"), "project(whisper)");
  function commit(text) {
    fs.writeFileSync(path.join(source, "src/whisper.cpp"), text);
    git(source, "add", ".");
    git(source, "commit", "-qm", text);
    return git(source, "rev-parse", "HEAD");
  }
  const pin = revision => git(checkout, "update-index", "--add", "--cacheinfo", `160000,${revision},${sub}`);
  pin(commit("pinned"));
  git(checkout, "commit", "-qm", "Add submodule");

  function prepare() {
    const result = spawnSync("bash", [".agents/prepare"], { cwd: checkout, env, encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout + result.stderr;
  }
  return { root, source, checkout, dest, git, commit, pin, prepare, file: path.join(dest, "src/whisper.cpp") };
}

test("prepare completes a fork from the pinned commit and refreshes only clean exports", unix, t => {
  const { checkout, dest, file, git, commit, pin, prepare } = fixture(t);
  const newer = commit("newer\n");
  fs.mkdirSync(dest, { recursive: true });
  fs.writeFileSync(path.join(dest, "CMakeLists.txt"), "project(whisper)");
  const config = fs.readFileSync(path.join(checkout, ".git/config"), "utf8");
  prepare();
  assert.equal(fs.readFileSync(file, "utf8"), "pinned");
  assert.equal(fs.existsSync(path.join(dest, ".git")), false);
  assert.equal(fs.readFileSync(path.join(checkout, ".git/config"), "utf8"), config);
  assert.equal(git(checkout, "check-ignore", "--no-index", `${sub}/CMakeLists.txt`), `${sub}/CMakeLists.txt`);
  assert.doesNotMatch(prepare(), /exported|initializing/);
  pin(newer);
  prepare();
  assert.equal(fs.readFileSync(file, "utf8"), "newer\n");
  git(checkout, "config", "core.autocrlf", "input");
  fs.writeFileSync(file, "newer\r\n");
  pin(commit("latest"));
  assert.match(prepare(), /preserving/);
  assert.equal(fs.readFileSync(file, "utf8"), "newer\r\n");
});

test("prepare never clears unrecognized files to make room for a submodule", unix, t => {
  const { dest, prepare } = fixture(t);
  fs.mkdirSync(dest, { recursive: true });
  const userFile = path.join(dest, "CMakeLists.txt");
  fs.writeFileSync(userFile, "local edit");
  assert.match(prepare(), /preserving/);
  assert.equal(fs.readFileSync(userFile, "utf8"), "local edit");
});

test("a failed export leaves Git a clean destination and real checkouts stay intact", unix, t => {
  const { root, dest, file, prepare } = fixture(t);
  fs.writeFileSync(path.join(root, "tar"), '#!/bin/sh\nset -eu\ncd "$4"\ntouch partial\nexit 1\n', { mode: 0o755 });
  prepare();
  assert.ok(fs.existsSync(path.join(dest, ".git")));
  assert.equal(fs.existsSync(path.join(dest, "partial")), false);
  fs.writeFileSync(file, "local edit");
  assert.doesNotMatch(prepare(), /exported|initializing/);
  assert.equal(fs.readFileSync(file, "utf8"), "local edit");
});

test("an unavailable submodule does not stage a deletion or block the rest of prepare", unix, t => {
  const { source, checkout, dest, git, prepare } = fixture(t);
  fs.renameSync(source, `${source}.offline`);
  assert.match(prepare(), /native builds may fail/);
  assert.deepEqual(fs.readdirSync(dest), []);
  assert.equal(git(checkout, "diff", "--name-only", "--", sub), "");
  git(checkout, "add", "-A", "--", sub);
  assert.equal(git(checkout, "diff", "--cached", "--name-only", "--", sub), "");
  assert.equal(fs.readFileSync(path.join(checkout, "steps"), "utf8"), "cargo\nyarn\nprek\n");
});
