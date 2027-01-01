// Keys that mean the same in more than one window.

/**
 * Ctrl+F, or a Mac's Cmd+F: find (D121). Not the two together, which on a Mac
 * is full screen (D276).
 */
export const findKey = (e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey">): boolean =>
  e.key.toLowerCase() === "f" && e.ctrlKey !== e.metaKey;
