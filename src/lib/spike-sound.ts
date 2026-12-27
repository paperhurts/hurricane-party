// docs/spike-macos.md, the sound stage. On `spike/macos`, which is not merged.
//
// Plays files whose pitch says which second it is (tools/spike-macos/tones.py)
// through the player's own graph, from where the player loads its media, and
// takes every sample that comes out of the end of it. So "did it start at the
// start" and "is what is heard where the clock says" are read, not listened to.
import { invoke } from "@tauri-apps/api/core";
import { AudioGraph } from "./audio";
import { mediaSrc } from "./media";

/** One block out of the graph: when, where the clock was, and what it held. */
type Block = { at: number; clock: number; loud: number; heard: number };

const say = (line: string) => invoke("spike_say", { line });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
const n = (v: number, d = 2) => (Number.isFinite(v) ? v.toFixed(d) : String(v));

/** The second a block of the tone is from, by its zero crossings. */
function second(x: Float32Array, rate: number): number {
  let first = -1;
  let last = -1;
  let count = 0;
  for (let i = 1; i < x.length; i++) {
    const a = x[i - 1];
    const b = x[i];
    if (a < 0 === b < 0) continue;
    last = i - 1 + a / (a - b);
    if (first < 0) first = last;
    count++;
  }
  if (count < 4) return NaN;
  return (((count - 1) * rate) / (2 * (last - first)) - 400) / 100;
}

/** The same, for a block that is one stretch of the tone: not part silence, and
 * not the end of one stretch and the start of another. */
function whole(x: Float32Array, rate: number): number {
  const half = x.length / 2;
  const a = second(x.subarray(0, half), rate);
  const b = second(x.subarray(half), rate);
  return Math.abs(a - b) < 0.1 ? second(x, rate) : NaN;
}

