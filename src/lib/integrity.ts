// What Check files says when it is done (#164, D142), and what the quiet pass
// after launch says when there is something only it can say (D205).

/** A file a pass could not read: where it is, and what the system said. */
export type Unread = { path: string; why: string };

/**
 * What a pass over the library came to, as `integrity:done` carries it when
 * a check a person asked for ends, and what the quiet pass after launch has
 * come to so far, as `integrity:quiet` carries it: as that pass fails to read
 * each of the first files the report names, and once more when it returns if
 * it counted more of them than it named.
 */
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
  /**
   * The first of those in the pass's order, by name, three at most; `unread`
   * counts them all. No row is marked for a read that failed, so these names
   * are the only way a person learns which file it was, and a file that fails
   * every read is one going bad. A file past the third is counted and named
   * nowhere, and while the same files keep failing the three a pass names
   * are the same three every time (D205).
   */
  unread_files: Unread[];
};

/**
 * The files a pass could not read, each with the system's reason, and a count
 * of the ones the report did not name. Empty when it names none.
 */
function unreadNames(r: Report): string {
  const named = r.unread_files.map((f) => `${f.path}: ${f.why}`);
  const others = r.unread - named.length;
  if (named.length && others > 0) named.push(`and ${others} other${others === 1 ? "" : "s"}.`);
  return named.join("; ");
}

/**
 * The line the library shows when a check ends. A file that is not there was
 * not checked and is not as it was, so it is left out of the count and named
 * on its own, rather than counted in under "Everything is as it was". The
 * same goes for a file that is there and could not be read, and the first of
 * those are named after the count, since nothing else on screen says which
 * they were.
 *
 * `standing` is how many files an earlier check marked and nobody has
 * accepted or removed. A pass does not look at those again, so with any of
 * them still listed the all-clear would be said over a line of failures.
 */
export function doneLine(r: Report, standing = 0): string {
  const read = Math.max(0, r.looked - r.missing - r.unread);
  const files = read === 0 ? "no files" : `${read} file${read === 1 ? "" : "s"}`;
  const more = read > 0 ? " more" : "";
  // What the check did not get to read, each kind named on its own. The
  // unread come last, so the files named are the ones that sentence counts.
  const rest = [
    r.missing > 0 && `${r.missing}${more} could not be found.`,
    r.unread > 0 && `${r.unread}${more} could not be read this time.`,
    r.unread > 0 && unreadNames(r),
  ]
    .filter(Boolean)
    .join(" ");
  if (read === 0) return rest ? `Checked ${files}: ${rest}` : `Checked ${files}.`;
  if (r.failed > 0) return `Checked ${files}: ${r.failed} failed.${rest && ` ${rest}`}`;
  if (rest || standing > 0) return `Checked ${files}: nothing has changed.${rest && ` ${rest}`}`;
  return `Checked ${files}. Everything is as it was.`;
}

/**
 * What the library says for the quiet pass after launch, or `null` when it
 * has nothing to say, which is nearly always: that pass marks what it finds
 * and the marks speak for it. A file it could not read is not marked (D205),
 * so this line is all that says so. Without it a file on a failing drive
 * would be read up to the failure at every launch and never mentioned.
 */
export function quietLine(r: Report): string | null {
  if (r.unread <= 0) return null;
  const said = `The check after launch could not read ${r.unread} file${r.unread === 1 ? "" : "s"} this time.`;
  const names = unreadNames(r);
  return names ? `${said} ${names}` : said;
}

/**
 * Whether an offer is on the library's notice line as it is drawn now. An
 * offer is a button beside the notice (delete the file, remove the rows
 * whose files are gone, make it audio only, remove the video), and its
 * button is drawn only beside the line it was made with (D211): `own` is
 * the text each offer asked about was made with, `undefined` for one that is
 * not held, and an offer is on the line while the notice still says exactly
 * that. No offer is drawn without a notice.
 *
 * The notice's markup in App.svelte draws each button by this, one offer at
 * a time, so what is asked here is what is on screen and not whether an
 * offer is still held: nothing takes an offer away when its line is replaced
 * or emptied. The quiet pass asks it of all four and leaves the line alone
 * while any is on it, the watch asks it of a file to delete, and the delete
 * and the prune ask it of themselves before they act. A file to delete and
 * rows to prune were once drawn beside whatever the notice said, so the
 * button that deletes a file stood beside lines that named no file.
 */
export function offerShowing(notice: string | null, own: (string | undefined)[]): boolean {
  if (!notice) return false;
  return own.includes(notice);
}

/**
 * The events on which the library window reads the marks again (D211). A
 * mark is on a row, and neither comes nor goes by that window's buttons
 * alone. `integrity:changed` is a check marking or clearing a file, or
 * Accept. `library-changed` is the rows themselves changing, from any
 * window: a row leaves by Remove from library and by a prune in the library
 * window, and by **remove** on Main's "moved or deleted?" strip and the
 * video window's (D84), which the library window hears of by that event and
 * nothing else; and a download that came down short is marked as it lands
 * (D142), which that event follows and `integrity:changed` does not.
 *
 * App.svelte listens for each of these and reads the marks, so this list is
 * what the screen goes by. Read on the first alone, a marked row removed in
 * Main went on being counted in the line above the list with no row left to
 * show, and a short download wore its tag without being counted there or
 * offered Download again.
 */
export const MARKS_READ_ON = ["integrity:changed", "library-changed"] as const;
