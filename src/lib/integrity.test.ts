import { describe, expect, it } from "vitest";
import { doneLine, offerShowing, quietLine, type Unread } from "./integrity";

describe("what Check files says when it is done", () => {
  it("says everything is as it was when every file was read and none failed", () => {
    expect(doneLine({ looked: 394, passed: 394, failed: 0, missing: 0, unread: 0, unread_files: [] })).toBe(
      "Checked 394 files. Everything is as it was.",
    );
    expect(doneLine({ looked: 1, passed: 1, failed: 0, missing: 0, unread: 0, unread_files: [] })).toBe("Checked 1 file. Everything is as it was.");
  });

  it("names what failed", () => {
    expect(doneLine({ looked: 394, passed: 392, failed: 2, missing: 0, unread: 0, unread_files: [] })).toBe("Checked 394 files: 2 failed.");
  });

  // A file that is not there was looked for, not checked: 36 gone and 4 read
  // used to be "Checked 40 files. Everything is as it was."
  it("does not count a missing file as checked, or as being as it was", () => {
    expect(doneLine({ looked: 40, passed: 4, failed: 0, missing: 36, unread: 0, unread_files: [] })).toBe(
      "Checked 4 files: nothing has changed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 40, passed: 3, failed: 1, missing: 36, unread: 0, unread_files: [] })).toBe(
      "Checked 4 files: 1 failed. 36 more could not be found.",
    );
    expect(doneLine({ looked: 2, passed: 1, failed: 0, missing: 1, unread: 0, unread_files: [] })).toBe(
      "Checked 1 file: nothing has changed. 1 more could not be found.",
    );
  });

  // A pass leaves the files an earlier check marked alone, so it can come
  // back clean with two of them still listed just above this line.
  it("does not give the all-clear over failures that are still standing", () => {
    expect(doneLine({ looked: 392, passed: 392, failed: 0, missing: 0, unread: 0, unread_files: [] }, 2)).toBe(
      "Checked 392 files: nothing has changed.",
    );
    expect(doneLine({ looked: 392, passed: 391, failed: 1, missing: 0, unread: 0, unread_files: [] }, 3)).toBe("Checked 392 files: 1 failed.");
  });

  // Every row marked already, or on a drive that is out, or gone.
  it("says so when there was nothing there to check", () => {
    expect(doneLine({ looked: 0, passed: 0, failed: 0, missing: 0, unread: 0, unread_files: [] })).toBe("Checked no files.");
    expect(doneLine({ looked: 0, passed: 0, failed: 0, missing: 0, unread: 0, unread_files: [] }, 2)).toBe("Checked no files.");
    expect(doneLine({ looked: 3, passed: 0, failed: 0, missing: 3, unread: 0, unread_files: [] })).toBe(
      "Checked no files: 3 could not be found.",
    );
  });

  // There, and a read of it failed (a drive pulled part way, a program
  // holding it): not checked, so not counted as checked, and never under
  // "Everything is as it was" (D205). It is named, with what the system said:
  // no row is marked for it, so the line is the only place that says which.
  const film: Unread = { path: "D:\\Films\\film.mp4", why: "Data error (cyclic redundancy check). (os error 23)" };
  const song: Unread = { path: "D:\\Music\\song.mp3", why: "it is being used by another process" };
  const clip: Unread = { path: "D:\\Films\\clip.mp4", why: "Access is denied. (os error 5)" };
  const filmSaid = "D:\\Films\\film.mp4: Data error (cyclic redundancy check). (os error 23)";
  const songSaid = "D:\\Music\\song.mp3: it is being used by another process";
  const clipSaid = "D:\\Films\\clip.mp4: Access is denied. (os error 5)";

  it("does not count a file it could not read as checked, or as being as it was, and names it", () => {
    expect(doneLine({ looked: 394, passed: 393, failed: 0, missing: 0, unread: 1, unread_files: [film] })).toBe(
      `Checked 393 files: nothing has changed. 1 more could not be read this time. ${filmSaid}`,
    );
    expect(doneLine({ looked: 6, passed: 3, failed: 1, missing: 0, unread: 2, unread_files: [film, song] })).toBe(
      `Checked 4 files: 1 failed. 2 more could not be read this time. ${filmSaid}; ${songSaid}`,
    );
    expect(doneLine({ looked: 10, passed: 4, failed: 0, missing: 4, unread: 2, unread_files: [film, song] })).toBe(
      `Checked 4 files: nothing has changed. 4 more could not be found. 2 more could not be read this time. ${filmSaid}; ${songSaid}`,
    );
    expect(doneLine({ looked: 2, passed: 0, failed: 0, missing: 0, unread: 2, unread_files: [film, song] })).toBe(
      `Checked no files: 2 could not be read this time. ${filmSaid}; ${songSaid}`,
    );
    expect(doneLine({ looked: 4, passed: 0, failed: 0, missing: 3, unread: 1, unread_files: [film] })).toBe(
      `Checked no files: 3 could not be found. 1 could not be read this time. ${filmSaid}`,
    );
  });

  // A report names the first few and counts them all.
  it("counts the files it could not read that the report did not name", () => {
    const three = [film, song, clip];
    expect(doneLine({ looked: 40, passed: 3, failed: 1, missing: 0, unread: 36, unread_files: three })).toBe(
      `Checked 4 files: 1 failed. 36 more could not be read this time. ${filmSaid}; ${songSaid}; ${clipSaid}; and 33 others.`,
    );
    expect(doneLine({ looked: 8, passed: 4, failed: 0, missing: 0, unread: 4, unread_files: three })).toBe(
      `Checked 4 files: nothing has changed. 4 more could not be read this time. ${filmSaid}; ${songSaid}; ${clipSaid}; and 1 other.`,
    );
    // A report that names none still counts them, and promises no names.
    expect(doneLine({ looked: 2, passed: 1, failed: 0, missing: 0, unread: 1, unread_files: [] })).toBe(
      "Checked 1 file: nothing has changed. 1 more could not be read this time.",
    );
  });
});

