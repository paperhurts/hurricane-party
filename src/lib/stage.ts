// The visuals window's styles, on the one WebGL context its canvas has (#167).
// The machine can take that context away at any time: a driver update or
// reset, a laptop waking, a graphics process that restarts. Every program and
// texture goes with it, and it comes back only to a page that asked for it, so
// a window left open through one would sit blank until it was closed. Here the
// styles are built again when it returns, wearing what they wore.

import type { Visual } from "./gl";
import type { VisualsFrame } from "./visualsframe";

/** How long lost graphics have to come back before the window says so. */
export const BACK_WITHIN_MS = 5000;

/** What stands between the person and the visuals. */
export type Trouble<Id extends string> = {
  /** Why a style could not start, by style. */
  broken: Partial<Record<Id, string>>;
  /** Whether the graphics are here, or lost a moment ago, or gone: lost for
   * so long that they may not come back. */
  graphics: "here" | "lost" | "gone";
};

export class Stage<Id extends string> {
  private visuals: Partial<Record<Id, Visual>> = {};
  private broken: Partial<Record<Id, string>> = {};
  private ramp: string[] | null = null;
  private calm = false;
  private size: [number, number] | null = null;
  /** What is on the canvas: the style and its last frame. */
  private shown: [Id, VisualsFrame, number] | null = null;
  private lost = false;
  private patience: ReturnType<typeof setTimeout> | null = null;

  /** `tell` hears of trouble as it comes and goes, the first time before
   * this returns. */
  constructor(
    private readonly canvas: EventTarget,
    private readonly makers: Record<Id, () => Visual>,
    private readonly tell: (t: Trouble<Id>) => void,
  ) {
    canvas.addEventListener("webglcontextlost", this.onLost);
    canvas.addEventListener("webglcontextrestored", this.onRestored);
    this.build();
  }

  /** The skin's analyser ramp, as `#rrggbb` strings. */
  setRamp(hexes: string[]): void {
    this.ramp = hexes;
    this.each((v) => v.setRamp(hexes));
  }

  setCalm(calm: boolean): void {
    this.calm = calm;
    this.each((v) => (v.calm = calm));
  }

  /**
   * The canvas's drawing buffer is now `w` x `h` physical pixels, and empty:
   * a canvas given a size loses what was on it. So its last frame is drawn
   * again at once. The next one may be a while: coming back from full screen,
   * the webview has held them for close to four seconds, all of it black.
   */
  resize(w: number, h: number): void {
    this.size = [w, h];
    this.each((v) => v.resize(w, h));
    if (this.shown) {
      const [style, f, t] = this.shown;
      this.render(style, f, t, 0);
    }
  }

  render(style: Id, f: VisualsFrame, t: number, dt: number): void {
    this.shown = [style, f, t];
    if (!this.lost) this.visuals[style]?.render(f, t, dt);
  }

  dispose(): void {
    this.canvas.removeEventListener("webglcontextlost", this.onLost);
    this.canvas.removeEventListener("webglcontextrestored", this.onRestored);
    this.wait(null);
    this.each((v) => v.dispose());
    this.visuals = {};
  }

  private onLost = (e: Event) => {
    // The asking: a browser gives the context back only to a page that stops
    // this event here.
    e.preventDefault();
    this.lost = true;
    this.tell({ broken: this.broken, graphics: "lost" });
    this.wait(() => this.tell({ broken: this.broken, graphics: "gone" }));
  };

  private onRestored = () => {
    this.wait(null);
    this.lost = false;
    this.build();
  };

  /** Every style, new. The old ones are let go of rather than disposed:
   * what they held died with the context they were built on. */
  private build(): void {
    this.visuals = {};
    this.broken = {};
    for (const id of Object.keys(this.makers) as Id[]) {
      try {
        const v = this.makers[id]();
        if (this.ramp) v.setRamp(this.ramp);
        v.calm = this.calm;
        if (this.size) v.resize(...this.size);
        this.visuals[id] = v;
      } catch (e) {
        this.broken[id] = e instanceof Error ? e.message : String(e);
      }
    }
    this.tell({ broken: this.broken, graphics: "here" });
  }

  private each(f: (v: Visual) => void): void {
    if (this.lost) return;
    for (const v of Object.values<Visual | undefined>(this.visuals)) if (v) f(v);
  }

  private wait(then: (() => void) | null): void {
    if (this.patience) clearTimeout(this.patience);
    this.patience = then && setTimeout(then, BACK_WITHIN_MS);
  }
}
