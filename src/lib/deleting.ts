// Deleting files from disk after a removal (D83, D84): every path is on
// screen before the yes. The dialog is the system's own and does not scroll,
// so it prints what fits, and past that the library lists them all under the
// line that offers the delete (D220).

/**
 * The line after a removal: what went, and whose files are still there.
 * `kept` is how many of them have a file, as far as the library knows. One
 * whose Download again was cancelled has none (D220), and the line does not
 * say that its file is still somewhere.
 */
export function removedLine(removed: { title: string; path: string }[], kept: number): string {
  const n = removed.length;
  if (n === 1) {
    const [r] = removed;
    return `Removed “${r.title}” from the library. ${kept ? `Its file is still at ${r.path}` : "It had no file."}`;
  }
  const files =
    kept === n
      ? "Their files are still on disk."
      : kept === 0
        ? "None of them had a file."
        : `Only ${kept} of their files ${kept === 1 ? "is" : "are"} still on disk.`;
  return `Removed ${n} tracks from the library. ${files}`;
}

/** How many paths the dialog prints: a screenful, on a small screen. */
export const DIALOG_PATHS = 12;

/** Whether the library lists the files itself, since the dialog cannot name them all. */
export function listedBelow(count: number): boolean {
  return count > DIALOG_PATHS;
}

/** The dialog's words. */
export function deleteAsk(paths: string[]): string {
  const n = paths.length;
  const head = n === 1 ? "Delete this file from disk?" : `Delete these ${n} files from disk?`;
  const rest = listedBelow(n) ? `\n…and ${n - DIALOG_PATHS} more. All ${n} are listed in the library window.` : "";
  return `${head}\n\n${paths.slice(0, DIALOG_PATHS).join("\n")}${rest}\n\nThere is no undo.`;
}

/** The button's tooltip: where every path is. */
export function deleteTip(count: number): string {
  return listedBelow(count) ? "Asks first. Every path is in the list below" : "Asks first, and shows every path";
}
