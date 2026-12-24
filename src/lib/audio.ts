// The audio graph (D5): one <audio> element feeding a Web Audio chain, so the
// analyser and the EQ come from AnalyserNode and BiquadFilterNode instead of
// hand-rolled DSP. It lives in the classic Main window, which owns playback;
// every other window is a remote.
//
//   <audio> -> source -> volume -> preamp -> lowshelf -> peaking x8
//           -> highshelf -> trim -> stream -> analyser -> destination
//
// The volume is a gain of the graph's own, not the element's `volume`
// (#267): WebKitGTK, the webview on Linux, does not apply an element's
// volume to what its MediaElementAudioSourceNode passes on, so there the
// slider did nothing (measured on 2.52: the same level at 1, 0.1 and 0).
// WebView2 applies it at the source, which is where this node sits, so on
// Windows the sound and the analysers are what they were. The element
// stays at 1.
//
// The order is the architecture doc's "Equalizer spec" (D21). The trim sits
// after the filters so it can pay for their boost; the analysers sit after
// the trim so the spectrum shows what the speakers get and the clip check
// sees the real ceiling. There are two of them on purpose: `analyser` smooths
// for the eye, and `stream` does not smooth at all, because smoothing is
// latency and the viz channel (control-api.md) is measured on it.
//
// Once createMediaElementSource has been called the element's sound reaches the
// speakers only through this graph, so it must be built before the first play.
import { BANDS, dbToGain, trimDb, type EqState } from "./eq";

/** Q for the eight peaking bands. Shelves ignore it. */
const PEAK_Q = 1.2;
/** Time constant for parameter ramps: no zipper noise under a dragged slider. */
const RAMP_S = 0.02;
/**
 * Grace between the element pausing and the graph letting go of the device
 * (#88). Long enough that a pause-and-resume inside it never stops and
 * restarts the context (a click), and that both analysers have decayed to
 * silence before they freeze, so the spectrum and the viz tap read zeros
 * rather than the last block that played.
 */
const IDLE_MS = 2000;

/** A volume as the slider means it: 0..1, and silence for anything not a number. */
export function clampVolume(v: number): number {
  return Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 0;
}

export class AudioGraph {
  readonly ctx: AudioContext;
  readonly analyser: AnalyserNode;
  /** The viz channel's unsmoothed tap; see the constructor. */
  readonly stream: AnalyserNode;
  private readonly source: MediaElementAudioSourceNode;
  private readonly volume: GainNode;
  private readonly preamp: GainNode;
  private readonly filters: BiquadFilterNode[];
  private readonly trim: GainNode;
  /** The pending idle suspend, if any (#88). */
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  /** A suspend in flight: `resume()` must queue behind it, not skip it. */
  private suspending = false;

