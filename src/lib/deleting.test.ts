import { describe, expect, it } from "vitest";
import { deleteAsk, deleteTip, DIALOG_PATHS, listedBelow } from "./deleting";

const paths = (n: number) => Array.from({ length: n }, (_, i) => `D:\\Music\\Track ${i + 1}.mp3`);
/** The lines of the dialog that are one of these paths and nothing else. */
const printed = (said: string, ps: string[]) => said.split("\n").filter((l) => ps.includes(l)).length;

describe("every path is on screen before a file is deleted (D84)", () => {
  // The rule: whatever the dialog leaves out, the library lists, and both
  // the dialog and the button say so.
  it("prints them all in the dialog, or lists them all in the library", () => {
    for (const n of [1, 2, DIALOG_PATHS, DIALOG_PATHS + 1, 400]) {
      const ps = paths(n);
      const said = deleteAsk(ps);
      const all = printed(said, ps) === n;
      expect(listedBelow(n), `${n}`).toBe(!all);
      expect(said.includes(`All ${n} are listed in the library window.`), `${n}`).toBe(!all);
      expect(deleteTip(n).includes("shows every path"), `${n}`).toBe(all);
      expect(deleteTip(n).includes("in the list below"), `${n}`).toBe(!all);
    }
  });

  it("never prints more than fits, and counts the rest", () => {
    const ps = paths(40);
    const said = deleteAsk(ps);
    expect(printed(said, ps)).toBe(12);
    expect(said).toContain("…and 28 more.");
    expect(said).toContain("Delete these 40 files from disk?");
    expect(said).toMatch(/There is no undo\.$/);
  });

  it("asks about one file as one", () => {
    expect(deleteAsk(paths(1))).toBe("Delete this file from disk?\n\nD:\\Music\\Track 1.mp3\n\nThere is no undo.");
  });
});
