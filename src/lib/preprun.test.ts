import { describe, expect, it } from "vitest";
import { flight, saving, type Pressed } from "./preprun";

/**
 * A run as `prep::latest` tallies it: `total` is its rows, so a download that
 * was cancelled, which has no row (D117), is in none of the counts.
 */
const run = (id: number, of: { done?: number; running?: number; queued?: number; paused?: number; failed?: number; offline?: number }) => {
  const n = { done: 0, running: 0, queued: 0, paused: 0, failed: 0, offline: 0, ...of };
  return { id, ...n, total: n.done + n.running + n.queued + n.paused + n.failed + n.offline };
};

const pressed: Pressed = { batch: 7, count: 13 };
const LINE = "Saving 13. Closing this window stops nothing: they carry on in the library's Downloads.";

describe("a run's downloads in flight are the ones that carry on (D140, D141)", () => {
  it("counts the downloading, the queued and the ones waiting for a connection", () => {
    expect(flight(run(7, { running: 3, queued: 4, offline: 2 }))).toBe(9);
    expect(flight(run(7, { offline: 1 }))).toBe(1);
  });

  it("counts nothing paused, failed or saved, and nothing of no run", () => {
    expect(flight(run(7, { done: 5, paused: 6, failed: 2 }))).toBe(0);
    expect(flight(null)).toBe(0);
  });
});

describe("the line a press is answered with is said only while it is true (D212)", () => {
  it("is said of the run the press started, while that is under way", () => {
    expect(saving(pressed, run(7, { running: 3, queued: 10 }), null)).toBe(LINE);
    expect(saving(pressed, run(7, { done: 12, running: 1 }), null)).toBe(LINE);
    expect(saving(pressed, run(7, { queued: 13 }), null)).toBe(LINE);
    // Waiting out a lost connection is still on its way (D141).
    expect(saving(pressed, run(7, { offline: 13 }), null)).toBe(LINE);
  });

  it("says how many the press queued, not how many are left to come", () => {
    expect(saving({ batch: 7, count: 2 }, run(7, { done: 1, queued: 1 }), null)).toBe(
      "Saving 2. Closing this window stops nothing: they carry on in the library's Downloads.",
    );
  });

  it("is not said before a press, or of a press whose run has not been read yet", () => {
    // A window opened again on a run still under way: it pressed nothing.
    expect(saving(null, run(7, { running: 3, queued: 10 }), null)).toBeNull();
    expect(saving(pressed, null, null)).toBeNull();
  });

  it("goes when the run is paused whole, and comes back when it is resumed", () => {
    // What the hand test saw it sitting over: "0 of 13 saved · 13 paused".
    expect(saving(pressed, run(7, { paused: 13 }), null)).toBeNull();
    expect(saving(pressed, run(7, { done: 4, paused: 9 }), null)).toBeNull();
    expect(saving(pressed, run(7, { done: 4, queued: 9 }), null)).toBe(LINE);
  });

  it("stays over a run that is part paused: the rest carry on", () => {
    expect(saving(pressed, run(7, { running: 1, paused: 12 }), null)).toBe(LINE);
  });

  it("goes when the last download lands or fails", () => {
    expect(saving(pressed, run(7, { done: 13 }), null)).toBeNull();
    expect(saving(pressed, run(7, { done: 11, failed: 2 }), null)).toBeNull();
  });

  it("is back while a failed one is tried again, with the number the press gave it", () => {
    // Retry 2 failed: it counts the 13 of the press, not the 2 on their way.
    expect(saving(pressed, run(7, { done: 11, queued: 2 }), null)).toBe(LINE);
    // One of the two retried from the library, the other left failed.
    expect(saving(pressed, run(7, { done: 11, running: 1, failed: 1 }), null)).toBe(LINE);
    // Tried again and failed again: gone again.
    expect(saving(pressed, run(7, { done: 11, failed: 2 }), null)).toBeNull();
  });

  it("goes when the run is cancelled whole: there is no run", () => {
    expect(saving(pressed, null, null)).toBeNull();
  });

  it("goes when the run is cancelled in part, the rest saved", () => {
    expect(saving(pressed, run(7, { done: 3 }), null)).toBeNull();
  });

  it("goes when any of the run is cancelled, though the rest carry on: it is no longer the 13", () => {
    expect(saving(pressed, run(7, { done: 3, running: 1, queued: 8 }), null)).toBeNull();
    expect(saving(pressed, run(7, { queued: 12 }), null)).toBeNull();
  });

  it("goes with the run when a person hides it here", () => {
    expect(saving(pressed, run(7, { running: 3, queued: 10 }), 7)).toBeNull();
    // A run hidden before this one hides nothing of this one.
    expect(saving(pressed, run(7, { running: 3, queued: 10 }), 6)).toBe(LINE);
  });

  it("is not said of another run, however alike", () => {
    // The run read a moment before the press: the same size, and under way.
    expect(saving(pressed, run(6, { running: 3, queued: 10 }), null)).toBeNull();
    expect(saving(pressed, run(8, { running: 3, queued: 10 }), null)).toBeNull();
  });
});
