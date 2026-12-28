import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { byTimer, byWorker } from "./ticks";

describe("ticks", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("come from the page's timer until they are stopped", () => {
    const tick = vi.fn();
    const stop = byTimer(tick, 4);
    vi.advanceTimersByTime(40);
    expect(tick).toHaveBeenCalledTimes(10);
    stop();
    vi.advanceTimersByTime(40);
    expect(tick).toHaveBeenCalledTimes(10);
  });

  function fake() {
    const w = { onmessage: null, onerror: null, postMessage: vi.fn(), terminate: vi.fn() } as unknown as Worker;
    return { w, says: () => w.onmessage?.({ data: 0 } as MessageEvent), fails: () => w.onerror?.({} as ErrorEvent) };
  }

  it("come from a Worker, told how often, and end with it", () => {
    const { w, says } = fake();
    const tick = vi.fn();
    const stop = byWorker(() => w)(tick, 4);
    expect(w.postMessage).toHaveBeenCalledWith(4);
    says();
    says();
    vi.advanceTimersByTime(40);
    expect(tick).toHaveBeenCalledTimes(2);
    stop();
    expect(w.terminate).toHaveBeenCalled();
  });

  it("fall back to the page's timer when the Worker fails, once, and not after a stop", () => {
    const { w, fails } = fake();
    const tick = vi.fn();
    const stop = byWorker(() => w)(tick, 4);
    fails();
    fails();
    vi.advanceTimersByTime(40);
    expect(tick).toHaveBeenCalledTimes(10);
    stop();
    fails();
    vi.advanceTimersByTime(40);
    expect(tick).toHaveBeenCalledTimes(10);
  });
});
