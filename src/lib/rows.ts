// A playlist row named by itself, not by where it was (#252, D197). The
// windows draw a list as it was when the library last said; an edit made
// before the next redraw names the row and the rows it was dropped between,
// and Rust finds them where they are now.

/**
 * Where a moved row is dropped: `before` the row it was dropped above (null at
 * the bottom), `after` the row above the line (null at the top).
 */
export type Place = { before: number | null; after: number | null };

/**
 * A row's key: its own id in a hand list, which may hold a track twice, and
 * the track's in the library and a smart list, which hold it once.
 */
export function rowKey(t: { id: number; item: number | null }): string {
  return t.item != null ? `i${t.item}` : `m${t.id}`;
}

/** The rows either side of a drop line at index `at` (0..n) among `ids`, null past either end. */
export function between(ids: readonly (number | null)[], at: number): { above: number | null; below: number | null } {
  return {
    above: at > 0 ? (ids[at - 1] ?? null) : null,
    below: at < ids.length ? (ids[at] ?? null) : null,
  };
}

/**
 * Where row `moved`, dropped between `above` and `below`, goes; null where it
 * would not move: dropped just above or just below itself, or alone.
 */
export function placeFor(moved: number, above: number | null, below: number | null): Place | null {
  if (above === moved || below === moved) return null;
  if (above == null && below == null) return null;
  return { before: below, after: above };
}

/** A list as the playlist window drew it: the queue, at one moment. */
export type Drawn = { listId: number | null; smart?: boolean; name: string; items: readonly { id: number }[] };

/**
 * Where a scanned folder's tracks go, and which of them: into the list ADD
 * was pressed on, never the one that is the queue by the time the scan ends.
 * The folder dialog and the scan can take minutes, and the queue becomes
 * another list whenever a row of one is played meanwhile (D120), so the list
 * is named from the press, as REM and a drag name theirs (D197).
 *
 * `pressed` is the queue when ADD was pressed and `now` what the window shows
 * when the scan is back. Null where the press was not on a hand list: the
 * library is not a list, and a smart playlist fills itself (#165). Tracks
 * the list already holds are left alone, by its rows as last drawn: `now`'s
 * while the window still shows that list, else those from the press.
 */
export function addPlan(
  pressed: Drawn,
  now: Drawn,
  ids: readonly number[],
): { listId: number; name: string; put: number[]; already: number } | null {
  if (pressed.listId == null || pressed.smart) return null;
  const same = now.listId === pressed.listId;
  const have = new Set((same ? now : pressed).items.map((t) => t.id));
  const put = ids.filter((id) => !have.has(id));
  return { listId: pressed.listId, name: same ? now.name : pressed.name, put, already: ids.length - put.length };
}
