// Cone's radar (#85, D135, #161), the half that needs no DOM: what the windows say
// about the loop's age, which frame is showing, and where each window sits
// in the one picture behind all three. Rust fetches and redraws the frames
// (`radar.rs`); the backdrop draws them (`RadarBackdrop.svelte`).
//
// The safety rule from theme.md is this module's whole reason to be pure and
// tested: cached weather must never look current. The age is always in the
// words, and past the staleness line, or when the last fetch failed, the
// words and the backdrop say so. Where the clock cannot vouch for an age,
// the words say that in its place, and the loop is not called live (D208).

import tokens from "../../design/tokens.json";
import type { Choice } from "./dropdown";
import type { WindowName } from "./skin";

export type RadarSite = { id: string; name: string; state: string; lat: number; lon: number; region: string };

/** The radars as a dropdown's lines, under their states, after a first line for `none`. */
export function siteChoices(sites: readonly RadarSite[], none: string): Choice[] {
  const states = [...new Set(sites.map((s) => s.state))].sort();
  return [
    { value: "", label: none },
    ...states.flatMap((state) =>
      sites.filter((s) => s.state === state).map((s) => ({ value: s.id, label: `${s.id} — ${s.name}`, group: state })),
    ),
  ];
}

/** What the loop is centred on: a radar picked, or a ZIP code typed (#161).
 * Exactly one of `site` and `zip` is set; `label` is what the windows say,
 * `KJAX` or `ZIP 32207`. */
export type RadarCentre = {
  label: string;
  site: string | null;
  zip: string | null;
  lat: number;
  lon: number;
  region: string;
  state: string | null;
};
export type RadarFrame = { time_ms: number; path: string };
export type RadarAlert = {
  event: string;
  severity: string;
  headline: string | null;
  sent: string | null;
  expires: string | null;
};
export type RadarStatus = {
  centre: RadarCentre | null;
  frames: RadarFrame[];
  last_attempt_ms: number | null;
  last_ok_ms: number | null;
  last_error: string | null;
  alerts: RadarAlert[];
  alerts_ms: number | null;
  frame_size: [number, number];
  site_y: number;
};

/** How old the newest frame may be before it is stale: the tokens'. */
export const STALE_MS = tokens.themes.cone.radar.staleAfterSeconds * 1000;

/** How far ahead of this machine's clock a time may be and still be taken at
 * its word. A window reads the clock every twenty seconds and a clock is set
 * right by a little now and then, so a little is nothing; past it the clock
 * is behind, or has been put back, and an age read off it would be too young. */
export const CLOCK_SLACK_MS = 5 * 60000;

/** What stands where the age would, when the age cannot be told (D208). */
export const AGE_UNKNOWN = "age unknown";

/** `live` is fresh and refreshing; `stale` is past the line, or of an age
 * the clock cannot vouch for; `offline` is the last fetch failing, whatever
 * the age; `none` is nothing to show. */
export type RadarState = "live" | "stale" | "offline" | "none";

export type Readout = {
  state: RadarState;
  /** The line for a title bar: `RADAR · KJAX · 14:32 EDT · 4h 12m old · OFFLINE`,
   * or `RADAR · ZIP 32207 · …` when it is centred on a ZIP code. */
  text: string;
  /** For the windowshade strip: `4h 12m OLD`. */
  short: string;
  /** Whether it must not look current: drawn grey, said in the warning colour. */
  warn: boolean;
};

/** "2m old", "4h 12m old", "just now". */
export function age(ms: number): string {
  const m = Math.max(0, Math.floor(ms / 60000));
  if (m < 1) return "just now";
  if (m < 60) return `${m}m old`;
  const h = Math.floor(m / 60);
  return `${h}h ${m % 60}m old`;
}

/** "14:32 EDT" in the machine's own zone. */
export function clock(ms: number, timeZone?: string): string {
  return new Date(ms).toLocaleTimeString("en-US", {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
    timeZoneName: "short",
    timeZone,
  });
}

/** What a window says about the radar at `now`. */
export function readout(status: RadarStatus | null, now: number, timeZone?: string): Readout {
  if (!status?.centre) {
    return { state: "none", text: "RADAR · PICK YOUR RADAR IN SETTINGS", short: "NO RADAR", warn: false };
  }
  const id = status.centre.label;
  // The last fetch failed if it left an error, which every success clears
  // (`radar.rs`). Never by which of two stamps is the later: a clock put
  // back since the last success reverses them, and OFFLINE went unsaid.
  const failed = !!status.last_error;
  const newest = status.frames.length ? status.frames[status.frames.length - 1].time_ms : null;
  if (newest === null) {
    const why = failed ? "OFFLINE" : status.last_attempt_ms ? "NO RAIN DATA YET" : "FETCHING";
    return { state: failed ? "offline" : "none", text: `RADAR · ${id} · NO DATA · ${why}`, short: "NO DATA", warn: failed };
  }
  // The invariant: an age is said, and a loop is LIVE, only when the clock
  // can vouch for it (D208). Every time here was in the past when it was
  // written down, the frame's by the service and the fetches' by this
  // machine. So one that is ahead of the clock means the clock is behind
  // the loop or has gone backwards, and the age read off it, "just now",
  // would be the youngest there is for a loop that may be days old.
  const ahead = [newest, status.last_ok_ms, status.last_attempt_ms].some((t) => t != null && t - now > CLOCK_SLACK_MS);
  const old = now - newest;
  const stale = ahead || old > STALE_MS;
  const state: RadarState = failed ? "offline" : stale ? "stale" : "live";
  const label = failed ? "OFFLINE" : stale ? "STALE" : "LIVE";
  const a = ahead ? AGE_UNKNOWN : age(old);
  return {
    state,
    text: `RADAR · ${id} · ${clock(newest, timeZone)} · ${a} · ${label}`,
    short: ahead ? "AGE ?" : a === "just now" ? "NOW" : a.replace(" old", "").replace(" ", "").toUpperCase() + " OLD",
    warn: state !== "live",
  };
}

/** Milliseconds each frame of the loop shows, and how many of those the
 * newest holds before the loop starts again. A slow loop, no flashing: at two
 * frames a second nothing here is near the 3 Hz line (purricane.md). */
export const FRAME_MS = 500;
export const HOLD_STEPS = 6;

/** Which frame the loop shows at `now`, the same in every window, since it
 * comes from the clock. Still (reduced motion, or one frame) is the newest. */
export function frameAt(now: number, count: number, still: boolean): number {
  if (count <= 0) return -1;
  if (still || count === 1) return count - 1;
  const i = Math.floor(now / FRAME_MS) % (count + HOLD_STEPS);
  return Math.min(i, count - 1);
}

/** Where a window sits in the picture, in logical pixels from its top: the
 * three stacked in their classic order, like a made skin's picture (D127). */
export function stackTop(window: WindowName): number {
  return window === "main" ? 0 : window === "equalizer" ? 116 : 232;
}

/** An alert's issue time, "issued 14:05 EDT", or "" when the service gave none. */
export function issued(alert: RadarAlert, timeZone?: string): string {
  const t = alert.sent ? Date.parse(alert.sent) : NaN;
  return Number.isFinite(t) ? `issued ${clock(t, timeZone)}` : "";
}

/** Whether the alerts are too old to be read as current, or were fetched at
 * a time ahead of the clock, where how old they are cannot be told. */
export function alertsStale(status: RadarStatus | null, now: number): boolean {
  const at = status?.alerts_ms;
  return !at || now - at > STALE_MS || at - now > CLOCK_SLACK_MS;
}
