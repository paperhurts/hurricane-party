import { describe, expect, it } from "vitest";
import {
  anewAtPause,
  askSays,
  canPlay,
  fileSays,
  firstLevel,
  handedBack,
  hasBegun,
  isPlaying,
  betterAnew,
  landsLikeASeek,
  levelOf,
  looked,
  neverPlays,
  playAsks,
  playHeld,
  playRefusal,
  playStep,
  rowSays,
  soundAlone,
  toggleStep,
  trackSays,
  trackShows,
  videoState,
  videoStep,
  wearLevel,
  stripSays,
  windowTitle,
  type Handed,
  type Shown,
  type TrackFile,
} from "./player";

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

describe("what the library does with a track Main handed back (D209)", () => {
  const moved = { id: 7, path: "F:/hp/song.wav" };
  const other = { id: 8, path: "F:/hp/other.wav" };

  it("opens the row as the library holds it now", () => {
    expect(handedBack(7, [other, moved], [], null)).toEqual({ open: moved, pick: null });
  });

  it("finds a track whose list is no longer the queue in the library", () => {
    expect(handedBack(7, [other], [other, moved], null)).toEqual({ open: moved, pick: null });
    // The queue's own row first, where a standing start looks first too.
    const queued = { id: 7, path: "F:/hp/song.wav", item: 3 };
    expect(handedBack<{ id: number; path: string; item?: number }>(7, [queued], [moved], null)).toEqual({
      open: queued,
      pick: null,
    });
  });

  it("uses up no pick: the row picked in the playlist window is still picked afterwards", () => {
    expect(handedBack(7, [moved, other], [], 8)).toEqual({ open: moved, pick: 8 });
  });

  it("has Main let go of a track whose row has gone, rather than answer nothing", () => {
    expect(handedBack(7, [other], [other], null)).toEqual({ letGo: 7 });
    expect(handedBack(7, [], [], 8)).toEqual({ letGo: 7 });
  });
});

// What an element reads at each moment the engine has something to say, in
// the order Edge says it. `readyState` is 0 with nothing opened, 1 with the
// file's metadata, 3 and up once it can play.
type Moment = { event: string; paused: boolean; failed: boolean; readyState: number };

/**
 * Main, as far as these rules go: it holds track `held`, its element was
 * handed that track's file, and at every moment it looks at the element and
 * says what `trackSays` says, or nothing. Returns everything it said.
 */
function said(held: number, moments: Moment[], stopped = false): string[] {
  let handed: Handed | null = { id: held, begun: false };
  const out: string[] = [];
  for (const m of moments) {
    handed = looked(handed, m.readyState);
    const word = trackSays(held, stopped, m.paused, m.failed, handed);
    if (word) out.push(word);
  }
  return out;
}

/**
 * Main's display through the same moments: it read `from` when the track
 * was taken, and at every moment it shows what `trackShows` makes of what
 * the track says. Returns what it read after each.
 */
function shownThrough(held: number, moments: Moment[], from: Shown): Shown[] {
  let handed: Handed | null = { id: held, begun: false };
  let shown = from;
  const out: Shown[] = [];
  for (const m of moments) {
    handed = looked(handed, m.readyState);
    shown = trackShows(held, trackSays(held, false, m.paused, m.failed, handed), shown);
    out.push(shown);
  }
  return out;
}

