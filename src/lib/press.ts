// A double-click is one press (D210). A stop does not hold the windows while
// the download is ended, so the list is redrawn between the two clicks of a
// double-click and the second lands on what the first one drew: the Resume
// where Pause was, the Cancel of the row that moved up. A button that acts on
// downloads takes the first click and drops the rest: its action is made
// with `pressed`, and is handed the click that asked for it.

/** The part of a button's `click` event the rule reads. */
export type Click = { readonly detail: number };

/**
 * Whether a click is a press of its own, and not the second or a later click
 * of a multi-click.
 *
 * `detail` is the engine's own count: 1 for a click by itself, 2 for the
 * second click of a double-click, 3 for the third, and on up. It is counted
 * by the system's double-click time and distance and not by what is under the
 * pointer, so the second click brings its 2 to a button that was not there
 * for the first. A press made without a pointer, from the keyboard or by a
 * script's `click()`, carries 0 and is a press. So is anything that is not
 * plainly a later click: a count an engine did not give never leaves a button
 * dead.
 *
 * Read from the source of both engines and run on both: WebView2's Blink,
 * which on Windows is handed a count made from `GetDoubleClickTime` and
 * `SM_CXDOUBLECLK`, and WebKitGTK, which makes its own from
 * `gtk-double-click-time` and `gtk-double-click-distance`.
 *
 * What it costs: a second press made on purpose, on the same spot and inside
 * that time, is dropped with the accidental one.
 */
export function firstPress(click: Click): boolean {
  return !(click.detail > 1);
}

/**
 * An action behind the rule: what comes back takes the click first, runs the
 * action with the rest for a press of its own, and does nothing for a later
 * click of a multi-click. An action made this way cannot be called without a
 * click to judge, so a button cannot reach it round the rule.
 */
export function pressed<A extends unknown[], R>(act: (...args: A) => R): (click: Click, ...args: A) => R | undefined {
  return (click, ...args) => (firstPress(click) ? act(...args) : undefined);
}
