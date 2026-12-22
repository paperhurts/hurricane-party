import { describe, expect, it } from "vitest";
import { levelOf, playAsks, playHeld, playRefusal, playStep, videoState, wearLevel } from "./player";

describe("a play() that was overtaken is not a failure", () => {
  // What the engine rejects with, checked in Edge: the name is the rule, the
  // words differ by what overtook it.
  const overtakenByLoad = new DOMException("The play() request was interrupted by a new load request.", "AbortError");
  const overtakenByPause = new DOMException("The play() request was interrupted by a call to pause().", "AbortError");

  it("says nothing when a newer load or a pause overtook it", () => {
    expect(playRefusal(overtakenByLoad, false)).toBeNull();
    expect(playRefusal(overtakenByPause, false)).toBeNull();
  });

  it("says nothing when the element holds an error, whose own verdict is the specific one", () => {
    const refused = new DOMException("The element has no supported sources.", "NotSupportedError");
    expect(playRefusal(refused, true)).toBeNull();
  });

  it("says what a real refusal said", () => {
    const refused = new DOMException("play() failed because the user didn't interact with the document first.", "NotAllowedError");
    expect(playRefusal(refused, false)).toBe(
      "Couldn't play: play() failed because the user didn't interact with the document first.",
    );
    expect(playRefusal(new Error("no"), false)).toBe("Couldn't play: no");
    expect(playRefusal("no", false)).toBe("Couldn't play: no");
  });
});

describe("what Play does with the track Main holds", () => {
  it("is a standing start with nothing held, or stopped, whatever the element holds (D97)", () => {
    expect(playStep(false, true, false)).toBe("start");
    expect(playStep(false, false, true)).toBe("start");
    expect(playStep(true, true, false)).toBe("start");
    expect(playStep(true, true, true)).toBe("start");
  });

  it("plays on from where it is when the track is loaded (D68)", () => {
    expect(playStep(true, false, false)).toBe("resume");
  });

  it("opens a track that failed to open again, rather than play an element with nothing in it", () => {
    expect(playStep(true, false, true)).toBe("reopen");
  });
});

describe("whose call a Play is", () => {
  it("is the library's from a standing start (D97)", () => {
    expect(playAsks("start")).toBe("player:start");
  });

  it("is the library's for a track that failed to open: it holds the row as it is now, Main the old path (D143)", () => {
    expect(playAsks("reopen")).toBe("player:reopen");
    // Every way of pressing Play on the failed track ends here, never at the
    // element, which would read the path it was handed before the failure.
    expect(playAsks(playStep(true, false, true))).not.toBeNull();
  });

  it("is the element's own when the track is loaded (D68)", () => {
    expect(playAsks("resume")).toBeNull();
  });
});

describe("the state the video window reports (D70, D209)", () => {
  it("follows its element while it shows a video", () => {
    expect(videoState({ paused: false }, true)).toBe("playing");
    expect(videoState({ paused: true }, true)).toBe("paused");
  });

  it("is stopped with no element, whatever it thinks it is showing", () => {
    expect(videoState(undefined, true)).toBe("stopped");
    expect(videoState(null, true)).toBe("stopped");
  });

  it("is stopped the moment the track is let go or a message takes the picture, the element not yet gone", () => {
    expect(videoState({ paused: false }, false)).toBe("stopped");
    expect(videoState({ paused: true }, false)).toBe("stopped");
  });
});

describe("asked for the track it already holds, a window plays it", () => {
  it("asks the element to play", () => {
    let plays = 0;
    playHeld({
      play: () => {
        plays++;
        return Promise.resolve();
      },
    });
    expect(plays).toBe(1);
  });

  it("leaves a refusal to the element's own events", async () => {
    // An unhandled rejection fails the run, so this is the test.
    playHeld({ play: () => Promise.reject(new DOMException("no", "NotSupportedError")) });
    await Promise.resolve();
  });

  it("does nothing with no element: the one being built plays by itself", () => {
    expect(() => playHeld(undefined)).not.toThrow();
    expect(() => playHeld(null)).not.toThrow();
  });
});

describe("the video window's level is the window's", () => {
  it("gives a new element the level the last one was left at", () => {
    const last = { volume: 0.3, muted: true };
    const built = { volume: 1, muted: false };
    wearLevel(built, levelOf(last));
    expect(built).toEqual({ volume: 0.3, muted: true });
  });

  it("is a copy, so it outlives the element it was read from", () => {
    const last = { volume: 0.3, muted: false };
    const level = levelOf(last);
    last.volume = 1;
    expect(level).toEqual({ volume: 0.3, muted: false });
  });

  it("leaves the first element as it was built", () => {
    const built = { volume: 1, muted: false };
    wearLevel(built, null);
    expect(built).toEqual({ volume: 1, muted: false });
  });
});
