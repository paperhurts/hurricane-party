// Something done every few milliseconds, whether or not anybody can see the
// page. WebKit runs the timers of a page nobody can see about once a second,
// which left the visuals, the companion and the pipe with one frame a second
// of the sixty asked for whenever Main was covered or minimised
// (docs/spike-macos.md). A Worker's timers it leaves alone.

/** Calls `tick` every `ms` until the function it returns is called. */
export type Every = (tick: () => void, ms: number) => () => void;

/** The page's own timer. */
export const byTimer: Every = (tick, ms) => {
  const id = setInterval(tick, ms);
  return () => clearInterval(id);
};

const worker = () => new Worker(new URL("./ticks.worker.ts", import.meta.url), { type: "module" });

/** A Worker's, for as long as something wants the ticks. One that fails leaves it to the page's. */
export function byWorker(make: () => Worker = worker): Every {
  return (tick, ms) => {
    let timer: (() => void) | null = null;
    let over = false;
    const w = make();
    w.onmessage = () => tick();
    w.onerror = () => {
      w.terminate();
      if (!over) timer ??= byTimer(tick, ms);
    };
    w.postMessage(ms);
    return () => {
      over = true;
      w.terminate();
      timer?.();
    };
  };
}
