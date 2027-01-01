import { expect, it } from "vitest";
import { findKey } from "./keys";

it("takes Ctrl+F or Cmd+F for find, and leaves a Mac its full screen", () => {
  const press = (ctrlKey: boolean, metaKey: boolean, key = "f") => findKey({ key, ctrlKey, metaKey });
  expect(press(true, false)).toBe(true);
  expect(press(false, true)).toBe(true);
  expect(press(true, false, "F")).toBe(true);
  expect(press(true, true)).toBe(false);
  expect(press(false, false)).toBe(false);
  expect(press(true, false, "g")).toBe(false);
});
