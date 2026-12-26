import path from "node:path";

function macosArchitecture(triple) {
  if (triple?.startsWith("aarch64-")) return "arm64";
  if (triple?.startsWith("x86_64-")) return "x86_64";
  return null;
}

export function cargoAppPaths(nativeRoot, env, { macosHostArch } = {}) {
  const target = path.resolve(nativeRoot, env.CARGO_TARGET_DIR || "target");
  const profile = env.TAURI_ENV_DEBUG === "true" ? "debug" : "release";
  const executable = path.join(profile, "bili-shadowreplay");
  const triple = env.RUST_TARGET || env.TAURI_ENV_TARGET_TRIPLE;
  const requestedArch = macosHostArch ? macosArchitecture(triple) : null;
  const hostArch = macosHostArch === "arm64" ? "arm64" : "x86_64";
  const candidates = triple ? [path.join(target, triple, executable)] : [];
  // Tauri sets a triple even without --target. Only consider a native build
  // when the target isn't explicit and macOS isn't crossing architectures.
  if (!env.RUST_TARGET && (!requestedArch || requestedArch === hostArch)) {
    candidates.push(path.join(target, executable));
  }
  return { candidates, requestedArch };
}