describe("Main says a track is playing once its element has begun to play it (D214)", () => {
  // Measured on the pipe: a row whose file had been renamed away, double
  // clicked. `play` comes when play is asked for, before the file is opened;
  // `error` 19 ms later.
  const wontOpen: Moment[] = [
    { event: "play", paused: false, failed: false, readyState: 0 },
    { event: "waiting", paused: false, failed: false, readyState: 0 },
    { event: "error", paused: false, failed: true, readyState: 0 },
    { event: "pause", paused: true, failed: true, readyState: 0 },
  ];
  const opens: Moment[] = [
    { event: "play", paused: false, failed: false, readyState: 0 },
    { event: "waiting", paused: false, failed: false, readyState: 0 },
    { event: "loadedmetadata", paused: false, failed: false, readyState: 1 },
    { event: "canplay", paused: false, failed: false, readyState: 4 },
    { event: "playing", paused: false, failed: false, readyState: 4 },
    { event: "timeupdate", paused: false, failed: false, readyState: 4 },
  ];

  it("never says playing for a track that will not open", () => {
    expect(said(7, wontOpen)).not.toContain("playing");
    expect(said(7, wontOpen)).toEqual(["paused", "paused"]);
  });

  it("says nothing while the element is opening the track, then playing the moment it can play", () => {
    expect(said(7, opens)).toEqual(["playing", "playing", "playing"]);
    // Not paused first: that would put a pause into every change of track.
    expect(trackSays(7, false, false, false, { id: 7, begun: false })).toBeNull();
  });

  it("does not rest on the order the engine speaks in", () => {
    // An element that never opens its file never reads as able to play it.
    // Whatever else it reads, at whatever event, in whatever order (`error`
    // before the `play` that was asked for, the engine pausing the element
    // before it reports the failure), nothing Main says is playing.
    const reads: Moment[] = [];
    for (const paused of [false, true])
      for (const failed of [false, true])
        for (const readyState of [0, 1, 2]) reads.push({ event: "any", paused, failed, readyState });
    for (const first of reads)
      for (const second of reads)
        for (const third of reads) expect(said(7, [first, second, third])).not.toContain("playing");
    // And one that opens is heard at `playing` before `canplay`, or with
    // neither, at the first tick of its clock.
    expect(said(7, [opens[0], opens[4], opens[3]])).toEqual(["playing", "playing"]);
    expect(said(7, [opens[0], opens[5]])).toEqual(["playing"]);
  });

  it("is playing at once on a resume: the element has begun the track already", () => {
    const begun: Handed = { id: 7, begun: true };
    expect(trackSays(7, false, true, false, begun)).toBe("paused");
    // Asked to play again, before the engine has said anything more.
    expect(trackSays(7, false, false, false, begun)).toBe("playing");
  });

  it("stays playing through a seek or a stall, where the element's readiness drops mid-song", () => {
    const seek: Moment[] = [
      ...opens,
      { event: "seeking", paused: false, failed: false, readyState: 1 },
      { event: "timeupdate", paused: false, failed: false, readyState: 1 },
      { event: "playing", paused: false, failed: false, readyState: 4 },
    ];
    expect(said(7, seek)).toEqual(["playing", "playing", "playing", "playing", "playing", "playing"]);
  });

  it("is paused, not playing, for a track that fails after it began", () => {
    expect(trackSays(7, false, false, true, { id: 7, begun: true })).toBe("paused");
  });

  it("knows a track that failed before it began from one that failed mid-song", () => {
    // The first never played. The second did, and has begun for as long as
    // the element holds its file, whatever the element reads since.
    expect(hasBegun(7, looked({ id: 7, begun: false }, 0))).toBe(false);
    expect(hasBegun(7, looked(looked({ id: 7, begun: false }, 4), 0))).toBe(true);
  });

  it("is stopped with nothing held, or stopped by the person, whatever the element reads", () => {
    expect(trackSays(null, true, true, false, null)).toBe("stopped");
    expect(trackSays(null, false, false, false, { id: 7, begun: true })).toBe("stopped");
    expect(trackSays(7, true, false, false, { id: 7, begun: true })).toBe("stopped");
    expect(said(7, opens, true)).toEqual(opens.map(() => "stopped"));
  });

  it("says nothing of a track while the element still holds the one before it", () => {
    // Between taking a track and handing its file over, the element is
    // still playing the last one: that is not this track playing.
    const last: Handed = { id: 6, begun: true };
    expect(hasBegun(7, last)).toBe(false);
    expect(trackSays(7, false, false, false, last)).toBeNull();
    expect(trackSays(7, false, false, false, null)).toBeNull();
    // A pause is a pause, whichever file the element holds.
    expect(trackSays(7, false, true, false, last)).toBe("paused");
  });

  it("begins a track only on the element's word that it can play", () => {
    expect(canPlay(0)).toBe(false);
    expect(canPlay(1)).toBe(false);
    expect(canPlay(2)).toBe(false);
    expect(canPlay(3)).toBe(true);
    expect(canPlay(4)).toBe(true);
    expect(looked({ id: 7, begun: false }, 2)).toEqual({ id: 7, begun: false });
    expect(looked({ id: 7, begun: false }, 3)).toEqual({ id: 7, begun: true });
    // Begun stays begun, and an element handed nothing has begun nothing.
    expect(looked({ id: 7, begun: true }, 0)).toEqual({ id: 7, begun: true });
    expect(looked(null, 4)).toBeNull();
    expect(hasBegun(null, null)).toBe(false);
    expect(hasBegun(7, { id: 7, begun: false })).toBe(false);
    expect(hasBegun(7, { id: 7, begun: true })).toBe(true);
  });
});

