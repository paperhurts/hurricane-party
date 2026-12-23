import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Visual } from "./gl";
import { BACK_WITHIN_MS, Stage, type Trouble } from "./stage";
import { silentFrame } from "./visualsframe";

/** A style that remembers what it was told. */
class Fake implements Visual {
  calm = false;
  ramp: string[] | null = null;
  size: [number, number] | null = null;
  drawn = 0;
  disposed = false;
  setRamp(hexes: string[]) {
    this.ramp = hexes;
  }
  resize(w: number, h: number) {
    this.size = [w, h];
  }
  render() {
    this.drawn++;
  }
  dispose() {
    this.disposed = true;
  }
}

/** A stage of two styles on a canvas the test can take the graphics from.
 * `made` is every style built, oldest first; `trouble` the last thing told. */
function setup(flowFails: () => string | null = () => null) {
  const canvas = new EventTarget();
  const made: Fake[] = [];
  const make = () => {
    const v = new Fake();
    made.push(v);
    return v;
  };
  let trouble: Trouble<"flow" | "fractal"> = { broken: {}, graphics: "gone" };
  const stage = new Stage<"flow" | "fractal">(
    canvas,
    {
      flow: () => {
        const why = flowFails();
        if (why) throw new Error(why);
        return make();
      },
      fractal: make,
    },
    (t) => (trouble = t),
  );
  return {
    stage,
    made,
    trouble: () => trouble,
    draw: (style: "flow" | "fractal" = "flow") => stage.render(style, silentFrame(), 1, 1 / 60),
    /** The graphics go; true when the page asked for them back. */
    lose: () => !canvas.dispatchEvent(new Event("webglcontextlost", { cancelable: true })),
    giveBack: () => canvas.dispatchEvent(new Event("webglcontextrestored")),
  };
}

const RAMP = ["low", "high"];

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

describe("the visuals' stage", () => {
  it("asks for lost graphics back, and draws nothing until they are", () => {
    const s = setup();
    s.draw();
    expect(s.made[0].drawn).toBe(1);
    expect(s.lose()).toBe(true);
    s.draw();
    expect(s.made[0].drawn).toBe(1);
    s.giveBack();
    s.draw();
    expect(s.made).toHaveLength(4);
    expect(s.made[2].drawn).toBe(1);
  });

  it("builds the styles again with the ramp, the calm and the size they had", () => {
    const s = setup();
    s.stage.setRamp(RAMP);
    s.stage.setCalm(true);
    s.stage.resize(800, 600);
    s.lose();
    s.giveBack();
    for (const v of s.made.slice(2)) expect([v.ramp, v.calm, v.size]).toEqual([RAMP, true, [800, 600]]);
    // What the old ones held went with their context.
    for (const v of s.made.slice(0, 2)) expect(v.disposed).toBe(false);
  });

  it("keeps a skin, a calm or a size that changed while they were gone", () => {
    const s = setup();
    s.stage.setRamp(["old"]);
    s.stage.resize(800, 600);
    s.lose();
    s.stage.setRamp(RAMP);
    s.stage.setCalm(true);
    s.stage.resize(1920, 1080);
    expect(s.made[0].size).toEqual([800, 600]);
    s.giveBack();
    expect([s.made[2].ramp, s.made[2].calm, s.made[2].size]).toEqual([RAMP, true, [1920, 1080]]);
  });

  it("draws what was on at once when the size changes, which empties the canvas", () => {
    const s = setup();
    s.stage.resize(800, 600);
    expect(s.made.map((v) => v.drawn)).toEqual([0, 0]);
    s.draw("fractal");
    s.stage.resize(1920, 1080);
    expect(s.made.map((v) => v.drawn)).toEqual([0, 2]);
    // Not on graphics that are gone.
    s.lose();
    s.stage.resize(800, 600);
    expect(s.made.map((v) => v.drawn)).toEqual([0, 2]);
  });

  it("says so when they do not come back, and takes it back when they do", () => {
    const s = setup();
    expect(s.trouble().graphics).toBe("here");
    s.lose();
    vi.advanceTimersByTime(BACK_WITHIN_MS - 1);
    expect(s.trouble().graphics).toBe("lost");
    vi.advanceTimersByTime(1);
    expect(s.trouble().graphics).toBe("gone");
    s.giveBack();
    expect(s.trouble().graphics).toBe("here");
  });

  it("says nothing when they come back in time", () => {
    const s = setup();
    s.lose();
    vi.advanceTimersByTime(BACK_WITHIN_MS - 1);
    s.giveBack();
    vi.advanceTimersByTime(BACK_WITHIN_MS * 2);
    expect(s.trouble().graphics).toBe("here");
  });

  it("goes on losing and getting them back", () => {
    const s = setup();
    for (let i = 0; i < 3; i++) {
      expect(s.lose()).toBe(true);
      s.giveBack();
    }
    s.draw("fractal");
    expect(s.made.at(-1)!.drawn).toBe(1);
  });

  it("says why a style would not start, while the other works", () => {
    let why: string | null = "no shader";
    const s = setup(() => why);
    expect(s.trouble().broken).toEqual({ flow: "no shader" });
    s.draw("flow");
    s.draw("fractal");
    expect(s.made[0].drawn).toBe(1);
    // One that starts the second time is no longer broken.
    why = null;
    s.lose();
    s.giveBack();
    expect(s.trouble().broken).toEqual({});
  });

  it("lets go of everything when the window closes", () => {
    const s = setup();
    s.lose();
    s.giveBack();
    s.stage.dispose();
    expect(s.made.slice(2).every((v) => v.disposed)).toBe(true);
    expect(s.lose()).toBe(false);
    vi.advanceTimersByTime(BACK_WITHIN_MS * 2);
    expect(s.trouble().graphics).toBe("here");
  });
});
