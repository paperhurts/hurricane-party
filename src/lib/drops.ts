/**
 * What a page does with something dropped on it: refuses it (D219).
 *
 * A page that says nothing about drops leaves them to the browser, which may
 * open the file or the link in the page's place. So every window's entry calls
 * `refuseDrops`, and the pointer shows "no" over the app. Behind it, no window
 * can go to a page that is not the app's (`pages.rs`), whatever sends it.
 *
 * Text and links dropped on a text field are the field's, as they always
 * were: a link from a browser goes into the box it is dropped on.
 */

/** The kinds of field a drop types into. A slider or a checkbox takes nothing. */
const TYPED = ["text", "search", "url", "number", "textarea"];

type Field = { type?: unknown; readOnly?: boolean; disabled?: boolean };

/** Whether what is being dragged is text, over a field that takes it. */
export function isForField(types: readonly string[], over: EventTarget | null): boolean {
  // A picture dragged out of a browser is a file and a link at once, and a
  // file is what a field has no use for.
  if (!over || types.includes("Files")) return false;
  const { type, readOnly, disabled } = over as Field;
  return TYPED.includes(type as string) && !readOnly && !disabled;
}

function refuse(e: DragEvent) {
  // Something on the page has taken it already.
  if (e.defaultPrevented) return;
  if (isForField(e.dataTransfer?.types ?? [], e.target)) return;
  e.preventDefault();
  if (e.dataTransfer) e.dataTransfer.dropEffect = "none";
}

/**
 * Refuse what is dropped anywhere on this page. All three events: the browser
 * asks again at each, and takes the default of whichever was not answered.
 */
export function refuseDrops(page: EventTarget = window) {
  for (const type of ["dragenter", "dragover", "drop"]) {
    page.addEventListener(type, refuse as EventListener);
  }
}
