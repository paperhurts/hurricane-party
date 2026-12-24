/**
 * When a page shows which button the keyboard is on: while a person goes from
 * one to the next with Tab, and at no other time (D233).
 *
 * The engine's own rule is wider. A button clicked with the mouse has the
 * focus, and the next key of any kind puts a ring on it: Shift, or the
 * keyboard's Play key, which means the player and not that button. So every
 * window's entry calls `ringForTab`, and app.css draws the ring only under
 * the attribute it sets.
 */

/** On the page's root element while Tab is what moves the focus. */
const TABBING = "data-tabbing";

type Root = Pick<Element, "setAttribute" | "removeAttribute">;

/** Heard on the way down, since a button may keep the event to itself. */
export function ringForTab(page: EventTarget = window, root: Root = document.documentElement) {
  page.addEventListener(
    "keydown",
    (e) => {
      const { key, altKey, ctrlKey, metaKey } = e as KeyboardEvent;
      if (key === "Tab" && !altKey && !ctrlKey && !metaKey) root.setAttribute(TABBING, "");
    },
    { capture: true },
  );
  page.addEventListener("pointerdown", () => root.removeAttribute(TABBING), { capture: true });
}
