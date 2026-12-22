// What a player window does with the media element it holds. An element says
// less than it seems to. On one that failed to open, `play()` is refused with
// no event; and a `play()` that a newer load or a pause overtook rejects just
// as a real refusal does. Main reads and drives its <audio> through these, so
// the rules can be tested without one.

/** What Play means for the track Main holds. */
export type PlayStep = "start" | "reopen" | "resume";

/**
 * What Play does. With nothing held, or stopped, it is a standing start, the
 * library's call (D97). Otherwise the element plays on from where it is
 * (D68), unless it holds an error: then nothing is loaded in it and `play()`
 * is refused without a word, so the file is opened again. It may be back, on
 * a drive that came back (D143).
 */
export function playStep(held: boolean, stopped: boolean, failed: boolean): PlayStep {
  if (!held || stopped) return "start";
  return failed ? "reopen" : "resume";
}

/**
 * What to say about a `play()` the element refused, or null for nothing.
 *
 * An `AbortError` is no refusal: it is how the element says a newer load or a
 * pause overtook this `play()` before it began, and whatever overtook it has
 * its own say. And when the element holds an error, its own verdict ("moved
 * or deleted?") is the specific one. The words are for what is left.
 */
export function playRefusal(e: unknown, failed: boolean): string | null {
  if (failed) return null;
  const said = typeof e === "object" && e !== null ? (e as { name?: unknown; message?: unknown }) : null;
  if (said?.name === "AbortError") return null;
  return `Couldn't play: ${said?.message ?? String(e)}`;
}
