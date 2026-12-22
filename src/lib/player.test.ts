import { describe, expect, it } from "vitest";
import { playRefusal, playStep } from "./player";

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
