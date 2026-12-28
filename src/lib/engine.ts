// What this system's web view leaves to the pages that play (Rust's
// `platform::Engine`, D258). Rust says it once, at the first asking; until it
// has, and wherever it cannot, the engine is taken to do all of it, as
// WebView2 does.
import { invoke } from "@tauri-apps/api/core";

export type Engine = {
  /** The timers of a page nobody can see run about once a second. */
  slows_hidden: boolean;
  /** A pause loses the place, unless the file is loaded anew at it. */
  anew_on_pause: boolean;
  /** The same of a seek. */
  anew_on_seek: boolean;
  /** What was played and paused out of sight starts by itself once it is seen. */
  starts_when_shown: boolean;
  /** The media keys are the page's to pass on. */
  keys_to_page: boolean;
  /** A video it has no decoder for can open without an error. */
  blind_without_error: boolean;
};

export const WHOLE: Engine = {
  slows_hidden: false,
  anew_on_pause: false,
  anew_on_seek: false,
  starts_when_shown: false,
  keys_to_page: false,
  blind_without_error: false,
};

export function engineFacts(): Promise<Engine> {
  return invoke<Engine>("engine").catch(() => WHOLE);
}
