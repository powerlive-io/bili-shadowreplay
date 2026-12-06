import { execFileSync } from "node:child_process";
import { copyFileSync } from "node:fs";

// Return the identity Tauri will use for the host, so the hook can sign its
// dylibs the same way. TAURI_CONFIG contains the CLI's merged --config overrides.
export function prepareMacosBundleSigning(macOS, entitlements, env = process.env) {
  const config = { ...macOS, ...JSON.parse(env.TAURI_CONFIG || "{}").bundle?.macOS };
  const identity = env.APPLE_SIGNING_IDENTITY ?? config.signingIdentity;
  if (!identity) throw new Error("A macOS signing identity is required; use '-' for a local ad-hoc build");

  // Never edit the release entitlements. An ad-hoc host alone needs the
  // exception: it has no Team ID for hardened library validation to match.
  copyFileSync(new URL("../src-tauri/Entitlements.plist", import.meta.url), entitlements);
  if (identity === "-") {
    execFileSync("/usr/libexec/PlistBuddy", ["-c", "Add :com.apple.security.cs.disable-library-validation bool true", entitlements]);
  }
  return identity;
}
