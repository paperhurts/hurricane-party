import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { version } from "../../package.json";

// The library's header shows package.json's number (D237), and Windows shows
// tauri.conf.json's in the exe's Properties. A release changes every one of
// these by hand, so one left behind stops here.
describe("the version", () => {
  const read = (path: string) => readFileSync(path, "utf8");

  it("is a full one, so that a patch release can be told from the one before", () => {
    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
  });

  it("is the one the exe carries", () => {
    expect(JSON.parse(read("src-tauri/tauri.conf.json")).version).toBe(version);
    expect(/^version = "(.+)"/m.exec(read("src-tauri/Cargo.toml"))?.[1]).toBe(version);
  });
});