  /** `volume` is the slider's 0..1, in place before the first sound. */
  constructor(el: HTMLMediaElement, volume = 1) {
    this.ctx = new AudioContext();
    this.source = this.ctx.createMediaElementSource(el);
    el.volume = 1;

    this.volume = this.ctx.createGain();
    this.volume.gain.value = clampVolume(volume);
    this.preamp = this.ctx.createGain();
    this.filters = BANDS.map((hz, i) => {
      const f = this.ctx.createBiquadFilter();
      f.type = i === 0 ? "lowshelf" : i === BANDS.length - 1 ? "highshelf" : "peaking";
      f.frequency.value = hz;
      f.Q.value = PEAK_Q;
      f.gain.value = 0;
      return f;
    });
    this.trim = this.ctx.createGain();

    this.analyser = this.ctx.createAnalyser();
    // 2048 gives 1024 bins, 21.5 Hz each at 44.1 kHz: enough that the lowest
    // bar (50-70 Hz) owns at least one bin of its own. Smoothing is the
    // analyser's own decay; the bar physics in spectrum.ts sit on top of it.
    this.analyser.fftSize = 2048;
    this.analyser.smoothingTimeConstant = 0.72;
    this.analyser.minDecibels = -85;
    this.analyser.maxDecibels = -15;

    // The viz channel's tap: same bins, same dB window, no smoothing. A rig
    // that wants the screen's decay applies it on its side; one that wants
    // the beat on time cannot undo it here.
    this.stream = this.ctx.createAnalyser();
    this.stream.fftSize = this.analyser.fftSize;
    this.stream.smoothingTimeConstant = 0;
    this.stream.minDecibels = this.analyser.minDecibels;
    this.stream.maxDecibels = this.analyser.maxDecibels;

    let node: AudioNode = this.source;
    for (const next of [
      this.volume,
      this.preamp,
      ...this.filters,
      this.trim,
      this.stream,
      this.analyser,
    ]) {
      node.connect(next);
      node = next;
    }
    node.connect(this.ctx.destination);

    // Emptied with its track removed, the element drops the `pause` it was
    // about to send, so Main never hears that it went quiet (#88). One
    // emptied to take the next track has a source by the time it says so.
    el.addEventListener("emptied", () => {
      if (!el.hasAttribute("src")) this.idle();
    });
  }

  /**
   * A context created without a user gesture starts suspended, and an idle
   * one was suspended on purpose (#88); the call back is the same. Cancels a
   * pending idle. While a suspend is still in flight the state still reads
   * "running", so that case resumes unconditionally: the two queue in order.
   */
  resume(): Promise<void> {
    this.cancelIdle();
    if (!this.suspending && this.ctx.state === "running") return Promise.resolve();
    return this.ctx.resume();
  }

  /**
   * Nothing is playing. After the grace, suspend the context so the app stops
   * streaming silence to the device (#88): a running context holds it open
   * for as long as the window lives, which is what an idle player looks like
   * to `powercfg /requests`. The next `resume()` cancels or undoes it.
   */
  idle(): void {
    this.cancelIdle();
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      if (this.ctx.state !== "running") return;
      this.suspending = true;
      this.ctx
        .suspend()
        .catch(() => {})
        .finally(() => (this.suspending = false));
    }, IDLE_MS);
  }

  private cancelIdle(): void {
    if (this.idleTimer !== null) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
  }

  /**
   * The slider's 0..1, ramped like the EQ so a drag does not zipper. Once an
   * idle has suspended the context (#88) its clock stands still: a ramp would
   * wait for the next play and begin it at the old loudness. Nothing is heard
   * then, so the gain is set at once.
   */
  setVolume(v: number): void {
    const { gain } = this.volume;
    if (this.ctx.state === "running" && !this.suspending) {
      gain.setTargetAtTime(clampVolume(v), this.ctx.currentTime, RAMP_S);
      return;
    }
    gain.cancelScheduledValues(0);
    gain.value = clampVolume(v);
  }

  /** Push an EQ state into the chain. Off means every stage at unity. */
  applyEq(s: EqState): void {
    const t = this.ctx.currentTime;
    const on = s.on;
    this.preamp.gain.setTargetAtTime(dbToGain(on ? s.preamp : 0), t, RAMP_S);
    this.filters.forEach((f, i) => f.gain.setTargetAtTime(on ? (s.bands[i] ?? 0) : 0, t, RAMP_S));
    this.trim.gain.setTargetAtTime(dbToGain(trimDb(s)), t, RAMP_S);
  }

  /**
   * Did the most recent block that reached the analyser go past the ceiling?
   * Web Audio carries floats, so a sample beyond ±1.0 is visible here and
   * will be clamped at the output: that is a clip, exactly.
   */
  clipping(buf: Float32Array<ArrayBuffer>): boolean {
    this.analyser.getFloatTimeDomainData(buf);
    for (let i = 0; i < buf.length; i++) {
      const v = buf[i];
      if (v > 1 || v < -1) return true;
    }
    return false;
  }
}
