import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { createPlayerSettingsMenu } = await loadLibModule("player-settings-menu", [], {
  "./playback-rates": await loadLibModule("playback-rates"),
});

function fixture(t) {
  const { window } = new JSDOM("<!doctype html><body></body>", { url: "https://player.test" });
  t.after(() => window.close());
  const calls = [];
  const lifetime = new window.AbortController();
  const spacer = window.document.createElement("div");
  window.document.body.append(spacer);
  createPlayerSettingsMenu(spacer, {
    onRateChange: (rate) => calls.push(["rate", rate]),
    onOffsetChange: (offset) => calls.push(["offset", offset]),
    signal: lifetime.signal,
  });
  const [button, menu] = spacer.children;
  return { window, spacer, button, menu, calls, lifetime };
}

const rateButtons = (menu) => [...menu.querySelectorAll("button[data-rate]")];

test("menu keeps the original controls, labels and styles", (t) => {
  const { button, menu } = fixture(t);
  assert.equal(button.innerText, "⚙️");
  assert.equal(button.style.position, "absolute");
  assert.equal(button.style.backgroundColor, "rgba(0, 0, 0, 0.5)");
  assert.equal(menu.style.display, "none");
  assert.equal(menu.style.zIndex, "1000");
  assert.equal(menu.querySelector("label").innerText, "弹幕偏移(秒):");
  const input = menu.querySelector("input");
  assert.equal(input.type, "number");
  assert.equal(input.value, "0");
  assert.ok(menu.querySelector("hr"));
  assert.deepEqual(
    [...menu.querySelectorAll("button")].map((b) => b.innerText),
    ["0.5x", "1x", "1.5x", "2x", "5x"],
  );
  assert.equal(
    rateButtons(menu).find((b) => b.dataset.rate === "1").style.backgroundColor,
    "rgba(0, 128, 255, 0.5)",
  );
});

test("choosing a rate calls back and highlights only that rate", (t) => {
  const { button, menu, calls } = fixture(t);
  button.click();
  assert.equal(menu.style.display, "block");
  assert.equal(button.style.backgroundColor, "rgba(0, 128, 255, 0.5)");
  for (const rate of ["0.5", "1.5", "2", "5"]) {
    rateButtons(menu).find((b) => b.dataset.rate === rate).click();
  }
  assert.deepEqual(calls, [["rate", 0.5], ["rate", 1.5], ["rate", 2], ["rate", 5]]);
  for (const btn of rateButtons(menu)) {
    const active = btn.dataset.rate === "5";
    assert.equal(
      btn.style.backgroundColor,
      active ? "rgba(0, 128, 255, 0.5)" : "rgba(0, 0, 0, 0.5)",
    );
  }
});

test("offset changes pass the parsed value", (t) => {
  const { window, menu, calls } = fixture(t);
  const input = menu.querySelector("input");
  input.value = "-1.5";
  input.dispatchEvent(new window.Event("change", { bubbles: true }));
  assert.deepEqual(calls, [["offset", -1.5]]);
});

test("button toggles the menu and outside clicks close it until aborted", (t) => {
  const { window, button, menu, lifetime } = fixture(t);
  button.click();
  assert.equal(menu.style.display, "block");
  button.click();
  assert.equal(menu.style.display, "none");
  assert.equal(button.style.backgroundColor, "rgba(0, 0, 0, 0.5)");
  button.click();

  menu.querySelector("input").click();
  assert.equal(menu.style.display, "block");
  window.document.body.click();
  assert.equal(menu.style.display, "none");

  // Outside clicks no longer touch the menu once the signal aborts.
  menu.style.display = "block";
  lifetime.abort();
  window.document.body.click();
  assert.equal(menu.style.display, "block");
});
