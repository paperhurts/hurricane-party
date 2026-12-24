import { describe, expect, it } from "vitest";
import { Flow } from "./flow";
import { Fractal } from "./fractal";
import { silentFrame } from "./visualsframe";
import tokens from "../../design/tokens.json";

/** A canvas whose WebGL only remembers the float uniforms, as 32-bit floats,
 * which is what the shader gets. */
function recorder() {
  const sent = new Map<string, number[]>();
  const gl = new Proxy(
    {},
    {
      get(_, call) {
        if (call === "getUniformLocation") return (_program: unknown, name: string) => name;
        if (call === "uniform1f" || call === "uniform2f")
          return (name: string, ...v: number[]) => void sent.set(name, v.map(Math.fround));
        return () => ({});
      },
    },
  );
  const canvas = { getContext: () => gl } as unknown as HTMLCanvasElement;
  return { canvas, sent };
}

const MONTH = 30 * 86400;
const FRAME = 1 / 60;
const TURN = Math.PI * 2;

/** How far each frame moved a uniform, over a second of frames a month in. */
function steps(style: Flow | Fractal, sent: Map<string, number[]>, name: string, i: number, period: number): number[] {
  const at: number[] = [];
  for (let f = 0; f <= 60; f++) {
    style.render(silentFrame(), MONTH + f * FRAME, FRAME);
    at.push(sent.get(name)![i]);
  }
  return at.slice(1).map((v, k) => (v - at[k] + period) % period);
}

describe("a style left on for a month", () => {
  it("the Flow's swirl still glides, a little every frame", () => {
    const { canvas, sent } = recorder();
    const flow = new Flow(canvas);
    flow.resize(320, 200);
    for (const d of steps(flow, sent, "sway", 0, TURN)) expect(d).toBeCloseTo(0.6 * FRAME, 5);
    for (const d of steps(flow, sent, "sway", 1, TURN)) expect(d).toBeCloseTo(0.45 * FRAME, 5);
  });

  it("the Fractal still turns, and its colours still slide, a little every frame", () => {
    const { canvas, sent } = recorder();
    const fractal = new Fractal(canvas);
    fractal.resize(320, 200);
    const ramp = tokens.themes.eyewall.visualizer.palette;
    fractal.setRamp(ramp);
    for (const d of steps(fractal, sent, "rot", 0, TURN)) expect(d).toBeCloseTo(0.02 * FRAME, 5);
    // Where a month of music leaves the colours: about five ramp steps a second.
    (fractal as unknown as { hue: number }).hue = MONTH * 5;
    for (const d of steps(fractal, sent, "hue", 0, ramp.length)) expect(d).toBeCloseTo(0.02, 5);
  });
});
