import { describe, expect, it } from "vitest";
import { doneLine } from "./integrity";

describe("what Check files says when it is done", () => {
  it("says everything is as it was when every file was read and none failed", () => {
    expect(doneLine({ looked: 394, passed: 394, failed: 0, missing: 0 })).toBe(
      "Checked 394 files. Everything is as it was.",
    );
    expect(doneLine({ looked: 1, passed: 1, failed: 0, missing: 0 })).toBe("Checked 1 file. Everything is as it was.");
    expect(doneLine({ looked: 0, passed: 0, failed: 0, missing: 0 })).toBe("Checked 0 files. Everything is as it was.");
  });

  it("names what failed", () => {
    expect(doneLine({ looked: 394, passed: 392, failed: 2, missing: 0 })).toBe("Checked 394 files: 2 failed.");
  });

  // A file that is not there was looked for, not checked: 36 gone and 4 read
  // used to be "Checked 40 files. Everything is as it was."
  it("does not count a missing file as checked, or as being as it was", () => {
    expect(doneLine({ looked: 40, passed: 4, failed: 0, missing: 36 })).toBe(
      "Checked 4 files: nothing has changed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 40, passed: 3, failed: 1, missing: 36 })).toBe(
      "Checked 4 files: 1 failed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 2, passed: 1, failed: 0, missing: 1 })).toBe(
      "Checked 1 file: nothing has changed. 1 more could not be found.",
    );
  });

  it("says so when there was nothing there to check", () => {
    expect(doneLine({ looked: 3, passed: 0, failed: 0, missing: 3 })).toBe(
      "Checked no files: 3 could not be found.",
    );
  });
});
