import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

test("Bilibili selectors keep account order and only expose string UIDs and names", async () => {
  const accounts = [
    { platform: "douyu", uid: "003", name: "Other platform" },
    { platform: "bilibili", uid: "003", name: "First", avatar: "avatar", cookies: "", csrf: "" },
    { platform: "bilibili", uid: 1, name: "Second" },
  ];
  const { loadBilibiliAccountOptions } = await loadLibModule("account-options", [], {
    "./invoker": { invoke: async (command) => {
      assert.equal(command, "get_accounts");
      return { accounts };
    } },
  });
  assert.deepEqual(await loadBilibiliAccountOptions(), [
    { uid: "003", name: "First" },
    { uid: "1", name: "Second" },
  ]);
  accounts.splice(1);
  assert.deepEqual(await loadBilibiliAccountOptions(), []);
});
