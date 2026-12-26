import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { across, dropdownKeys, step, upright, widest, type Choice, type Does, type Key } from "./dropdown";

const lines = (...labels: string[]): Choice[] => labels.map((label) => ({ value: label, label }));
const FIVE = lines("Eyewall", "Purricane", "Cone", "Corona", "Señor Bones");
/** The way the browsers' list begins: a line that stands for no pick. */
const NONE_YET: Choice[] = [{ value: "", label: "From a browser…", disabled: true }, ...lines("firefox", "chrome")];

const key = (k: string, held: Partial<Key> = {}): Key => ({
  key: k,
  altKey: false,
  ctrlKey: false,
  metaKey: false,
  repeat: false,
  ...held,
});

/**
 * A dropdown with nothing but its keys: it does what each says, as the
 * component does. `press` answers with what the key did, or null for one that
 * was not the dropdown's.
 */
function dropdown(choices: Choice[], picked: number) {
  let now = 0;
  const does = dropdownKeys(() => now);
  const d = {
    picked,
    open: false,
    at: -1,
    wait: (ms: number) => void (now += ms),
    press(k: string, held: Partial<Key> = {}): Does | null {
      now += 50;
      const said = does(key(k, held), { choices, open: d.open, at: d.open ? d.at : d.picked });
      if (said?.does === "open") {
        d.open = true;
        d.at = said.at;
      } else if (said?.does === "move") d.at = said.at;
      else if (said?.does === "pick") {
        d.picked = said.at;
        d.open = false;
      } else if (said && said.does !== "nothing") d.open = false;
      return said;
    },
    type(word: string) {
      for (const c of word) d.press(c);
      return choices[d.at]?.label;
    },
  };
  return d;
}

