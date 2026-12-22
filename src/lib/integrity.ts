// What Check files says when it is done (#164, D142).

/** What a pass over the library came to, as `integrity:done` carries it. */
export type Report = {
  /** Every row the pass took, the missing ones included. */
  looked: number;
  passed: number;
  failed: number;
  /** Not on disk: not read, so not checked. A rescan's to deal with (#78). */
  missing: number;
  /**
   * There, and a read of it failed: a drive pulled part way, another program
   * holding the file. Not checked either, and not marked, since that says
   * nothing about the file; the next check reads it again (D205).
   */
  unread: number;
};

/**
 * The line the library shows when a check ends. A file that is not there was
 * not checked and is not as it was, so it is left out of the count and named
 * on its own, rather than counted in under "Everything is as it was". The
 * same goes for a file that is there and could not be read.
 *
 * `standing` is how many files an earlier check marked and nobody has
 * accepted or removed. A pass does not look at those again, so with any of
 * them still listed the all-clear would be said over a line of failures.
 */
export function doneLine(r: Report, standing = 0): string {
  const read = Math.max(0, r.looked - r.missing - r.unread);
  const files = read === 0 ? "no files" : `${read} file${read === 1 ? "" : "s"}`;
  const more = read > 0 ? " more" : "";
  // What the check did not get to read, each kind named on its own.
  const rest = [
    r.missing > 0 && `${r.missing}${more} could not be found.`,
    r.unread > 0 && `${r.unread}${more} could not be read this time.`,
  ]
    .filter(Boolean)
    .join(" ");
  if (read === 0) return rest ? `Checked ${files}: ${rest}` : `Checked ${files}.`;
  if (r.failed > 0) return `Checked ${files}: ${r.failed} failed.${rest && ` ${rest}`}`;
  if (rest || standing > 0) return `Checked ${files}: nothing has changed.${rest && ` ${rest}`}`;
  return `Checked ${files}. Everything is as it was.`;
}
