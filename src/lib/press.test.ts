import { describe, expect, it } from "vitest";
import { firstPress, firstPresses, type Heard, type Hears } from "./press";

/**
 * A stand-in for a window: what the rule asked to hear, and a way to send an
 * event through it as the capture phase does, before whatever is under the
 * pointer. `reaches` is whether it went on to that.
 *
 * `press` is the press of the mouse button by itself, and `click` a click as
 * an engine gives it: made with the mouse, the press first and then the
 * click, with the same count on both; made from the keyboard (a count of 0),
 * the click alone.
 */
function standIn() {
  const heard: { type: string; hear: (click: Heard) => void; capture: boolean }[] = [];
  const win: Hears = { addEventListener: (type, hear, capture) => void heard.push({ type, hear, capture }) };
  const through = (type: "mousedown" | "click" | "dblclick", detail: number) => {
    let stopped = false;
    let prevented = false;
    const click: Heard = { detail, stopPropagation: () => void (stopped = true), preventDefault: () => void (prevented = true) };
    for (const h of heard) if (h.type === type) h.hear(click);
    return { click, stopped, prevented, reaches: !stopped };
  };
  const press = (detail: number) => through("mousedown", detail);
  const click = (detail: number) => {
    if (detail > 0) press(detail);
    return through("click", detail);
  };
  return { win, heard, through, press, click };
}

/**
 * A stand-in for a window with downloads in it: what each command was sent
 * with, in order, and what else in the window a click reached. `button` is a
 * click on a button that acts on downloads; `other` is a click on anything
 * else, named by what it would do.
 */
function downloads() {
  const { win, heard, through, press, click } = standIn();
  const sent: [string, number][] = [];
  const reached: string[] = [];
  const action = firstPresses(win)((cmd: string, id: number) => {
    sent.push([cmd, id]);
    return sent.length;
  });
  const button = (detail: number, cmd: string, id: number) => {
    const made = click(detail);
    return made.reaches ? action(made.click, cmd, id) : undefined;
  };
  const other = (type: "click" | "dblclick", detail: number, what: string) => {
    if ((type === "click" ? click(detail) : through(type, detail)).reaches) reached.push(what);
  };
  return { win, heard, through, press, click, sent, reached, action, button, other };
}

describe("a double-click is one press (D215)", () => {
  it("takes a click made by itself", () => {
    expect(firstPress({ detail: 1 })).toBe(true);
  });

  it("drops the second click of a double-click", () => {
    // The list has been redrawn between the two: this is the click that used
    // to press the Resume drawn where Pause was.
    expect(firstPress({ detail: 2 })).toBe(false);
  });

  it("drops every click after it", () => {
    expect(firstPress({ detail: 3 })).toBe(false);
    expect(firstPress({ detail: 4 })).toBe(false);
    expect(firstPress({ detail: 17 })).toBe(false);
  });

  it("takes a press from the keyboard, which carries no count", () => {
    expect(firstPress({ detail: 0 })).toBe(true);
  });

  it("takes a press whose count is not a count, and leaves no button dead", () => {
    expect(firstPress({ detail: Number.NaN })).toBe(true);
    expect(firstPress({ detail: -1 })).toBe(true);
    expect(firstPress({} as { detail: number })).toBe(true);
  });

  it("reads only the count, whatever else the click carries", () => {
    // A plain object and not an engine's event: where the click was, and what
    // was under it, are not part of the rule.
    const click = { detail: 2, clientX: 400, clientY: 120, target: null, isTrusted: true };
    expect(firstPress(click)).toBe(false);
    expect(firstPress({ ...click, detail: 1 })).toBe(true);
  });
});