// The pass after launch marks what it finds, and the marks speak for it. A
// file it could not read is not marked (D205), so without a line of its own a
// file on a failing drive would be read up to the failure at every launch and
// never mentioned.
describe("what the quiet pass says", () => {
  const film: Unread = { path: "D:\\Films\\film.mp4", why: "Data error (cyclic redundancy check). (os error 23)" };
  const song: Unread = { path: "D:\\Music\\song.mp3", why: "it is being used by another process" };

  it("says nothing when it read every file it found", () => {
    expect(quietLine({ looked: 0, passed: 0, failed: 0, missing: 0, unread: 0, unread_files: [] })).toBeNull();
    expect(quietLine({ looked: 40, passed: 40, failed: 0, missing: 0, unread: 0, unread_files: [] })).toBeNull();
    // What it marked is on the rows, and a missing file is a rescan's (#78).
    expect(quietLine({ looked: 40, passed: 30, failed: 4, missing: 6, unread: 0, unread_files: [] })).toBeNull();
  });

  it("names the files it could not read", () => {
    expect(quietLine({ looked: 40, passed: 39, failed: 0, missing: 0, unread: 1, unread_files: [film] })).toBe(
      "The check after launch could not read 1 file this time. D:\\Films\\film.mp4: Data error (cyclic redundancy check). (os error 23)",
    );
    expect(quietLine({ looked: 40, passed: 30, failed: 2, missing: 3, unread: 5, unread_files: [film, song] })).toBe(
      "The check after launch could not read 5 files this time. D:\\Films\\film.mp4: Data error (cyclic redundancy check). (os error 23); D:\\Music\\song.mp3: it is being used by another process; and 3 others.",
    );
    expect(quietLine({ looked: 1, passed: 0, failed: 0, missing: 0, unread: 1, unread_files: [] })).toBe(
      "The check after launch could not read 1 file this time.",
    );
  });
});

// The quiet pass leaves the notice line to an offer that is on it. An offer
// is held until something clears it, and plenty replaces or empties the line
// without doing so: a removed track's "Delete the file" outlived its notice
// and went on silencing the quiet pass, which speaks a few times a launch.
describe("whether an offer is on the notice line", () => {
  const removed = "Removed \u201csong\u201d from the library. Its file is still at D:\\Music\\song.mp3";
  const warned = "Queued 12 of 14. The download drive would be 91% full. Audio only would take 2 GB.";
  const queued = "Queued 12 of 14 into \u201cStorm mix\u201d.";

  it("is not, when there is no notice to draw it beside", () => {
    expect(offerShowing(null, true, [])).toBe(false);
    expect(offerShowing("", true, [])).toBe(false);
    expect(offerShowing(null, false, [warned, undefined])).toBe(false);
    expect(offerShowing(null, true, [warned, warned])).toBe(false);
  });

  it("is, for an offer drawn beside whatever the notice says", () => {
    expect(offerShowing(removed, true, [])).toBe(true);
    expect(offerShowing(queued, true, [undefined, undefined])).toBe(true);
  });

  it("is, for an offer made with its own words, only while the notice still says them", () => {
    expect(offerShowing(warned, false, [warned, undefined])).toBe(true);
    expect(offerShowing(warned, false, [undefined, warned])).toBe(true);
    expect(offerShowing(queued, false, [warned, undefined])).toBe(false);
    expect(offerShowing(queued, false, [warned, removed])).toBe(false);
  });

  it("is not, when no offer is held", () => {
    expect(offerShowing(queued, false, [])).toBe(false);
    expect(offerShowing(queued, false, [undefined, undefined])).toBe(false);
  });
});
