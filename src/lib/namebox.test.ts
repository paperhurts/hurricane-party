import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

describe("the web view's own boxes", () => {
  // A Mac's web view answers `prompt` with nothing and shows no box, so four
  // buttons did nothing there (#187, D271). A name is NameBox's to ask for,
  // and a yes or no is for the dialog plugin's `ask`, the one of its
  // questions the app is allowed.
  it("no window asks through one", () => {
    const src = new URL("../", import.meta.url);
    const files = readdirSync(src, { recursive: true, encoding: "utf8" }).filter((f) => /\.(svelte|ts)$/.test(f) && !f.endsWith(".test.ts"));
    expect(files.length).toBeGreaterThan(40);
    for (const f of files) {
      const code = readFileSync(new URL(f.replaceAll("\\", "/"), src), "utf8");
      expect(code, f).not.toMatch(/(?<![\w$.])(?:(?:window|globalThis|self)\.)?(?:prompt|confirm|alert)\(/);
    }
  });
});
