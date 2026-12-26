import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { cargoAppPaths } from "../cargo-app-paths.mjs";

const nativeRoot = path.resolve("fixture/src-tauri");
const external = path.resolve("external cargo target");
const linux = "aarch64-unknown-linux-gnu";
const arm = "aarch64-apple-darwin";
const intel = "x86_64-apple-darwin";

for (const [name, env, directories] of [
  ["defaults to native release", {}, ["target/release"]],
  ["resolves relative debug output from the native root",
    { CARGO_TARGET_DIR: "../build", TAURI_ENV_DEBUG: "true" }, ["../build/debug"]],
  ["keeps absolute output and only treats true as debug",
    { CARGO_TARGET_DIR: external, TAURI_ENV_DEBUG: "1" }, [path.join(external, "release")]],
  ["tries the Linux Tauri triple before native output",
    { TAURI_ENV_TARGET_TRIPLE: linux, RUST_TARGET: "" }, [`target/${linux}/release`, "target/release"]],
  ["uses only the explicit target even if Tauri reports another triple",
    { RUST_TARGET: linux, TAURI_ENV_TARGET_TRIPLE: "x86_64-unknown-linux-gnu", TAURI_ENV_DEBUG: "true" },
    [`target/${linux}/debug`]],
]) {
  test(`Cargo application lookup ${name}`, () => {
    assert.deepEqual(cargoAppPaths(nativeRoot, env).candidates,
      directories.map((directory) => path.resolve(nativeRoot, directory, "bili-shadowreplay")));
  });
}

for (const [macosHostArch, triple, requestedArch, fallback] of [
  ["arm64", arm, "arm64", true],
  ["x64", intel, "x86_64", true],
  ["arm64", intel, "x86_64", false],
  ["x64", arm, "arm64", false],
  ["arm64", "universal-apple-darwin", null, true],
]) {
  test(`macOS Cargo lookup for ${triple} on ${macosHostArch}`, () => {
    const target = path.join(nativeRoot, "target", triple, "release/bili-shadowreplay");
    const native = path.join(nativeRoot, "target/release/bili-shadowreplay");
    assert.deepEqual(cargoAppPaths(nativeRoot, { TAURI_ENV_TARGET_TRIPLE: triple }, { macosHostArch }), {
      candidates: fallback ? [target, native] : [target], requestedArch,
    });
    assert.deepEqual(cargoAppPaths(nativeRoot, { RUST_TARGET: triple }, { macosHostArch }), {
      candidates: [target], requestedArch,
    });
  });
}