describe("a closed dropdown", () => {
  it("opens on Enter, Space and the arrows, on the line that is picked", () => {
    for (const k of ["Enter", " ", "ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "PageDown", "PageUp", "F4"]) {
      const d = dropdown(FIVE, 1);
      d.press(k);
      expect([d.open, d.at, d.picked], k).toEqual([true, 1, 1]);
    }
    const d = dropdown(FIVE, 1);
    d.press("ArrowDown", { altKey: true });
    expect(d.open).toBe(true);
  });

  it("opens on the end that Home or End names, and on the line a letter begins", () => {
    for (const [k, at] of [["Home", 0], ["End", 4], ["c", 2]] as const) {
      const d = dropdown(FIVE, 1);
      d.press(k);
      expect([d.open, d.at, d.picked], k).toEqual([true, at, 1]);
    }
  });

  it("leaves the window its own keys", () => {
    const d = dropdown(FIVE, 1);
    // Escape clears the library's checks, and Ctrl+F goes to its search.
    for (const k of ["Escape", "Tab", "Shift", "MediaPlayPause", "F5", "Dead"]) expect(d.press(k), k).toBeNull();
    expect(d.press("f", { ctrlKey: true })).toBeNull();
    expect(d.press("f", { metaKey: true })).toBeNull();
    expect(d.press("F4", { altKey: true })).toBeNull();
    expect(d.press("c", { altKey: true })).toBeNull();
    expect(d.open).toBe(false);
  });
});

describe("an open list", () => {
  const opened = (choices = FIVE, picked = 1) => {
    const d = dropdown(choices, picked);
    d.press("Enter");
    return d;
  };

  it("is walked with the arrows, Home, End and the page keys, and stops at its ends", () => {
    const d = opened();
    const walk = (k: string) => (d.press(k), d.at);
    expect(["ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown"].map(walk)).toEqual([2, 3, 4, 4]);
    expect(["ArrowUp", "ArrowLeft", "ArrowRight", "Home", "ArrowUp", "End"].map(walk)).toEqual([3, 2, 3, 0, 0, 4]);
    expect(["PageUp", "PageDown"].map(walk)).toEqual([0, 4]);
    expect(d.picked).toBe(1);
  });

  it("goes a page at a time in a long one", () => {
    const d = opened(lines(...Array.from({ length: 40 }, (_, i) => `n${i}`)), 12);
    d.press("PageDown");
    expect(d.at).toBe(22);
    d.press("PageUp");
    d.press("PageUp");
    expect(d.at).toBe(2);
  });

  it("picks on Enter and on Space, and only then", () => {
    for (const k of ["Enter", " "]) {
      const d = opened();
      d.press("ArrowDown");
      expect(d.picked).toBe(1);
      expect(d.press(k)).toEqual({ does: "pick", at: 2 });
      expect([d.open, d.picked]).toEqual([false, 2]);
    }
  });

  it("closes with nothing changed on Escape, Tab, F4 and Alt with an arrow", () => {
    for (const [k, held, does] of [
      ["Escape", {}, "close"],
      ["F4", {}, "close"],
      ["ArrowUp", { altKey: true }, "close"],
      // The one key it does not keep, so the focus goes on.
      ["Tab", {}, "leave"],
    ] as const) {
      const d = opened();
      d.press("End");
      expect(d.press(k, held)).toEqual({ does });
      expect([d.open, d.picked], k).toEqual([false, 1]);
    }
  });

  it("does nothing more for a key that is held down", () => {
    for (const [k, held] of [["Enter", {}], [" ", {}], ["F4", {}], ["ArrowDown", { altKey: true }]] as const) {
      const d = dropdown(FIVE, 1);
      d.press(k, held);
      for (let i = 0; i < 5; i++) expect(d.press(k, { ...held, repeat: true }), k).toEqual({ does: "nothing" });
      expect([d.open, d.at], k).toEqual([true, 1]);
    }
    // The Escape that closed the list does not go on to the window, where it
    // clears the library's checks.
    const d = opened();
    d.press("Escape");
    expect(d.press("Escape", { repeat: true })).toEqual({ does: "nothing" });
    expect(d.press("Escape")).toBeNull();
    // An arrow held down is a walk.
    d.press("Enter");
    d.press("ArrowDown", { repeat: true });
    expect(d.at).toBe(2);
  });

  it("leaves the window its own keys", () => {
    expect(opened().press("f", { ctrlKey: true })).toBeNull();
  });

  it("never stands on, or picks, a line that cannot be picked", () => {
    const d = opened(NONE_YET, 0);
    expect(d.at).toBe(-1);
    // Enter twice on a list with no pick closes it. It does not take the first browser.
    d.press("Enter");
    expect([d.open, d.picked]).toEqual([false, 0]);
    d.press("ArrowDown");
    d.press("ArrowDown");
    expect(d.at).toBe(1);
    d.press("ArrowUp");
    d.press("Home");
    expect(d.at).toBe(1);
    expect(d.type("f")).toBe("firefox");
  });

  it("is no trouble with nothing in it", () => {
    const d = opened([], -1);
    for (const k of ["ArrowDown", "End", "a", "Enter"]) d.press(k);
    expect([d.open, d.at, d.picked]).toEqual([false, -1, -1]);
    expect(step(NONE_YET.slice(0, 1), 0, 1)).toBe(-1);
  });
});

describe("typing in a list", () => {
  it("goes to the line the letters begin, however they are written", () => {
    const d = dropdown(FIVE, 0);
    expect(d.type("cor")).toBe("Corona");
    d.wait(2000);
    expect(d.type("zz")).toBe("Corona");
    expect(dropdown(lines("Sector", "Señor Bones"), 0).type("SEN")).toBe("Señor Bones");
  });

  it("stays on a line that the longer word still begins, however slowly it is typed", () => {
    const d = dropdown(FIVE, 0);
    d.type("c");
    d.wait(700);
    expect(d.type("o")).toBe("Cone");
    d.wait(700);
    expect(d.type("r")).toBe("Corona");
  });

  it("goes through the lines that begin with one letter, pressed again and again", () => {
    const d = dropdown(FIVE, 0);
    expect(["c", "c", "c"].map((c) => d.type(c))).toEqual(["Cone", "Corona", "Cone"]);
  });

  it("begins a new word after a pause, after an arrow and in a list opened again", () => {
    const d = dropdown(FIVE, 0);
    d.type("co");
    d.wait(1500);
    expect(d.type("p")).toBe("Purricane");
    for (const k of ["Home", "Enter", "Escape", "F4", "Tab"]) {
      const d = dropdown(FIVE, 0);
      d.type("c");
      d.press(k);
      expect(d.type("p"), k).toBe("Purricane");
    }
  });

  it("takes a space as part of the word, and picks with it after a pause", () => {
    const d = dropdown(lines("Cone", "Weekend", "Wee Man"), 0);
    expect(d.type("wee")).toBe("Weekend");
    expect(d.type(" ")).toBe("Wee Man");
    expect([d.open, d.picked]).toEqual([true, 0]);
    d.wait(1500);
    d.press(" ");
    expect([d.open, d.picked]).toEqual([false, 2]);
  });
});

describe("where a list goes", () => {
  const at = (top: number) => ({ top, bottom: top + 30 });

  it("is under its control, and over it where only that has the room", () => {
    expect(upright(at(100), 200, 600)).toEqual({ top: 132, height: 200 });
    // More room over it, and enough under it.
    expect(upright(at(400), 100, 600)).toEqual({ top: 432, height: 100 });
    expect(upright(at(500), 200, 600)).toEqual({ top: 298, height: 200 });
  });

  it("is never past the window's edge, and scrolls when neither side holds it", () => {
    for (const top of [0, 40, 120, 185, 260, 350, 370]) {
      const l = upright(at(top), 900, 400);
      expect(l.top, `from ${top}`).toBeGreaterThanOrEqual(4);
      expect(l.top + l.height, `from ${top}`).toBeLessThanOrEqual(396);
      // Never over its own control, and on the side with more room.
      expect(l.top >= top + 30 || l.top + l.height <= top, `from ${top}`).toBe(true);
      expect(l.height, `from ${top}`).toBeGreaterThan(150);
    }
    expect(upright(at(10), 900, 2000).height).toBe(320);
    expect(upright(at(5), 200, 36).height).toBe(0);
    // A control that was scrolled out of sight.
    expect(upright(at(-500), 200, 600)).toEqual({ top: 4, height: 200 });
    expect(upright(at(700), 200, 600)).toEqual({ top: 396, height: 200 });
  });

  it("starts with its control, and moves back from the window's side", () => {
    expect(across(100, 200, 600)).toBe(100);
    expect(across(500, 200, 600)).toBe(396);
    expect(across(-20, 200, 600)).toBe(4);
    expect(widest(600)).toBe(592);
    expect(across(300, widest(600), 600)).toBe(4);
  });
});

describe("the windows' dropdowns (D240)", () => {
  it("are none of them the system's, whose list WebKitGTK draws in the desktop's colours", () => {
    const src = new URL("../", import.meta.url);
    const files = readdirSync(src, { recursive: true, encoding: "utf8" }).filter((f) => f.endsWith(".svelte"));
    expect(files.length).toBeGreaterThan(5);
    for (const f of files) {
      const markup = readFileSync(new URL(f.replaceAll("\\", "/"), src), "utf8").replace(/<script[\s\S]*?<\/script>|<style[\s\S]*?<\/style>|<!--[\s\S]*?-->/g, "");
      expect(markup, f).not.toMatch(/<select\b/);
    }
  });
});
