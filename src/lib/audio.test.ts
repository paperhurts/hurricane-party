import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AudioGraph } from "./audio";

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
