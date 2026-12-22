// What Check files says when it is done (#164, D142).

/** What a pass over the library came to, as `integrity:done` carries it. */
export type Report = {
  /** Every row the pass took, the missing ones included. */
  looked: number;
  passed: number;
  failed: number;
  /** Not on disk: not read, so not checked. A rescan's to deal with (#78). */
  missing: number;
};

/**
 * The line the library shows when a check ends. A file that is not there was
 * not checked and is not as it was, so it is left out of the count and named
 * on its own, rather than counted in under "Everything is as it was".
 */
export function doneLine(r: Report): string {
  const read = Math.max(0, r.looked - r.missing);
  const files = `${read} file${read === 1 ? "" : "s"}`;
  if (r.missing === 0) {
    return r.failed > 0 ? `Checked ${files}: ${r.failed} failed.` : `Checked ${files}. Everything is as it was.`;
  }
  if (read === 0) return `Checked no files: ${r.missing} could not be found.`;
  const gone = `${r.missing} more could not be found.`;
  return r.failed > 0
    ? `Checked ${files}: ${r.failed} failed. ${gone}`
    : `Checked ${files}: nothing has changed. ${gone}`;
}
