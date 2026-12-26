import assert from "node:assert/strict";
import test from "node:test";
import { assertMacosFileDeployment, exportsMetalObjects, matchesMacosArchitecture } from "../macos-deployment.mjs";

const file = "fixture with spaces/library.dylib";

function tool(program, flag, output) {
  return (command, args) => {
    assert.equal(command, program);
    assert.deepEqual(args, [flag, file]);
    return output;
  };
}

test("macOS architecture checks skip lipo without a target and accept whole universal slices", () => {
  assert.equal(matchesMacosArchitecture(assert.fail, file, null), true);
  const universal = tool("lipo", "-archs", "x86_64 \tarm64");
  assert.equal(matchesMacosArchitecture(universal, file, "arm64"), true);
  assert.equal(matchesMacosArchitecture(universal, file, "x86_64"), true);
  assert.equal(matchesMacosArchitecture(tool("lipo", "-archs", "arm64e"), file, "arm64"), false);
});

test("macOS file deployment checks every reported minimum against the caller's limit", () => {
  const run = tool("otool", "-l", "cmd LC_VERSION_MIN_MACOSX\nversion 10.9\ncmd LC_BUILD_VERSION\nplatform 1\nminos 16.0");
  assertMacosFileDeployment(run, file, "16");
  assert.throws(() => assertMacosFileDeployment(run, file, "15.9"), /library\.dylib requires macOS 16\.0, above bundle minimum 15\.9/);
  assert.throws(() => assertMacosFileDeployment(tool("otool", "-l", ""), file, "16"), {
    message: `Cannot determine macOS deployment requirement: ${file}`,
  });
});

test("MoltenVK requires the Metal objects export, not just a Vulkan entry point", () => {
  assert.equal(exportsMetalObjects(tool("nm", "-gU", "0000 T _vkExportMetalObjectsEXT"), file), true);
  assert.equal(exportsMetalObjects(tool("nm", "-gU", "0000 T _vkCreateInstance"), file), false);
});
