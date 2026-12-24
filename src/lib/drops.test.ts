import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { isForField, refuseDrops } from "./drops";

const FILE = ["Files"];
const LINK = ["text/uri-list", "text/plain", "text/html"];

/** One drag event sent to a page that refuses drops, and what became of it. */
function drag(type: string, types: string[], over: object = {}, taken = false) {
  const page = new EventTarget();
  refuseDrops(page);
  const e = new Event(type, { cancelable: true });
  const dataTransfer = { types, dropEffect: "copy" };
  Object.defineProperty(e, "dataTransfer", { value: dataTransfer });
  // The event is sent to the page itself, so what it was over is said here.
  Object.defineProperty(e, "target", { value: over });
  if (taken) e.preventDefault();
  page.dispatchEvent(e);
  return { refused: e.defaultPrevented && dataTransfer.dropEffect === "none", ...dataTransfer };
}

describe("something dropped on a page (D219)", () => {
  it("is refused at every step the browser asks about", () => {
    for (const type of ["dragenter", "dragover", "drop"]) {
      expect(drag(type, FILE).refused, type).toBe(true);
      expect(drag(type, LINK).refused, type).toBe(true);
    }
  });

  it("is left alone where the page has taken it itself", () => {
    expect(drag("dragover", FILE, {}, true).dropEffect).toBe("copy");
  });

  it("goes into a text field when it is text, and never when it is a file", () => {
    for (const type of ["text", "search", "url", "number", "textarea"]) {
      expect(drag("drop", LINK, { type }).refused, type).toBe(false);
      expect(drag("drop", FILE, { type }).refused, type).toBe(true);
      // A picture out of a browser.
      expect(drag("drop", [...LINK, ...FILE], { type }).refused, type).toBe(true);
    }
  });

  it("does not take a field that cannot be typed in for one that can", () => {
    expect(isForField(LINK, null)).toBe(false);
    for (const over of [
      { type: "range" },
      { type: "checkbox" },
      { type: "submit" },
      { type: "text", readOnly: true },
      { type: "url", disabled: true },
    ]) {
      expect(isForField(LINK, over as never), JSON.stringify(over)).toBe(false);
    }
  });
});

describe("every window's page", () => {
  const root = new URL("../../", import.meta.url);
  const pages = readdirSync(root).filter((f) => f.endsWith(".html"));

  it("refuses drops, and shows the ring for Tab alone (D233)", () => {
    const entries = pages.flatMap((page) => {
      const html = readFileSync(new URL(page, root), "utf8");
      const src = html.match(/<script type="module" src="\/([^"]+)"/)?.[1];
      // The hidden windows the others belong to have no script, and nothing
      // is dropped on a window that is never shown.
      if (!src) expect(page).toBe("root.html");
      return src ? [src] : [];
    });
    expect(entries.length).toBe(pages.length - 1);
    for (const src of entries) {
      const entry = readFileSync(new URL(src, root), "utf8");
      expect(entry, src).toMatch(/^refuseDrops\(\);?$/m);
      expect(entry, src).toMatch(/^ringForTab\(\);?$/m);
    }
  });
});
