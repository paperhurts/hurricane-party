import { describe, expect, it } from "vitest";
import { firstPress, pressed } from "./press";

describe("a double-click is one press (D210)", () => {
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

  it("reads a real click event as it is", () => {
    // Only the count is read: where the click was, and what was under it, are
    // not part of the rule.
    const click = { detail: 2, clientX: 400, clientY: 120, target: null, isTrusted: true };
    expect(firstPress(click)).toBe(false);
    expect(firstPress({ ...click, detail: 1 })).toBe(true);
  });
});

describe("an action behind the rule", () => {
  /** A stand-in for the downloads: what each command was sent with, in order. */
  function downloads() {
    const sent: [string, number][] = [];
    const action = pressed((cmd: string, id: number) => {
      sent.push([cmd, id]);
      return sent.length;
    });
    return { sent, action };
  }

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
});
