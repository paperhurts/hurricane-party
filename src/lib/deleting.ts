// Deleting files from disk after a removal (D83, D84): every path is on
// screen before the yes. The dialog is the system's own and does not scroll,
// so it prints what fits, and past that the library lists them all under the
// line that offers the delete (D220).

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