export async function spikeSound(): Promise<void> {
  const files = await invoke<string[]>("spike_files", { which: "SOUND" });
  if (!files.length) return spikeKinds();
  await wait(3000);

  const el = document.createElement("audio");
  el.crossOrigin = "anonymous";
  el.hidden = true;
  document.body.append(el);
  const graph = new AudioGraph(el);
  const { ctx } = graph;
  const tap = ctx.createScriptProcessor(1024, 1, 1);
  graph.analyser.connect(tap);
  tap.connect(ctx.destination);
  let blocks: Block[] = [];
  tap.onaudioprocess = (e) => {
    const x = e.inputBuffer.getChannelData(0);
    let sum = 0;
    for (const v of x) sum += v * v;
    const loud = Math.sqrt(sum / x.length);
    blocks.push({
      at: performance.now(),
      clock: el.currentTime,
      loud,
      heard: loud > 0.02 ? whole(x, ctx.sampleRate) : NaN,
    });
  };

  el.addEventListener("pause", () => graph.idle());
  let heardOf: string[] = [];
  let since = 0;
  for (const k of ["seeking", "seeked", "play", "playing", "waiting", "pause"]) {
    el.addEventListener(k, () => heardOf.push(`${k} ${n(performance.now() - since, 0)}`));
  }
  const play = async () => {
    await graph.resume();
    await el.play();
  };
  /**
   * What came out in the `ms` after `act`, in milliseconds since. `from` is
   * the second it should begin at.
   */
  async function hear(what: string, from: number, ms: number, act: () => Promise<unknown>) {
    blocks = [];
    const t0 = performance.now();
    since = t0;
    heardOf = [];
    let failed = "";
    await act().catch((e) => (failed = ` REFUSED ${String(e)}`));
    await wait(ms);
    const got = blocks;
    // The same stretch of the tone, block after block, as one run: when it
    // began, which second it was, and how far from the clock.
    const runs: { at: number; to: number; what: string; off: number; from: number }[] = [];
    for (const b of got) {
      const off = b.heard - b.clock;
      const what = b.loud < 0.02 ? "quiet" : Number.isNaN(b.heard) ? "mixed" : "tone";
      const last = runs.at(-1);
      if (last && last.what === what && (what !== "tone" || Math.abs(off - last.off) < 0.1)) last.to = b.at;
      else runs.push({ at: b.at, to: b.at, off, what, from: b.heard });
    }
    const told = runs.map((r) => {
      const long = `${n(r.at - t0, 0)}-${n(r.to - t0, 0)}`;
      return r.what === "tone" ? `${long} tone from ${n(r.from)} (${r.off < 0 ? "" : "+"}${n(r.off)})` : `${long} ${r.what}`;
    });
    await say(`${what}:${failed} wanted ${n(from)}, clock ends ${n(el.currentTime)}, context ${ctx.state}, ${heardOf.join(", ")} | ${told.slice(0, 12).join(" | ")}`);
  }
  const load = async (path: string, at?: number) => {
    el.src = (await mediaSrc(path)) + (at === undefined ? "" : `#t=${at}`);
  };

  await say(`context ${ctx.state} at ${ctx.sampleRate}, ${files.length} files, ${navigator.userAgent}`);
  for (const path of files) {
    const kind = path.split("/").pop()!.replace("tone.", "");
    await hear(`${kind} first play`, 0, 2500, async () => {
      await load(path);
      await play();
    });
    if (el.error) {
      await say(`${kind} will not play: ${el.error.code} ${el.error.message}`);
      continue;
    }
    el.pause();
    let at = el.currentTime;
    await wait(500);
    await hear(`${kind} on after half a second's pause`, at, 2000, play);
    el.pause();
    at = el.currentTime;
    await wait(4000); // past the graph's own idle, which lets the device go
    await hear(`${kind} on after four seconds' pause`, at, 2000, play);
    await hear(`${kind} sought ahead to 30`, 30, 2000, async () => {
      el.currentTime = 30;
    });
    await hear(`${kind} sought back to 10`, 10, 2000, async () => {
      el.currentTime = 10;
    });
    el.pause();
    el.currentTime = 0;
    await wait(400);
    await hear(`${kind} stopped and played`, 0, 2000, play);
    // The same three with the file loaded anew at the second wanted, so that
    // nothing the element held before can come out of it.
    el.pause();
    at = el.currentTime;
    await load(path, at);
    await wait(500);
    await hear(`${kind} on after a pause, loaded anew when paused`, at, 2000, play);
    await hear(`${kind} at 30, loaded anew`, 30, 2000, async () => {
      await load(path, 30);
      await play();
    });
    await hear(`${kind} at 10, loaded anew and then sought`, 10, 2000, async () => {
      const ready = new Promise((r) => el.addEventListener("loadedmetadata", r, { once: true }));
      await load(path);
      await ready;
      el.currentTime = 10;
      await play();
    });
    el.pause();
  }
  for (let k = 0; k < 12; k++) {
    const path = files[k % files.length];
    await hear(`change ${k + 1} to ${path.split("/").pop()}`, 0, 900, async () => {
      await load(path);
      await play();
    });
  }
  el.pause();
  await say("done");
}

/** What this web view plays: one file of each kind, through a graph. */
async function spikeKinds(): Promise<void> {
  const files = await invoke<string[]>("spike_files", { which: "KINDS" });
  if (!files.length) return;
  await wait(3000);
  const ctx = new AudioContext();
  await ctx.resume();
  for (const path of files) {
    const name = path.split("/").pop()!;
    const el = document.createElement(/(mp4|webm|mkv|mov|avi)$/.test(name) ? "video" : "audio");
    el.crossOrigin = "anonymous";
    el.style.cssText = "position:fixed;right:0;bottom:0;width:40px;height:24px";
    document.body.append(el);
    const tap = ctx.createAnalyser();
    ctx.createMediaElementSource(el).connect(tap).connect(ctx.destination);
    el.src = await mediaSrc(path);
    const how = await Promise.race([
      el.play().then(() => "plays", (e) => `refused, ${(e as Error).name}`),
      wait(6000).then(() => "nothing in 6 s"),
    ]);
    await wait(2000);
    const x = new Float32Array(tap.fftSize);
    tap.getFloatTimeDomainData(x);
    const loud = Math.sqrt(x.reduce((a, v) => a + v * v, 0) / x.length);
    const seen =
      el instanceof HTMLVideoElement
        ? `, picture ${el.videoWidth}x${el.videoHeight}, ${el.getVideoPlaybackQuality().totalVideoFrames} frames`
        : "";
    await say(
      `${name}: ${how}, error ${el.error ? `${el.error.code} ${el.error.message}` : "none"}, ` +
        `clock ${n(el.currentTime)} of ${n(el.duration)}, through the graph ${n(loud, 3)}${seen}`,
    );
    el.pause();
    el.remove();
  }
  await say("done");
}