describe("a track takes the channel from a video as it is started (D214)", () => {
  it("says so as its element is asked to play a track it has not begun, read as paused", () => {
    // Just handed its file, the element with nothing opened.
    expect(askSays(7, looked({ id: 7, begun: false }, 0))).toBe("paused");
    // Never as playing: it may never be.
    expect(askSays(7, { id: 7, begun: false })).not.toBe("playing");
    // Asked again while it is still opening, or with its metadata only.
    expect(askSays(7, looked({ id: 7, begun: false }, 1))).toBe("paused");
    // And while the element still holds the track before it.
    expect(askSays(7, { id: 6, begun: true })).toBe("paused");
    expect(askSays(7, null)).toBe("paused");
  });

  it("says nothing for a track that has begun: asked to play, it is playing, and takes the channel by that (D69)", () => {
    expect(askSays(7, { id: 7, begun: true })).toBeNull();
    // One that finished opening while it sat paused has begun by the ask.
    expect(askSays(7, looked({ id: 7, begun: false }, 4))).toBeNull();
    expect(trackSays(7, false, false, false, looked({ id: 7, begun: false }, 4))).toBe("playing");
  });

  it("says nothing with no track held", () => {
    expect(askSays(null, null)).toBeNull();
    expect(askSays(null, { id: 7, begun: false })).toBeNull();
  });
});

describe("Main's display holds what it read while a track opens (D214)", () => {
  const opens: Moment[] = [
    { event: "play", paused: false, failed: false, readyState: 0 },
    { event: "waiting", paused: false, failed: false, readyState: 0 },
    { event: "loadedmetadata", paused: false, failed: false, readyState: 1 },
    { event: "canplay", paused: false, failed: false, readyState: 4 },
    { event: "playing", paused: false, failed: false, readyState: 4 },
  ];
  const wontOpen: Moment[] = [
    { event: "play", paused: false, failed: false, readyState: 0 },
    { event: "waiting", paused: false, failed: false, readyState: 0 },
    { event: "error", paused: false, failed: true, readyState: 0 },
    { event: "pause", paused: true, failed: true, readyState: 0 },
  ];

  it("goes from stopped straight to playing, with no pause lit on the way in", () => {
    expect(shownThrough(7, opens, "stopped")).toEqual(["stopped", "stopped", "stopped", "playing", "playing"]);
    expect(shownThrough(7, opens, "stopped")).not.toContain("paused");
  });

  it("lights nothing for the first track of a run until it plays", () => {
    expect(shownThrough(7, opens, "none")).toEqual(["none", "none", "none", "playing", "playing"]);
  });

  it("stays playing from one playing track to the next", () => {
    expect(new Set(shownThrough(7, opens, "playing"))).toEqual(new Set(["playing"]));
  });

  it("stays paused over a track started from a paused one, until it plays", () => {
    expect(shownThrough(7, opens, "paused")).toEqual(["paused", "paused", "paused", "playing", "playing"]);
  });

  it("never reads playing for a track that will not open, and reads paused once it has failed", () => {
    for (const from of ["none", "stopped", "paused"] as const) {
      const read = shownThrough(7, wontOpen, from);
      expect(read).not.toContain("playing");
      expect(read).toEqual([from, from, "paused", "paused"]);
    }
    // From a playing track, PLAY is the last track's until the failure.
    expect(shownThrough(7, wontOpen, "playing")).toEqual(["playing", "playing", "paused", "paused"]);
  });

  it("takes every word the track does say", () => {
    expect(trackShows(7, "playing", "paused")).toBe("playing");
    expect(trackShows(7, "paused", "playing")).toBe("paused");
    expect(trackShows(7, "stopped", "playing")).toBe("stopped");
  });

  it("reads nothing with no track, whatever it read last", () => {
    expect(trackShows(null, "stopped", "playing")).toBe("none");
    expect(trackShows(null, null, "paused")).toBe("none");
  });
});

