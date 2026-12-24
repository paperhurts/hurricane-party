/**
 * Hurricane Party Planning (#163, D140): what the window goes on saying of
 * the run a press started, once the press is over (D212).
 *
 * The press is answered with one line, "Saving 13. Closing this window stops
 * nothing…". It was written once and kept for as long as the window was open,
 * so it sat over a run that had been paused whole, and over no run at all
 * once every download of it had been cancelled from the library. Whether it
 * is still true is decided here, from the run as the queue has it now
 * (`prep::latest`), so it can be tested without a window.
 */

/** What the line is judged by, of a run's progress (`prep::latest`). */
export type Run = { id: number; total: number; running: number; queued: number; offline: number };

/** A press that queued: the batch `prep_go` gave back, and how many downloads went into it. */
export type Pressed = { batch: number; count: number };

/**
 * How many of a run's downloads are in flight: downloading, queued, or
 * waiting out a lost connection (D141). These are the ones Pause acts on and
 * the ones that carry on with the window closed. A paused one is on hold, a
 * failed one is going nowhere, and a saved one has landed.
 */
export function flight(run: Run | null): number {
  return run ? run.running + run.queued + run.offline : 0;
}

/**
 * The line a press is answered with, for as long as it is true, and null
 * when it is not.
 *
 * It is said only of the run the press started, while that run is on show
 * here, still has every download the press queued, and has some of them in
 * flight. So it goes when the run is paused whole and comes back when it is
 * resumed; it goes when the last download lands or fails, and comes back,
 * with the number the press gave it, while a failed one is tried again (a
 * retried run is a run under way, and nothing here tells the two apart); it
 * goes for good when any of the run is cancelled, since Cancel drops the row
 * (D117) and the run is no longer the one the line counted; and it goes with
 * the run when a person hides that here. A window opened again has pressed
 * nothing, and says nothing.
 *
 * What the window says of a cancelled run instead, if anything, is not
 * decided here: this only ever takes the line away.
 */
export function saving(pressed: Pressed | null, run: Run | null, hidden: number | null): string | null {
  if (!pressed || !run) return null;
  if (run.id !== pressed.batch || run.id === hidden) return null;
  if (run.total !== pressed.count || flight(run) === 0) return null;
  return `Saving ${pressed.count}. Closing this window stops nothing: they carry on in the library's Downloads.`;
}
