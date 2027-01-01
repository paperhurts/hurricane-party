// A line of words in a box of a skin: whether it fits, and how far it is
// squeezed across when it does not (#147, D278).

/** Under this the letters are squashed past reading, and an ellipsis says more (D130). */
export const TIGHTEST = 0.6;

/**
 * Fractions of a pixel a line may be over and still be drawn as it is. Only
 * the arithmetic's own crumbs: a line that fits exactly can measure
 * 18.0000019 in a box of 18.
 */
const CRUMBS = 0.05;

/** Clear room, in pixels: more than a clock's digits can give and take. */
const CLEAR = 6;

/**
 * Whether the rolled-up title has to scroll (D283). Once it does it goes on
 * until there is clear room for it: the clock beside it has digits that are
 * not all one width in every face, and it would stop and start with them.
 */
export const scrolls = (words: number, room: number, already: boolean) =>
  words > room + CRUMBS - (already ? CLEAR : 0);

/**
 * How much of its own width a line is drawn at, and whether it is cut instead.
 * `words` and `room` are widths in pixels, in fractions. In whole numbers a
 * line up to a pixel and a half too wide passed for one that fits, and STOP
 * was drawn as ST….
 */
export function fitLine(words: number, room: number): { squeeze: number; cut: boolean } {
  if (words <= room + CRUMBS) return { squeeze: 1, cut: false };
  const squeeze = room / words;
  return squeeze < TIGHTEST ? { squeeze: 1, cut: true } : { squeeze, cut: false };
}