describe("Play / Pause as one press goes by what the track reads (D214)", () => {
  // A track that takes its time to open, a drive that has to wake: asked to
  // play, so the element is not paused, and nothing opened yet.
  const opening: Moment[] = [
    { event: "play", paused: false, failed: false, readyState: 0 },
    { event: "waiting", paused: false, failed: false, readyState: 0 },
    { event: "loadedmetadata", paused: false, failed: false, readyState: 1 },
  ];
  const opened: Moment[] = [
    { event: "canplay", paused: false, failed: false, readyState: 4 },
    { event: "playing", paused: false, failed: false, readyState: 4 },
  ];
  /** What a press after each of these moments does, the display having read `from`. */
  const pressed = (moments: Moment[], from: Shown) => shownThrough(7, moments, from).map(toggleStep);

  it("leaves a track that is opening under a button that says Play to start", () => {
    // From stopped, from a paused track or one a video was paused for, and
    // from nothing. By the element's `paused`, which is false at every one
    // of these moments, each press paused the track just asked for.
    for (const from of ["stopped", "paused", "none"] as const)
      expect(pressed(opening, from)).toEqual(["play", "play", "play"]);
  });

  it("pauses one that is opening under a button that still says Pause, from the track before it", () => {
    expect(pressed(opening, "playing")).toEqual(["pause", "pause", "pause"]);
  });

  it("pauses a track once it plays, wherever it was started from", () => {
    for (const from of ["stopped", "paused", "none", "playing"] as const)
      expect(pressed([...opening, ...opened], from).slice(-2)).toEqual(["pause", "pause"]);
  });

  it("plays a track that is paused or stopped, and is a standing start with none", () => {
    expect(toggleStep("paused")).toBe("play");
    expect(toggleStep("stopped")).toBe("play");
    expect(toggleStep("none")).toBe("play");
    // A track the person paused, whatever the display read before.
    expect(pressed([{ event: "pause", paused: true, failed: false, readyState: 4 }], "playing")).toEqual(["play"]);
  });

  it("tries a failed track again, whether or not the engine has paused its element", () => {
    const failed: Moment[] = [
      { event: "error", paused: false, failed: true, readyState: 0 },
      { event: "pause", paused: true, failed: true, readyState: 0 },
    ];
    for (const from of ["stopped", "paused", "none", "playing"] as const)
      expect(pressed(failed, from)).toEqual(["play", "play"]);
    // Play is then the retry, the library's to make (D209).
    expect(playAsks(playStep(true, false, true))).toBe("player:reopen");
  });

  it("does what the button says: it reads Pause exactly when the display reads playing", () => {
    for (const shows of ["playing", "paused", "stopped", "none"] as const)
      expect(toggleStep(shows) === "pause").toBe(shows === "playing");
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

describe("what the video window does with a video it is asked for", () => {
  it("plays on with the one it holds", () => {
    expect(videoStep(7, 7, false)).toBe("resume");
  });

  it("opens any other from its row", () => {
    expect(videoStep(7, 8, false)).toBe("open");
    expect(videoStep(null, 8, false)).toBe("open");
  });

  // Its drive came back as F: and the window still had the address on E:.
  it("opens the one it holds from its row too, once it has failed (D143, D209)", () => {
    expect(videoStep(7, 7, true)).toBe("open");
    expect(videoStep(7, 8, true)).toBe("open");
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

describe("a video window with no level of its own starts at the track's (D214)", () => {
  it("plays its first video where Main's volume is, unmuted", () => {
    const built = { volume: 1, muted: false };
    wearLevel(built, firstLevel(null, false, 0.05));
    expect(built).toEqual({ volume: 0.05, muted: false });
    expect(firstLevel(null, false, 0)).toEqual({ volume: 0, muted: false });
  });

  it("keeps its own once a video has played in it, whatever Main is at", () => {
    const own = { volume: 0.3, muted: true };
    expect(firstLevel(own, true, 0.05)).toBe(own);
    expect(firstLevel(own, true, null)).toBe(own);
  });

  it("takes the track's again while no video has played: what an element that never played wore is nobody's", () => {
    // A first video that would not open, built while Main was at full; Main
    // is at 5 % by the time the next video is clicked.
    const neverHeard = { volume: 1, muted: false };
    expect(firstLevel(neverHeard, false, 0.05)).toEqual({ volume: 0.05, muted: false });
    // Unmuted, as a first video is.
    expect(firstLevel({ volume: 0.4, muted: true }, false, 0.05)).toEqual({ volume: 0.05, muted: false });
  });

  it("leaves the element as it is when Main has not said", () => {
    expect(firstLevel(null, false, null)).toBeNull();
    expect(firstLevel(null, false, Number.NaN)).toBeNull();
    const worn = { volume: 0.6, muted: false };
    expect(firstLevel(worn, false, null)).toBe(worn);
  });

  it("holds the level to what an element takes", () => {
    expect(firstLevel(null, false, 1.5)).toEqual({ volume: 1, muted: false });
    expect(firstLevel(null, false, -1)).toEqual({ volume: 0, muted: false });
  });

  it("is the window's own from the first video that plays, read from the element", () => {
    // Playing: not paused, and able to play what it holds.
    expect(isPlaying({ paused: false, readyState: 4 })).toBe(true);
    expect(isPlaying({ paused: false, readyState: 3 })).toBe(true);
    // A file that will not open never reads so, whatever else it reads: an
    // element built to play by itself stays paused, and one asked to play
    // has opened nothing.
    expect(isPlaying({ paused: true, readyState: 0 })).toBe(false);
    expect(isPlaying({ paused: false, readyState: 0 })).toBe(false);
    expect(isPlaying({ paused: false, readyState: 1 })).toBe(false);
    // Nor one that opened and was paused before it played.
    expect(isPlaying({ paused: true, readyState: 4 })).toBe(false);
  });
});

describe("Main's title strip says what is wrong with what has the channel (D214)", () => {
  const gone = "Can't open this file. Moved or deleted?";

  it("says a track's error while the track has the channel", () => {
    expect(stripSays(gone, false)).toBe(gone);
  });

  it("says nothing of it while a video is the transport: the strip is the video's", () => {
    expect(stripSays(gone, true)).toBeNull();
  });

  it("has nothing to say when nothing is wrong, whoever has the channel", () => {
    expect(stripSays(null, false)).toBeNull();
    expect(stripSays(null, true)).toBeNull();
  });
});

describe("the video window's title bar", () => {
  const bare = "hurricane-party — video";

  it("names the video the window holds", () => {
    expect(windowTitle({ title: "Storm prep" }, bare)).toBe("Storm prep");
  });

  it("reads as it did before it held any, once it has let go of its track", () => {
    expect(windowTitle(null, bare)).toBe(bare);
  });
});

describe("loading a track's file anew where it stands (D258)", () => {
  const at = { ended: false, seeking: false, error: null };

  it("is for a track that was playing and goes on from there", () => {
    expect(anewAtPause(at, true)).toBe(true);
  });

  it("is not for one still opening, ended, on its way to another place, or failed", () => {
    expect(anewAtPause(at, false)).toBe(false);
    expect(anewAtPause({ ...at, ended: true }, true)).toBe(false);
    expect(anewAtPause({ ...at, seeking: true }, true)).toBe(false);
    expect(anewAtPause({ ...at, error: { code: 4 } }, true)).toBe(false);
  });

  it("is at a pause for the kinds that land where they are asked to", () => {
    for (const old of [false, true]) {
      expect(["a.m4a", "b.WAV", "c.aif", "d.aiff"].every((f) => betterAnew(f, 3600, old))).toBe(true);
      expect(["a.flac", "b.aac", "c.ogg", "m4a", "d"].some((f) => betterAnew(f, 60, old))).toBe(false);
    }
  });

  it("is at a pause for an MP3 only where old sound follows, and not for a long one", () => {
    expect(betterAnew("a.mp3", 240, false)).toBe(false);
    expect(betterAnew("a.mp3", 240, true)).toBe(true);
    expect(betterAnew("a.mp3", 3600, true)).toBe(false);
  });

  it("is at a seek for all but a FLAC, which lands somewhere else but at its start", () => {
    expect(["a.mp3", "b.m4a", "c.wav", "flac.mp3", "d"].every((f) => landsLikeASeek(f, 30))).toBe(true);
    expect(["a.flac", "/music/B.FLAC"].some((f) => landsLikeASeek(f, 30))).toBe(false);
    expect(landsLikeASeek("a.flac", 0)).toBe(true);
  });
});

describe("a file that would not open (D259)", () => {
  const answers: (TrackFile | null)[] = [{ is: "away", drive: "hp" }, { is: "there" }, { is: "unread" }, null];

  it("is offered for removal only when it has gone", () => {
    const gone: TrackFile = { is: "gone" };
    for (const said of [fileSays(gone, "file"), fileSays(gone, "video"), rowSays("A Song", gone)]) {
      expect(said.remove).toBe(true);
      expect(said.said).toContain("Moved or deleted?");
    }
    for (const file of answers) {
      for (const said of [fileSays(file, "file"), fileSays(file, "video"), rowSays("A Song", file)]) {
        expect(said.remove).toBe(false);
        expect(said.said).not.toContain("deleted");
      }
    }
  });

  it("is said to be on its drive, or there and not for this computer", () => {
    expect(fileSays({ is: "away", drive: "hp" }, "file").said).toBe("On hp, which isn't plugged in");
    expect(fileSays({ is: "there" }, "file").said).toBe("This computer can't play this file");
    expect(fileSays({ is: "there" }, "video").said).toContain("still there");
    expect(rowSays("A Song", { is: "there" }).said).toBe("“A Song” is there, but this computer can't play it.");
  });
});

describe("a video that opens and does not play, with no error (D259)", () => {
  // Read on a Mac with no AV1 decoder; NETWORK_LOADING is 2.
  it("never plays when the element waits for nothing and has no picture", () => {
    expect(neverPlays({ readyState: 1, networkState: 1 })).toBe(true);
    expect(neverPlays({ readyState: 1, networkState: 2 })).toBe(false);
    expect(neverPlays({ readyState: 2, networkState: 1 })).toBe(false);
  });

  it("plays its sound alone when it has a picture track and no picture", () => {
    expect(soundAlone({ videoWidth: 0, videoTracks: { length: 1 } })).toBe(true);
    expect(soundAlone({ videoWidth: 0, videoTracks: { length: 0 } })).toBe(false);
    expect(soundAlone({ videoWidth: 1280, videoTracks: { length: 1 } })).toBe(false);
    // An engine that does not say how many it has.
    expect(soundAlone({ videoWidth: 0 })).toBe(false);
  });
});