describe("an action behind the rule", () => {
  it("runs for a click made by itself, with what the button gave it", () => {
    const { sent, action } = downloads();
    expect(action({ detail: 1 }, "pause_job", 7)).toBe(1);
    expect(sent).toEqual([["pause_job", 7]]);
  });

  it("runs for a press from the keyboard", () => {
    const { sent, action } = downloads();
    action({ detail: 0 }, "cancel_job", 8);
    expect(sent).toEqual([["cancel_job", 8]]);
  });

  it("a double-click on Pause pauses, and does not press the Resume drawn under it", () => {
    const { sent, action } = downloads();
    action({ detail: 1 }, "pause_job", 7);
    expect(action({ detail: 2 }, "resume_job", 7)).toBeUndefined();
    expect(sent).toEqual([["pause_job", 7]]);
  });

  it("a double-click on Cancel takes its own row, and not the one that moved up", () => {
    const { sent, action } = downloads();
    action({ detail: 1 }, "cancel_job", 7);
    action({ detail: 2 }, "cancel_job", 8);
    action({ detail: 3 }, "cancel_job", 9);
    expect(sent).toEqual([["cancel_job", 7]]);
  });

  it("takes the next press once the count has started again", () => {
    const { sent, action } = downloads();
    action({ detail: 1 }, "pause_job", 7);
    action({ detail: 2 }, "resume_job", 7);
    action({ detail: 1 }, "resume_job", 7);
    expect(sent).toEqual([
      ["pause_job", 7],
      ["resume_job", 7],
    ]);
  });

  it("is dropped for a later click that no press of its own came before", () => {
    // A finished row's Dismiss took the first click, and a failed row's
    // Dismiss, which is a cancel, has moved up under the second.
    const { sent, reached, button, other } = downloads();
    other("click", 1, "dismiss a finished row");
    expect(button(2, "cancel_job", 8)).toBeUndefined();
    // A click that was dropped took no press: the window owes nothing for it.
    other("click", 3, "dismiss a finished row");
    expect(sent).toEqual([]);
    expect(reached).toEqual(["dismiss a finished row", "dismiss a finished row"]);
  });
});

