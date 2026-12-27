// A timer of its own thread, for `ticks.ts`: told how often, it says so each
// time.
onmessage = (e: MessageEvent<number>) => setInterval(() => postMessage(0), e.data);
