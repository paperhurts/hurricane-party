import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AudioGraph, clampVolume } from "./audio";

/** A context that is running or suspended, and a chain of nodes that do
 * nothing. */
class FakeContext {
  state = "running";
  destination = {};
  currentTime = 0;
  suspend = vi.fn(async () => void (this.state = "suspended"));
  resume = vi.fn(async () => void (this.state = "running"));
  private node = () => ({ frequency: {}, Q: {}, gain: {}, connect() {} });
  createMediaElementSource = this.node;
  createGain = this.node;
  createBiquadFilter = this.node;
  createAnalyser = this.node;
}

/** An element with a track in it, or none, that says what the test has it say. */
class FakeElement extends EventTarget {
  src = true;
  volume = 0.3;
  hasAttribute(name: string) {
    return name === "src" && this.src;
  }
}

let ctx: FakeContext;
let el: FakeElement;
let graph: AudioGraph;
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("AudioContext", FakeContext);
  el = new FakeElement();
  graph = new AudioGraph(el as unknown as HTMLMediaElement);
  ctx = graph.ctx as unknown as FakeContext;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("letting go of the sound device (#88)", () => {
  it("lets go a while after the last sound", async () => {
    graph.idle();
    expect(ctx.state).toBe("running");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.state).toBe("suspended");
  });

  it("never cuts a track started right after", async () => {
    // A track unloaded, or one that would not open, and another played.
    graph.idle();
    await vi.advanceTimersByTimeAsync(1000);
    graph.resume();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.suspend).not.toHaveBeenCalled();
    expect(ctx.state).toBe("running");
  });

  it("waits from the last time it went quiet, however many ways said so", async () => {
    graph.idle();
    graph.idle();
    graph.resume();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.suspend).not.toHaveBeenCalled();
  });

  it("takes the device back for the next track", async () => {
    graph.idle();
    await vi.advanceTimersByTimeAsync(10_000);
    await graph.resume();
    expect(ctx.state).toBe("running");
  });

  it("lets go when the track is taken out of the element, whose `pause` never comes", async () => {
    el.src = false;
    el.dispatchEvent(new Event("emptied"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.state).toBe("suspended");
  });

  it("holds on when the element is emptied for the next track", async () => {
    el.dispatchEvent(new Event("emptied"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.suspend).not.toHaveBeenCalled();
  });
});

/** A param that records its value, its ramps and what was dropped. */
class FakeParam {
  value = 1;
  did: string[] = [];
  setTargetAtTime(v: number, at: number) {
    this.did.push(`ramp to ${v} from ${at}`);
  }
  cancelScheduledValues(from: number) {
    this.did.push(`drop from ${from}`);
  }
}
/** A node that records what it was connected to, to see how the graph is wired. */
class WiredNode {
  out: WiredNode[] = [];
  gain = new FakeParam();
  frequency = new FakeParam();
  Q = new FakeParam();
  constructor(readonly kind: string) {}
  connect(n: WiredNode) {
    this.out.push(n);
  }
}
class WiredContext extends FakeContext {
  createMediaElementSource = () => new WiredNode("source") as never;
  createGain = () => new WiredNode("gain") as never;
  createBiquadFilter = () => new WiredNode("biquad") as never;
  createAnalyser = () => new WiredNode("analyser") as never;
}

describe("the volume (#267)", () => {
  function build(volume?: number) {
    vi.stubGlobal("AudioContext", WiredContext);
    const el = new FakeElement();
    const graph = new AudioGraph(el as unknown as HTMLMediaElement, volume);
    const { source } = graph as unknown as { source: WiredNode };
    return { el, graph, ctx: graph.ctx as unknown as WiredContext, first: source.out[0] };
  }

  it("is a gain straight after the source, where WebView2 applied the element's", () => {
    const { first } = build(0.4);
    expect(first.kind).toBe("gain");
    expect(first.gain.value).toBe(0.4);
    // And the EQ's preamp after it, so the EQ and the analysers are fed as before.
    expect(first.out[0].kind).toBe("gain");
    expect(first.out[0].out[0].kind).toBe("biquad");
  });

  it("leaves the element at full volume, which WebKitGTK would ignore anyway", () => {
    expect(build(0.4).el.volume).toBe(1);
  });

  it("follows the slider, clamped, without touching the element", () => {
    const { el, graph, ctx, first } = build();
    expect(first.gain.value).toBe(1);
    ctx.currentTime = 5;
    graph.setVolume(0.25);
    graph.setVolume(7);
    graph.setVolume(Number.NaN);
    expect(first.gain.did).toEqual(["ramp to 0.25 from 5", "ramp to 1 from 5", "ramp to 0 from 5"]);
    expect(el.volume).toBe(1);
  });

  it("is set at once while the graph is idle, so the next play does not begin at the old loudness", async () => {
    const { graph, first } = build();
    graph.idle();
    await vi.advanceTimersByTimeAsync(10_000);
    graph.setVolume(0.05);
    expect(first.gain.did).toEqual(["drop from 0"]);
    expect(first.gain.value).toBe(0.05);
    // Playing again, a drag is ramped as before.
    await graph.resume();
    graph.setVolume(0.5);
    expect(first.gain.did.at(-1)).toBe("ramp to 0.5 from 0");
  });

  it("is set at once while the graph is on its way to idle", async () => {
    const { graph, ctx, first } = build();
    let idled = () => {};
    ctx.suspend = vi.fn(() => new Promise<undefined>((done) => (idled = () => done(undefined))));
    graph.idle();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(ctx.state).toBe("running");
    graph.setVolume(0.05);
    expect(first.gain.value).toBe(0.05);
    idled();
  });
});

describe("clampVolume", () => {
  it("keeps 0..1 and makes anything else silence or full", () => {
    expect(clampVolume(0.5)).toBe(0.5);
    expect(clampVolume(-1)).toBe(0);
    expect(clampVolume(2)).toBe(1);
    expect(clampVolume(Number.NaN)).toBe(0);
  });
});
