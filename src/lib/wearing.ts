// Putting a skin on (#107, D225): the check before one is worn, and what a
// window does when the skin it is told to wear cannot be. Out of the
// components so both can be run by a test, which has no window to look at.

import { invoke } from "@tauri-apps/api/core";
import type { PicturePlace } from "./madeskin";
import type { Skin } from "./skin";
import { type LoadedSkin, loadSkin } from "./skinsheet";
import { checkSkin, EYEWALL, eyewallFile, pickedSkin, readSkin, readyPicture } from "./skins";
import { isWearable, type ThemeName } from "./theme";

/**
 * Numbers what is asked for, so an answer can tell whether it is still the
 * newest one. A skin takes as long to load as its sheets do, so the first
 * asked for is not always the first back, and the last back is not always
 * the one the person wants.
 */
export function turns(): () => () => boolean {
  let last = 0;
  return () => {
    const mine = ++last;
    return () => mine === last;
  };
}

/** A refusal's reason, from whatever was thrown. Rust throws its as a string. */
export function reasonOf(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** A skin that could not be worn, why, and the one that is on instead. */
export type Refused = { id: string; reason: string; kept: string };

/** What a person is told of it. The same skin twice is one that is on and
 * could not be read again, for a screen of another scale or a new theme. */
export function sayRefused({ id, reason, kept }: Refused): string {
  if (id === kept) return `${id} could not be read again, so the windows keep it as it was: ${reason}`;
  return `${id} could not be worn, so the windows kept ${kept === "eyewall" ? "Eyewall" : kept}: ${reason}`;
}

const pick = turns();

/**
 * Wear a skin a person picked, made or imported. It is checked first, whole,
 * so one that cannot be worn throws its reason here and the windows never
 * hear of it.
 *
 * Returns the theme worn with it (D132) and where a made skin's picture sits,
 * or null when another skin was picked meanwhile and is the one to wear.
 */
export async function putOn(id: string): Promise<{ theme: string; at: PicturePlace | null } | null> {
  const latest = pick();
  // Before the check, so what is checked is what will be worn, and before the
  // windows are told, so none of them reads a sheet that is still being given
  // its room (D127).
  const { at } = await readyPicture(id);
  try {
    await checkSkin(id);
  } catch (e) {
    if (latest()) throw e;
    return null;
  }
  if (!latest()) return null;
  const theme = await invoke<string>("set_skin", { id });
  return latest() ? { theme, at } : null;
}

/**
 * Wear a theme, over the skin that is `on`, and answer with the skin that is
 * on with it. Some themes put a skin on or take one off (D132), and that is a
 * pick like any other: a skin still being looked at was asked for before it,
 * and does not go on over it.
 */
export async function putOnTheme(name: string, on: string): Promise<string> {
  const skin = await invoke<string>("set_theme", { name });
  if (skin !== on) pick();
  return skin;
}

/**
 * One classic window's skin: the function returned reads what is picked now
 * and wears it, and is called again on every change.
 *
 * A window that has a skin on keeps it until the next one is ready, and for
 * good when the next one is refused. Only at launch is there nothing to keep;
 * then it is Eyewall, which ships in the app, so a window is never bare.
 */
export function dresser(to: {
  /** Take a skin's colours: the ground, the words, the analyser's ramp. */
  paint(skin: Skin, theme: ThemeName): void;
  /** Draw it. */
  wear(skin: LoadedSkin): void;
  /** Say that it could not be worn. */
  refused(what: Refused): void;
}): () => Promise<void> {
  const turn = turns();
  let on: { id: string; skin: LoadedSkin } | null = null;
  const wear = (id: string, skin: LoadedSkin, theme: ThemeName) => {
    on = { id, skin };
    to.paint(skin.skin, theme);
    to.wear(skin);
  };

  return async () => {
    const latest = turn();
    const asked = invoke<string>("get_theme").catch(() => "eyewall");
    const id = await pickedSkin();
    const picked = await asked;
    const theme: ThemeName = isWearable(picked) ? picked : "eyewall";
    try {
      const { skin, resolve } = await readSkin(id);
      if (!latest()) return;
      // Nothing on yet, so the ground takes its colours while the sheets are
      // opened, rather than Eyewall's and then these.
      if (!on) to.paint(skin, theme);
      const loaded = await loadSkin(skin, resolve);
      if (latest()) wear(id, loaded, theme);
    } catch (e) {
      if (!latest()) return;
      console.error(`skin "${id}" could not be worn:`, e);
      to.refused({ id, reason: reasonOf(e), kept: on?.id ?? "eyewall" });
      if (on) {
        // The theme may be what changed, and the skin that is on wears it.
        to.paint(on.skin.skin, theme);
        return;
      }
      to.paint(EYEWALL, theme);
      const eyewall = await loadSkin(EYEWALL, eyewallFile);
      if (latest()) wear("eyewall", eyewall, theme);
    }
  };
}
