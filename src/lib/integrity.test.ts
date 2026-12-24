import { describe, expect, it } from "vitest";
import { doneLine, MARKS_READ_ON, offerShowing, quietLine, type Unread } from "./integrity";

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

// An offer's button is drawn only beside the line the offer was made with
// (D211), and the notice's markup draws each of the four by this. An offer is
// held until something clears it, and more than twenty places replace or
// empty the line without doing so. While a file to delete and rows to prune
// were drawn beside whatever the notice said, a hand test found "Delete the
// file" beside a check's closing line, beside "Reading the list" and beside a
// cancelled download, and "Remove it from the library" beside a paused
// download and beside the storage warning.
describe("whether an offer is on the notice line", () => {
  const removed = "Removed \u201csong\u201d from the library. Its file is still at D:\\Music\\song.mp3";
  const gone = "3 rows in D:\\Music point at a file that is gone.";
  const warned = "Queued 12 of 14. The download drive would be 91% full. Audio only would take 2 GB.";
  const landed = "The MP3 of \u201cfilm\u201d is in the library. The video still takes 2 GB until you remove it.";
  const queued = "Queued 12 of 14 into \u201cStorm mix\u201d.";
  // The lines the hand test found an offer beside, none of them its own.
  const others = [
    "Reading the list\u2026",
    "Checked 394 files. Everything is as it was.",
    'Cancelled 6 downloads of "Storm mix".',
    'Paused 13 downloads of "Storm mix".',
    "The check after launch could not read 1 file this time.",
    queued,
  ];

  it("is not, when there is no notice to draw it beside", () => {
    expect(offerShowing(null, [])).toBe(false);
    expect(offerShowing(null, [removed])).toBe(false);
    expect(offerShowing("", [gone])).toBe(false);
    expect(offerShowing(null, [warned, undefined])).toBe(false);
    expect(offerShowing(null, [removed, gone, warned, landed])).toBe(false);
    // The markup draws nothing at all without a notice, so not even an offer
    // made with an empty line is on it.
    expect(offerShowing("", [""])).toBe(false);
  });

  it("is, while the notice is the line the offer was made with", () => {
    expect(offerShowing(removed, [removed])).toBe(true);
    expect(offerShowing(gone, [gone])).toBe(true);
    expect(offerShowing(warned, [warned])).toBe(true);
    expect(offerShowing(landed, [landed])).toBe(true);
    // Asked of several at once, as the quiet pass asks: any one will do.
    expect(offerShowing(removed, [removed, undefined, undefined, undefined])).toBe(true);
    expect(offerShowing(gone, [undefined, gone, warned, landed])).toBe(true);
    expect(offerShowing(warned, [undefined, warned])).toBe(true);
  });

  it("is not, for any offer, once another line has taken its place", () => {
    for (const line of others) {
      expect(offerShowing(line, [removed])).toBe(false);
      expect(offerShowing(line, [gone])).toBe(false);
      expect(offerShowing(line, [warned])).toBe(false);
      expect(offerShowing(line, [landed])).toBe(false);
      expect(offerShowing(line, [removed, gone, warned, landed])).toBe(false);
    }
    // Nor beside another offer's line: rows to prune are not offered beside
    // the storage warning, nor a file to delete beside the rows that are gone.
    expect(offerShowing(warned, [gone])).toBe(false);
    expect(offerShowing(gone, [removed])).toBe(false);
    expect(offerShowing(removed, [gone, warned, landed])).toBe(false);
  });

  // A rescan writes its line in two steps, what it scanned and then how many
  // rows point at a file that is gone. The offer goes with the whole line: one
  // made with the first step alone would never be drawn.
  it("is, for a line written in steps, only for an offer made with the whole of it", () => {
    // A file found that already has a row counts as updated, so a rescan
    // that adds nothing says every file it found was.
    const scanned = "Scanned 40 files \u2014 0 added, 40 updated.";
    const whole = `${scanned} 3 rows in the library point at a file that is gone.`;
    expect(offerShowing(whole, [whole])).toBe(true);
    expect(offerShowing(whole, [scanned])).toBe(false);
  });

  // A line that says nearly the same is another line: the offer is for what
  // its own line named, and the count or the path beside it may have changed.
  it("is not, beside a line that only resembles its own", () => {
    expect(offerShowing("2 rows in D:\\Music point at a file that is gone.", [gone])).toBe(false);
    expect(offerShowing(`${removed} `, [removed])).toBe(false);
    expect(offerShowing(removed.toLowerCase(), [removed])).toBe(false);
  });

  it("is not, when no offer is held", () => {
    expect(offerShowing(queued, [])).toBe(false);
    expect(offerShowing(queued, [undefined, undefined])).toBe(false);
    expect(offerShowing(removed, [undefined, undefined, undefined, undefined])).toBe(false);
  });
});

// A mark is on a row, and the library window is not the only one a row
// leaves by: **remove** on Main's "moved or deleted?" strip and the video
// window's take the row out themselves, and `library-changed` is all the
// library window hears of it. While the marks were read only when a check
// said so, and after the library window's own removals, a marked row removed
// in Main went on being counted: "1 file failed the integrity check" with no
// row to show, Show them left the list empty, and the next check closed on
// "nothing has changed". App.svelte listens for each event listed here and
// reads the marks, so the list is the rule and not a description of it.
describe("when the library reads the marks again", () => {
  it("is when a check marks or clears a file, or one is accepted", () => {
    expect(MARKS_READ_ON).toContain("integrity:changed");
  });

  // Every removal says this and nothing else: `remove_from_library` from
  // Main and the video window, `remove_tracks` and `prune_root` from the
  // library. A download says it as it lands, marked short or not, and says
  // no `integrity:changed`.
  it("is when the library's rows change, from whichever window", () => {
    expect(MARKS_READ_ON).toContain("library-changed");
  });
});
