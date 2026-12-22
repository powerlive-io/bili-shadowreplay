import assert from "node:assert/strict";
import test from "node:test";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { chineseFontsFirst, filterFontFamilies } = await loadLibModule("subtitle-fonts", [], {
  "./invoker": { invoke: () => assert.fail("picker filtering must not fetch fonts") },
});

test("font pickers preserve order and selection identity within each group", () => {
  const fonts = [
    { family: "Arial", localized: null, chinese: false },
    { family: "Songti SC", localized: "宋体", chinese: true },
    { family: "Times", localized: null, chinese: false },
    { family: "Hiragino", localized: "冬青黑体", chinese: true },
  ];
  const sorted = chineseFontsFirst(fonts);
  assert.deepEqual(sorted.map(font => font.family), ["Songti SC", "Hiragino", "Arial", "Times"]);
  assert.equal(sorted[0], fonts[1]);
  assert.equal(filterFontFamilies(sorted, "  "), sorted);
  assert.deepEqual(filterFontFamilies(sorted, "  aRi "), [fonts[0]]);
  assert.deepEqual(filterFontFamilies(sorted, "体"), [fonts[1], fonts[3]]);
});
