// Download again… on a damaged track (#164, D220): what its dialog and its
// notice say, and when its row says the new file is on its way. The doing is
// one command in Rust (`again.rs`).

/** What this asks of a row in Downloads: how it stands, and the track it is for, if one. */
type Download = { status: string; replaces?: number | null };

/**
 * Whether a track's new file is on its way. A paused download still is; a
 * failed one is not, and then the row offers Download again once more. Asked
 * of the jobs and not of the mark, so it follows a Pause, a Cancel and a
 * Retry, none of which touches the library's rows (D206).
 */
export function onItsWay(jobs: Download[], id: number): boolean {
  return jobs.some((j) => j.replaces === id && ["queued", "running", "paused"].includes(j.status));
}

/**
 * The dialog: the path that goes (D83), what is kept, and what is not. It
 * says how long the track has no file for, since a download can be cancelled
 * or fail for good, and the row then stays as it is.
 */
export function againAsk(path: string): string {
  return [
    "Delete this file and download it again?",
    path,
    "The track keeps its place in your playlists and any EQ of its own, but has no file until the download finishes. There is no undo for the file on disk.",
  ].join("\n\n");
}

/** The notice after. `gone`: there was no file to delete. */
export function againLine(gone: boolean): string {
  return `${gone ? "Queued it again." : "Deleted the file and queued it again."} The track stays where it is, and plays when the download finishes.`;
}
