// The dropdown's rules (#250, D240): what a key does to one, and where its
// list goes. Out of Dropdown.svelte so a test can run them, which has no
// window to press keys in.

import { fold } from "./smart";

/** One line of a dropdown's list. */
export type Choice<T = string> = {
  value: T;
  label: string;
  /** The heading it stands under. Lines with the same one are given together. */
  group?: string;
  /** Shown and never picked: a line that says nothing is picked yet. */
  disabled?: boolean;
};

/** The part of a `keydown` the rules read. */
export type Key = Pick<KeyboardEvent, "key" | "altKey" | "ctrlKey" | "metaKey" | "repeat">;

/**
 * What a key does. `at` is a line's place in the list, -1 for none. "nothing"
 * is a key that is the dropdown's and has no use just now, so the window must
 * not have it either; "leave" closes the list and lets the key go on.
 */
export type Does = { does: "open" | "move" | "pick"; at: number } | { does: "close" | "leave" | "nothing" };

/** What the dropdown is when the key comes: `at` is the line it is on, or closed, the one that is picked. */
export type Now = { choices: readonly Choice<unknown>[]; open: boolean; at: number };

/** Letters closer together than this are one word, as in a native list. */
const WORD_MS = 1000;
/** What Page Up and Page Down go by. */
const PAGE = 10;

const live = (choices: Now["choices"], at: number) => at in choices && !choices[at].disabled;

/** The line `by` lines on from `at`, over those that cannot be picked, and no further than the ends. */
export function step(choices: Now["choices"], at: number, by: number): number {
  const on = choices.map((_, i) => i).filter((i) => live(choices, i));
  const to = on.indexOf(at) + by;
  return on[Math.max(0, Math.min(on.length - 1, to))] ?? -1;
}

/** Left and Right too, which a native list on Windows takes as Up and Down. */
const STEPS: Record<string, number> = {
  ArrowDown: 1,
  ArrowRight: 1,
  ArrowUp: -1,
  ArrowLeft: -1,
  PageDown: PAGE,
  PageUp: -PAGE,
  Home: -Infinity,
  End: Infinity,
};

/**
 * The keys of one dropdown, which remember the word being typed. What comes
 * back answers what a key does, or null for one that is not the dropdown's:
 * Escape on a closed one is the window's, and Ctrl+F always is.
 *
 * Only Enter and Space pick. Walking the list changes nothing, and nor does
 * leaving it with Tab or Escape: some of these act the moment they are given
 * a value, and one reads a browser's cookies.
 */
export function dropdownKeys(clock: () => number = () => performance.now()): (e: Key, now: Now) => Does | null {
  let word = "";
  let last = -Infinity;

  /** The line the word typed so far is the start of. One letter again and again goes through all that begin with it. */
  function typed(letter: string, { choices, at }: Now): number {
    word = clock() - last < WORD_MS ? word + letter : letter;
    last = clock();
    const again = [...word].every((c) => c === word[0]);
    const start = fold(again ? word[0] : word);
    for (let i = 0; i < choices.length; i++) {
      const line = (Math.max(at, again ? -1 : 0) + (again ? 1 : 0) + i) % choices.length;
      if (live(choices, line) && fold(choices[line].label).startsWith(start)) return line;
    }
    return at;
  }

  return (e, now) => {
    const { key } = e;
    const { choices, open } = now;
    const at = live(choices, now.at) ? now.at : -1;
    if (e.ctrlKey || e.metaKey) return null;
    // The two ways a native list on Windows is opened and shut besides.
    const toggles = e.altKey ? key === "ArrowDown" || key === "ArrowUp" : key === "F4";
    if (e.altKey && !toggles) return null;
    if (key === "Tab") {
      last = -Infinity;
      return open ? { does: "leave" } : null;
    }
    if (key === "Escape" && !open && !e.repeat) return null;

    // A space this soon after a letter is part of the word: "Wee Man".
    const inWord = open && clock() - last < WORD_MS;
    const picks = key === "Enter" || (key === " " && !inWord);
    if (toggles || picks || key === "Escape") {
      // One press does one thing. Held down, Enter would open the list, pick
      // and open it again, and Escape would go on to the window behind it.
      if (e.repeat) return { does: "nothing" };
      last = -Infinity;
      if (!open) return { does: "open", at };
      return picks && at >= 0 ? { does: "pick", at } : { does: "close" };
    }
    if (key in STEPS) {
      last = -Infinity;
      const by = STEPS[key];
      // A closed one opens where it is, except for the two that name a line.
      if (!open && Number.isFinite(by)) return { does: "open", at };
      return { does: open ? "move" : "open", at: step(choices, at, by) };
    }
    if ([...key].length === 1) return { does: open ? "move" : "open", at: typed(key, { choices, open, at }) };
    return null;
  };
}

/** Between the control and its list, and between the list and the window's edge. */
const GAP = 2;
const EDGE = 4;
/** A long list scrolls past this height. */
const TALLEST = 320;

/**
 * Where a list of `height` goes for a control that is from `top` to `bottom`
 * in a window `room` high, and how high it may be: under the control where it
 * fits, over it where it does not and there is more room there. A drawn list
 * cannot leave its window, as a native one can, so at a control that is out of
 * sight it stops at the edge.
 */
export function upright(control: { top: number; bottom: number }, height: number, room: number): { top: number; height: number } {
  const bottom = Math.max(control.bottom, EDGE - GAP);
  const top = Math.min(control.top, room - EDGE + GAP);
  const under = room - EDGE - bottom - GAP;
  const over = top - GAP - EDGE;
  const want = Math.min(height, TALLEST);
  const down = want <= under || under >= over;
  const high = Math.max(0, Math.min(want, down ? under : over));
  return { top: down ? bottom + GAP : top - GAP - high, height: high };
}

/** Where a list `width` wide starts, for a control that starts at `left`: with it, unless it would run past the window's side. */
export function across(left: number, width: number, room: number): number {
  return Math.max(EDGE, Math.min(left, room - EDGE - width));
}

/** The widest a list may be in a window `room` wide. */
export const widest = (room: number) => room - 2 * EDGE;
