import { describe, expect, it } from "vitest";
import { doneLine } from "./integrity";

describe("what Check files says when it is done", () => {
  it("says everything is as it was when every file was read and none failed", () => {
    expect(doneLine({ looked: 394, passed: 394, failed: 0, missing: 0, unread: 0 })).toBe(
      "Checked 394 files. Everything is as it was.",
    );
    expect(doneLine({ looked: 1, passed: 1, failed: 0, missing: 0, unread: 0 })).toBe("Checked 1 file. Everything is as it was.");
  });

  it("names what failed", () => {
    expect(doneLine({ looked: 394, passed: 392, failed: 2, missing: 0, unread: 0 })).toBe("Checked 394 files: 2 failed.");
  });

  // A file that is not there was looked for, not checked: 36 gone and 4 read
  // used to be "Checked 40 files. Everything is as it was."
  it("does not count a missing file as checked, or as being as it was", () => {
    expect(doneLine({ looked: 40, passed: 4, failed: 0, missing: 36, unread: 0 })).toBe(
      "Checked 4 files: nothing has changed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 40, passed: 3, failed: 1, missing: 36, unread: 0 })).toBe(
      "Checked 4 files: 1 failed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 2, passed: 1, failed: 0, missing: 1, unread: 0 })).toBe(
      "Checked 1 file: nothing has changed. 1 more could not be found.",
    );
  });

  // A pass leaves the files an earlier check marked alone, so it can come
  // back clean with two of them still listed just above this line.
  it("does not give the all-clear over failures that are still standing", () => {
    expect(doneLine({ looked: 392, passed: 392, failed: 0, missing: 0, unread: 0 }, 2)).toBe(
      "Checked 392 files: nothing has changed.",
    );
    expect(doneLine({ looked: 392, passed: 391, failed: 1, missing: 0, unread: 0 }, 3)).toBe("Checked 392 files: 1 failed.");
  });

  // Every row marked already, or on a drive that is out, or gone.
  it("says so when there was nothing there to check", () => {
    expect(doneLine({ looked: 0, passed: 0, failed: 0, missing: 0, unread: 0 })).toBe("Checked no files.");
    expect(doneLine({ looked: 0, passed: 0, failed: 0, missing: 0, unread: 0 }, 2)).toBe("Checked no files.");
    expect(doneLine({ looked: 3, passed: 0, failed: 0, missing: 3, unread: 0 })).toBe(
      "Checked no files: 3 could not be found.",
    );
  });

  // There, and a read of it failed (a drive pulled part way, a program
  // holding it): not checked, so not counted as checked, and never under
  // "Everything is as it was" (D205).
  it("does not count a file it could not read as checked, or as being as it was", () => {
    expect(doneLine({ looked: 394, passed: 393, failed: 0, missing: 0, unread: 1 })).toBe(
      "Checked 393 files: nothing has changed. 1 more could not be read this time.",
    );
    expect(doneLine({ looked: 40, passed: 3, failed: 1, missing: 0, unread: 36 })).toBe(
      "Checked 4 files: 1 failed. 36 more could not be read this time.",
    );
    expect(doneLine({ looked: 10, passed: 4, failed: 0, missing: 4, unread: 2 })).toBe(
      "Checked 4 files: nothing has changed. 4 more could not be found. 2 more could not be read this time.",
    );
    expect(doneLine({ looked: 2, passed: 0, failed: 0, missing: 0, unread: 2 })).toBe(
      "Checked no files: 2 could not be read this time.",
    );
    expect(doneLine({ looked: 5, passed: 0, failed: 0, missing: 3, unread: 2 })).toBe(
      "Checked no files: 3 could not be found. 2 could not be read this time.",
    );
  });
});
