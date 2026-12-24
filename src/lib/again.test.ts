import { describe, expect, it } from "vitest";
import { againAsk, againLine, onItsWay } from "./again";

describe("a track whose new file is on its way (D220)", () => {
  it("is on its way while its download waits, runs or is paused, and not once it failed or landed", () => {
    for (const status of ["queued", "running", "paused"]) {
      expect(onItsWay([{ status, replaces: 7 }], 7), status).toBe(true);
    }
    for (const status of ["failed", "done"]) {
      expect(onItsWay([{ status, replaces: 7 }], 7), status).toBe(false);
    }
  });

  it("goes by the track the download is for", () => {
    const jobs = [{ status: "queued", replaces: 8 }, { status: "running", replaces: null }, { status: "running" }];
    expect(onItsWay(jobs, 7)).toBe(false);
    expect(onItsWay(jobs, 8)).toBe(true);
    // Cancelled: its line is gone from Downloads.
    expect(onItsWay([], 8)).toBe(false);
  });
});

describe("what Download again says", () => {
  it("prints the path that goes, what is kept, and until when there is no file", () => {
    const said = againAsk("D:\\Music\\youtube\\Song [abc123].mp3");
    expect(said).toContain("\n\nD:\\Music\\youtube\\Song [abc123].mp3\n\n");
    expect(said).toContain("keeps its place in your playlists and any EQ of its own");
    expect(said).toContain("no file until the download finishes");
    expect(said).toContain("There is no undo");
  });

  it("says a file was deleted only when one was", () => {
    expect(againLine(false)).toMatch(/^Deleted the file and queued it again\./);
    expect(againLine(true)).toMatch(/^Queued it again\./);
    expect(againLine(true)).not.toMatch(/deleted/i);
  });
});