describe("the window, once a download button has taken a press", () => {
  it("is heard before anything in it: mousedown, click and dblclick, in the capture phase", () => {
    const { heard } = downloads();
    expect(heard.map((h) => [h.type, h.capture])).toEqual([
      ["mousedown", true],
      ["click", true],
      ["dblclick", true],
    ]);
  });

  it("lets the second click of a double-click on the last row's Cancel reach nothing", () => {
    // The row went, Downloads went with it, and the library rose under the
    // pointer: with a playlist open, the × that takes a track out of it.
    const { sent, reached, click, button, other } = downloads();
    button(1, "cancel_job", 7);
    const second = click(2);
    expect([second.stopped, second.prevented]).toEqual([true, true]);
    other("click", 2, "take a track out of the playlist");
    other("dblclick", 2, "rename a playlist");
    expect(sent).toEqual([["cancel_job", 7]]);
    expect(reached).toEqual([]);
  });

  it("stops the dblclick that follows too, and keeps what it would have done from happening", () => {
    const { through, click, button } = downloads();
    button(1, "cancel_job", 7);
    click(2);
    const dbl = through("dblclick", 2);
    expect([dbl.stopped, dbl.prevented]).toEqual([true, true]);
  });

  it("lets no later click of that multi-click through either, on a download button or off one", () => {
    const { sent, reached, button, other } = downloads();
    button(1, "cancel_job", 7);
    button(2, "cancel_job", 8);
    other("click", 3, "dismiss a finished row");
    other("click", 4, "filter the list");
    button(5, "cancel_job", 9);
    expect(sent).toEqual([["cancel_job", 7]]);
    expect(reached).toEqual([]);
  });

  it("starts again at the next click that is a press of its own", () => {
    const { sent, reached, button, other } = downloads();
    button(1, "cancel_job", 7);
    other("click", 2, "take a track out of the playlist");
    // Half a second later, or with the pointer moved: a new count.
    other("click", 1, "play a track");
    other("click", 2, "play a track");
    other("dblclick", 2, "rename a playlist");
    button(1, "pause_job", 8);
    expect(sent).toEqual([
      ["cancel_job", 7],
      ["pause_job", 8],
    ]);
    expect(reached).toEqual(["play a track", "play a track", "rename a playlist"]);
  });

  it("starts again at a press from the keyboard, which has no press of the mouse in it", () => {
    const { sent, reached, button, other } = downloads();
    button(1, "cancel_job", 7);
    // Enter on something else: a click with no count and no mousedown.
    other("click", 0, "open a playlist");
    other("click", 2, "play a track");
    expect(sent).toEqual([["cancel_job", 7]]);
    expect(reached).toEqual(["open a playlist", "play a track"]);
  });

  it("starts again at a press of the mouse that gives no click", () => {
    // Long after a Pause was pressed: a download finishes while its Cancel is
    // held, so the button pressed is gone by the release and no click comes
    // of that press. The next one, made at once, is the second click of a
    // double-click, on the Dismiss drawn there. No download button began it.
    const { sent, reached, press, button, other } = downloads();
    button(1, "pause_job", 7);
    press(1);
    other("click", 2, "dismiss a finished row");
    other("dblclick", 2, "rename a playlist");
    expect(sent).toEqual([["pause_job", 7]]);
    expect(reached).toEqual(["dismiss a finished row", "rename a playlist"]);
  });

  it("does not start again at a later press of the multi-click, click or no click", () => {
    const { sent, reached, press, button, other } = downloads();
    button(1, "cancel_job", 7);
    // The second press, on a button that is gone by its release: no click.
    press(2);
    other("click", 3, "take a track out of the playlist");
    button(4, "cancel_job", 8);
    expect(sent).toEqual([["cancel_job", 7]]);
    expect(reached).toEqual([]);
  });

  it("keeps a later press of the multi-click from giving anything the focus, and does not stop it", () => {
    // What a press does by itself: a list box opens, and the keyboard's focus
    // goes to the × that rose into the row's place, for the next Space.
    const { press, button } = downloads();
    const first = press(1);
    expect([first.stopped, first.prevented]).toEqual([false, false]);
    button(1, "cancel_job", 7);
    for (const n of [2, 3]) {
      const later = press(n);
      expect([later.stopped, later.prevented]).toEqual([false, true]);
    }
  });

  it("leaves a later press alone where no download button began it", () => {
    // Two presses in a text field choose a word, and that is the press's.
    const { press, button } = downloads();
    button(1, "pause_job", 7);
    press(1);
    const word = press(2);
    expect([word.stopped, word.prevented]).toEqual([false, false]);
  });

  it("never stops the press that starts the count again, with a press taken before it", () => {
    // The press the window hears the mouse for: one of its own, made while
    // the note stands. It ends the note and goes on to what it fell on.
    const { press, button } = downloads();
    button(1, "cancel_job", 7);
    const next = press(1);
    expect([next.stopped, next.prevented]).toEqual([false, false]);
  });

  it("starts again at a click of its own whose press the window did not hear", () => {
    // A click can come with no press of the mouse before it. By the Pointer
    // Events rule a cancelled pointerdown gives none, and the reorder grips
    // cancel theirs (read, not run on an engine). The click by itself still
    // starts the count again, and is not stopped.
    const { reached, through, button, other } = downloads();
    button(1, "cancel_job", 7);
    const alone = through("click", 1);
    expect([alone.stopped, alone.prevented]).toEqual([false, false]);
    other("click", 2, "play a track");
    expect(reached).toEqual(["play a track"]);
  });

  it("starts again at a press of the mouse that carries no count", () => {
    // Neither engine gives a real press a count of 0. A count an engine did
    // not give still never leaves the window deaf.
    const { reached, press, button, other } = downloads();
    button(1, "cancel_job", 7);
    press(0);
    other("click", 2, "play a track");
    expect(reached).toEqual(["play a track"]);
  });

  it("leaves alone a double-click that no download button began, each press of it heard", () => {
    // Dismiss down a list of finished rows, and a playlist's name renamed by
    // a double-click: nothing behind the rule took the first of these clicks.
    const { reached, other } = downloads();
    other("click", 1, "dismiss a finished row");
    other("click", 2, "dismiss a finished row");
    other("click", 3, "dismiss a finished row");
    other("click", 1, "open a playlist");
    other("click", 2, "open a playlist");
    other("dblclick", 2, "rename a playlist");
    expect(reached).toEqual([
      "dismiss a finished row",
      "dismiss a finished row",
      "dismiss a finished row",
      "open a playlist",
      "open a playlist",
      "rename a playlist",
    ]);
  });

  it("lets through the press itself, and a press from the keyboard", () => {
    const { click, button } = downloads();
    expect(click(1).reaches).toBe(true);
    button(1, "pause_job", 7);
    // Enter on the Resume drawn in its place: no count, so a press.
    const key = click(0);
    expect([key.stopped, key.prevented]).toEqual([false, false]);
  });

  it("stops the rest of a multi-click after a press from the keyboard, until a press of its own", () => {
    const { sent, reached, button, other } = downloads();
    button(0, "pause_job", 7);
    other("click", 2, "take a track out of the playlist");
    other("click", 1, "play a track");
    other("click", 2, "play a track");
    expect(sent).toEqual([["pause_job", 7]]);
    expect(reached).toEqual(["play a track", "play a track"]);
  });

  it("never takes a dblclick for a press of its own, whatever count it carries", () => {
    const { reached, button, other } = downloads();
    button(1, "cancel_job", 7);
    other("dblclick", 0, "rename a playlist");
    other("dblclick", 1, "rename a playlist");
    // And the dblclick did not start the count again.
    other("click", 3, "take a track out of the playlist");
    expect(reached).toEqual([]);
  });

  it("keeps its count to itself: a press in one window stops nothing in another", () => {
    const library = downloads();
    const planning = downloads();
    library.button(1, "cancel_job", 7);
    planning.other("click", 2, "hide the run");
    library.other("click", 2, "take a track out of the playlist");
    expect(planning.reached).toEqual(["hide the run"]);
    expect(library.reached).toEqual([]);
  });
});
