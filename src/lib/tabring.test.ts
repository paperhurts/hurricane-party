import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ringForTab } from "./tabring";

/** A page that has heard these, and whether it shows the ring. */
function after(...events: (string | object)[]) {
  const page = new EventTarget();
  const set = new Set<string>();
  ringForTab(page, {
    setAttribute: (name) => void set.add(name),
    removeAttribute: (name) => void set.delete(name),
  });
  for (const said of events) {
    if (said === "click") page.dispatchEvent(new Event("pointerdown"));
    else {
      const key = typeof said === "string" ? { key: said } : said;
      page.dispatchEvent(Object.assign(new Event("keydown"), key));
    }
  }
  return set.has("data-tabbing");
}

describe("the ring on what the keyboard is on (D233)", () => {
  it("is shown for Tab, either way round", () => {
    expect(after("Tab")).toBe(true);
    expect(after({ key: "Tab", shiftKey: true })).toBe(true);
  });

  it("is not shown for another key after a click", () => {
    for (const key of ["MediaPlayPause", "MediaTrackNext", "AudioVolumeUp", "Shift", "a", " "]) {
      expect(after("click", key), key).toBe(false);
    }
    expect(after({ key: "Tab", altKey: true })).toBe(false);
    expect(after({ key: "Tab", ctrlKey: true })).toBe(false);
  });

  it("stays while other keys are pressed, and goes at a click", () => {
    expect(after("Tab", "Enter", "MediaPlayPause")).toBe(true);
    expect(after("Tab", "click")).toBe(false);
    expect(after("Tab", "click", "Shift")).toBe(false);
    expect(after("Tab", "click", "Tab")).toBe(true);
  });

  it("is drawn only under the attribute", () => {
    const css = readFileSync(new URL("../app.css", import.meta.url), "utf8");
    const rules = css.split("\n").filter((l) => l.includes(":focus-visible") && l.includes("{"));
    expect(rules[0]).toMatch(/^:focus-visible \{ outline: none; \}/);
    expect(rules.length).toBeGreaterThan(1);
    const skin = readFileSync(new URL("../windows/chrome.css", import.meta.url), "utf8");
    const skins = skin.split("\n").filter((l) => l.includes(":focus-visible") && l.includes("{"));
    expect(skins.length).toBe(2);
    for (const rule of [...rules.slice(1), ...skins]) expect(rule).toMatch(/^\[data-tabbing\] /);
  });
});
