// A double-click is one press (D215). A stop does not hold the windows while
// the download is ended (D210), so the list is redrawn between the two clicks
// of a double-click and the second lands on what the first one drew: the
// Resume where Pause was, the Cancel of the row that moved up, or, when the
// row that went was the last one in the list, whatever part of the window
// rose into its place. So a button that acts on downloads takes the first
// click and drops the rest, and once one has taken a click its window lets no
// later click of that multi-click reach anything. Both halves come from
// `firstPresses`, made once for a window: an action is made behind the rule
// by what it gives back, and is handed the click that asked for it.

/** The part of a button's `click` event the rule reads. */
export type Click = { readonly detail: number };

/**
 * A click as a window hears it, which can be kept from what is under it; and
 * the press of the mouse button before it, which carries the same count.
 */
export type Heard = Click & { stopPropagation(): void; preventDefault(): void };

/** What the rule asks of a window: to hear its presses and clicks before anything in it does. */
export type Hears = {
  addEventListener(type: "mousedown" | "click" | "dblclick", hear: (click: Heard) => void, capture: boolean): void;
};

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
 * What it costs: a press made on purpose on the same spot is dropped with
 * the accidental one, and not only the second. Both engines go on counting
 * for as long as each press comes inside the double-click time of the one
 * before it, so the count starts again only when that time has passed with
 * no press, or the next press is made a few pixels away: a press made again
 * because the last one did nothing is dropped again.
 */
export function firstPress(click: Click): boolean {
  return !(click.detail > 1);
}

/**
 * The rule for one window. What comes back makes an action behind the rule:
 * that action takes the click first, runs with the rest for a press of its
 * own, and does nothing for a later click of a multi-click. It cannot be
 * called without a click to judge, so a button cannot reach it round the
 * rule.
 *
 * And from a press taken until the count starts again, the window lets no
 * click through to anything: the button the second click of a double-click
 * lands on need not be one of these. The row that was cancelled may have been
 * the last, and what rose under the pointer a playlist row's ×, which asks
 * nothing. So the window is heard here, in the capture phase, before anything
 * in it: `click`, and the `dblclick` that follows a second click whatever
 * became of that click. The one call does both, so no action is behind the
 * rule in a window that is not heard.
 *
 * The window knows the count has started again by the next click that is a
 * press of its own, and by the next press of the mouse button that is one:
 * `mousedown`, heard the same way. A press does not always give a click.
 * Neither engine gives one when what was pressed is gone by the release, so
 * a note that waited for a click stood for as long as the window heard none,
 * and a double-click made an hour later, whose first press was such a one,
 * was stopped.
 *
 * A double-click that no such action began is left alone: Dismiss down a
 * list of finished rows, a playlist's name renamed. One is not, where the
 * window hears nothing of its first press: a disabled button gives it
 * neither a `mousedown` nor a `click`. If the last press this window did hear
 * was one of these actions', however long before, the second click is
 * stopped. Only a note that lapsed by time would close that, and the rule
 * has no timer.
 *
 * A later press of such a multi-click is kept from doing what a press does by
 * itself, before any click: opening a list box, and taking the keyboard's
 * focus. The second press of a double-click on the only download's Cancel
 * falls on what rose into its place, and the focus with it, so that Space
 * straight after took a track out of the playlist that was open. The press
 * is not stopped, so whatever else hears presses still does.
 */
export function firstPresses(win: Hears): <A extends unknown[], R>(act: (...args: A) => R) => (click: Click, ...args: A) => R | undefined {
  // Whether an action behind the rule has run since the count last started
  // again. One for each window, and never for the whole app.
  let taken = false;
  const rest = (click: Heard) => {
    if (!taken) return;
    click.stopPropagation();
    click.preventDefault();
  };
  // A press of its own starts the count again, whether or not a click comes
  // of it. A later press of the multi-click does not, and gives nothing the
  // focus.
  win.addEventListener(
    "mousedown",
    (down) => {
      if (firstPress(down)) taken = false;
      else if (taken) down.preventDefault();
    },
    true,
  );
  win.addEventListener(
    "click",
    (click) => {
      if (firstPress(click)) taken = false;
      else rest(click);
    },
    true,
  );
  // Never a press of its own, whatever count it carries.
  win.addEventListener("dblclick", rest, true);
  return (act) =>
    (click, ...args) => {
      if (!firstPress(click)) return undefined;
      taken = true;
      return act(...args);
    };
}
