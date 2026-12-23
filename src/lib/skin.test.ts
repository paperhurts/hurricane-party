/// <reference types="node" />
// The reference is for this file alone: the app's tsconfig has no node
// types, and the test reads the shipped PNGs' headers straight off disk.
import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { describe, expect, it } from "vitest";
import tokens from "../../design/tokens.json";
import eyewall from "../../skins/eyewall/manifest.json";
import purricane from "../../skins/purricane/manifest.json";
import { legible } from "./palette";
import {
  checkSheetBounds,
  elementsOf,
  glyphRoom,
  MAX_ENTRIES,
  MAX_SHEET_SIDE,
  MAX_WORDS,
  parseSkin,
  placeRect,
  type Rect,
  sayProblems,
  sheetFor,
  SkinError,
  sprites,
  TOKENS,
  WINDOWS,
} from "./skin";

const SKIN_DIR = new URL("../../skins/eyewall/", import.meta.url);

/** Width and height from a PNG's IHDR chunk. Enough to check bounds without
 * decoding, which is the one thing a test runner without a browser can do. */
function pngSize(file: string, dir = SKIN_DIR): { w: number; h: number } {
  const b = readFileSync(new URL(file, dir));
  if (b.toString("latin1", 1, 4) !== "PNG") throw new Error(`${file} is not a PNG`);
  return { w: b.readUInt32BE(16), h: b.readUInt32BE(20) };
}

/**
 * Every pixel's alpha from one of the shipped sheets. A minimal PNG reader,
 * test-only: the sheets are what tools/chrome-sheet.ps1 writes, 8-bit RGBA
 * and not interlaced, and anything else is refused rather than misread. The
 * art is generated, so its pixels are the thing worth checking; a sheet can
 * be the right size and still carry the wrong glow (#117).
 */
function alphaOf(file: string): (x: number, y: number) => number {
  const b = readFileSync(new URL(file, SKIN_DIR));
  const idat: Buffer[] = [];
  let w = 0;
  let h = 0;
  for (let p = 8; p < b.length; ) {
    const len = b.readUInt32BE(p);
    const type = b.toString("latin1", p + 4, p + 8);
    const data = b.subarray(p + 8, p + 8 + len);
    if (type === "IHDR") {
      w = data.readUInt32BE(0);
      h = data.readUInt32BE(4);
      if (data[8] !== 8 || data[9] !== 6 || data[12] !== 0) throw new Error(`${file}: not 8-bit RGBA, non-interlaced`);
    } else if (type === "IDAT") idat.push(data);
    else if (type === "IEND") break;
    p += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * 4;
  const px = Buffer.alloc(h * stride);
  for (let y = 0; y < h; y++) {
    const filter = raw[y * (stride + 1)];
    const line = y * (stride + 1) + 1;
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? px[y * stride + x - 4] : 0;
      const up = y > 0 ? px[(y - 1) * stride + x] : 0;
      const ul = x >= 4 && y > 0 ? px[(y - 1) * stride + x - 4] : 0;
      let v = raw[line + x];
      if (filter === 1) v += a;
      else if (filter === 2) v += up;
      else if (filter === 3) v += (a + up) >> 1;
      else if (filter === 4) {
        const pa = Math.abs(up - ul);
        const pb = Math.abs(a - ul);
        const pc = Math.abs(a + up - 2 * ul);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? up : ul;
      }
      px[y * stride + x] = v & 0xff;
    }
  }
  return (x, y) => px[(y * w + x) * 4 + 3];
}

/** A structurally clone of the shipped manifest to break in one place. */
function broken(mutate: (m: any) => void): unknown {
  const m = JSON.parse(JSON.stringify(eyewall));
  mutate(m);
  return m;
}

describe("the Eyewall manifest", () => {
  it("parses with no errors and no warnings", () => {
    const { skin, warnings } = parseSkin(eyewall);
    expect(warnings).toEqual([]);
    expect(skin.name).toBe("Eyewall");
    expect(skin.art).toBe("mask");
    expect(skin.glow).toBe("renderer");
    expect(skin.authoredScale).toBe(1);
  });

  it("carries the six tokens and the ramp from design/tokens.json, unchanged", () => {
    const { skin } = parseSkin(eyewall);
    const eye = tokens.themes.eyewall;
    for (const t of TOKENS) expect(skin.palette[t]).toBe((eye.colors as Record<string, string>)[t]);
    expect(skin.viscolor).toEqual(eye.visualizer.palette);
    expect(skin.visualizer.component).toBe(eye.visualizer.component);
  });

  // The six used to be named after Eyewall's materials (D108). A manifest
  // someone wrote back then still wears, keys and tints both, so nobody has to
  // rewrite a skin they made to keep it.
  it("still reads a manifest written in the old names (D108)", () => {
    const was: Record<string, string> = {
      ground: "void",
      surface: "well",
      text: "filament",
      accent: "arc",
      alert: "strike",
      warn: "ember",
    };
    const { skin, warnings } = parseSkin(
      broken((m) => {
        m.palette = Object.fromEntries(Object.entries(m.palette).map(([k, v]) => [was[k], v]));
        m.windows.main.elements.titlebar.sprite.tint = "filament";
        m.seam.color = "arc";
      }),
    );
    expect(warnings).toEqual([]);
    expect(skin.palette.text).toBe((tokens.themes.eyewall.colors as Record<string, string>).text);
    expect(skin.seam.color).toBe("accent");
    const titlebar = elementsOf(skin, "main", false).elements.find((e) => e.name === "titlebar");
    expect((titlebar as { sprite: { tint: string } }).sprite.tint).toBe("text");
  });

  it("describes all three windows with a shade strip each", () => {
    const { skin } = parseSkin(eyewall);
    for (const w of WINDOWS) {
      expect(skin.windows[w].size).toEqual([275, 116]);
      expect(skin.windows[w].shade.size).toEqual([275, 14]);
      expect(elementsOf(skin, w, false).elements.some((e) => e.name === "titlebar")).toBe(true);
      expect(elementsOf(skin, w, true).elements.some((e) => e.name === "titlebar")).toBe(true);
    }
    expect(skin.windows.playlist.resizable).toBe(true);
    expect(skin.windows.playlist.resizeStep).toEqual([25, 29]);
    expect(skin.windows.main.resizable).toBe(false);
  });

  it("puts shade on every title bar (#8); minimise, 2x and close are Main's (D63, D86, D96)", () => {
    const { skin } = parseSkin(eyewall);
    for (const w of WINDOWS) {
      for (const shaded of [false, true]) {
        const els = elementsOf(skin, w, shaded).elements;
        const names = els.map((e) => e.name);
        // Shade is per window: collapse the EQ and keep the playlist open.
        expect(names).toContain("shade");
        // 2x is one app-wide setting, so it has one home (D96).
        expect(names.includes("zoom")).toBe(w === "main");
        // A satellite refuses to close (D63), so it is offered no way to.
        expect(names.includes("minimize")).toBe(w === "main");
        expect(names.includes("close")).toBe(w === "main");
        // The rightmost title-bar button sits flush at the same edge on all
        // three, so the buttons line up down a bonded stack.
        const right = Math.max(...els.filter((e) => e.type === "button" || e.type === "toggle")
          .filter((e) => e.rect[1] < 14).map((e) => e.rect[0] + e.rect[2]));
        expect(right).toBe(271);
      }
    }
  });

  it("draws Main's interior: clock, tags, visualizer, strip, seek, transport, volume", () => {
    const { skin } = parseSkin(eyewall);
    const els = elementsOf(skin, "main", false).elements;
    const by = (n: string) => els.find((e) => e.name === n);

    // Every rectangle here was measured off the CSS chrome that shipped
    // (D90), so the window looks the same drawn from sprites.
    expect(by("clock")).toMatchObject({ type: "text", rect: [4, 31, 56, 17], bind: "elapsed", glow: true });
    expect(by("vis")).toMatchObject({ type: "visualizer", rect: [65, 18, 206, 41] });
    expect(by("trackTitle")).toMatchObject({ type: "text", bind: "trackTitle", overflow: "scroll" });
    expect(by("seek")).toMatchObject({ type: "slider", bind: "position", orientation: "horizontal" });
    expect(by("volume")).toMatchObject({ type: "slider", bind: "volume" });

    // The five transport controls, in the order a hand reaches for them.
    for (const [name, action] of [
      ["prev", "prev"],
      ["play", "play"],
      ["pause", "pause"],
      ["stop", "stop"],
      ["next", "next"],
    ] as const) {
      expect(by(name)).toMatchObject({ action });
    }
    // The three that latch read the transport rather than their own click.
    for (const [name, when] of [
      ["play", "playing"],
      ["pause", "paused"],
      ["stop", "stopped"],
    ] as const) {
      expect(by(name)).toMatchObject({ type: "toggle", bind: "playState", when });
    }
    // The tags light on the same state, and STOP lights a different colour.
    expect(by("tagPlay")).toMatchObject({ value: "PLAY", lit: { bind: "playState", when: "playing", tint: "accent" } });
    expect(by("tagStop")).toMatchObject({ lit: { when: "stopped", tint: "alert" } });
    // A literal with a hole in it, so "VOL" and the number are one element.
    expect(by("volLabel")).toMatchObject({ value: "VOL {}", bind: "volumePercent" });
  });

  it("keeps the latched glow on the transport and off the title bar's toggles (#117)", () => {
    // The pixel just inside the ring, top left: no glyph ever reaches it, so
    // it is transparent unless something filled the box.
    const { skin } = parseSkin(eyewall);
    const inside = (alpha: (x: number, y: number) => number, rect: Rect, k: number) =>
      alpha((rect[0] + 1) * k, (rect[1] + 1) * k);
    for (const [file, k] of [
      ["chrome.png", 1],
      ["chrome@2x.png", 2],
    ] as const) {
      const alpha = alphaOf(file);
      let titleToggles = 0;
      for (const w of WINDOWS) {
        for (const shaded of [false, true]) {
          for (const e of elementsOf(skin, w, shaded).elements) {
            if (e.type !== "toggle") continue;
            if (e.action === "shade" || e.action === "zoom") {
              // A title-bar toggle's "on" is its other glyph (1x, the up
              // arrow), drawn as plainly as its "off".
              titleToggles++;
              expect(inside(alpha, e.sprite.rect, k), `${w} ${e.name} off at ${k}x`).toBe(0);
              expect(inside(alpha, e.on.sprite.rect, k), `${w} ${e.name} on at ${k}x`).toBe(0);
            } else if (e.bind === "playState") {
              // The control that proves the check can see a glow at all:
              // a transport button latched on is filled.
              expect(inside(alpha, e.on.sprite.rect, k), `${e.name} lit at ${k}x`).toBeGreaterThan(0);
              expect(inside(alpha, e.sprite.rect, k), `${e.name} unlit at ${k}x`).toBe(0);
            }
          }
        }
      }
      expect(titleToggles).toBeGreaterThan(0);
    }
  });

  it("draws the EQ's interior: eleven centred vertical sliders, their scale, the switch, the lamp (D98)", () => {
    const { skin } = parseSkin(eyewall);
    const els = elementsOf(skin, "equalizer", false).elements;
    const by = (n: string) => els.find((e) => e.name === n);
    const sliders = els.filter((e) => e.type === "slider");
    expect(sliders.map((s) => s.type === "slider" && s.bind)).toEqual([
      "eqPre",
      ...Array.from({ length: 10 }, (_, i) => `eqBand${i + 1}`),
    ]);
    for (const s of sliders) {
      if (s.type !== "slider") continue;
      // Centred on 0 dB, so the fill runs from the line, the wheel nudges
      // and a double press returns there.
      expect(s).toMatchObject({ orientation: "vertical", origin: 0.5 });
      // Past 8 dB either way the thumb turns strike; while the EQ is off
      // the whole slider dims, and the dim wins.
      expect(s.hot).toEqual({ beyond: 0.34, tint: "alert" });
      // Past 8 dB, not at it: a band at exactly 8 (two presets have one)
      // stays arc, as the CSS thumb did with `Math.abs(db) > 8`.
      expect(8 / 24).toBeLessThan(s.hot!.beyond);
      expect(8.5 / 24).toBeGreaterThan(s.hot!.beyond);
      // An odd height too, so 0 dB lands on a pixel's middle, where the tick is.
      expect(s.rect[3] % 2).toBe(1);
      expect(s.lit).toMatchObject({ bind: "eqOn", when: "off", tint: "text" });
      // An odd width, so a 9-pixel thumb sits on whole pixels at 1x.
      expect(s.rect[2] % 2).toBe(1);
    }
    // The scale under them, centred, "1k" left in lower case.
    expect(by("eqBand5Label")).toMatchObject({ type: "text", value: "1k", align: "center" });
    expect(by("eqPreLabel")).toMatchObject({ value: "PRE", opacity: 0.65 });
    // The switch clicks and lights; the lamp only lights.
    expect(by("eqOnButton")).toMatchObject({ type: "toggle", action: "eqOn", bind: "eqOn", when: "on" });
    expect(by("eqClipLamp")).toMatchObject({ type: "toggle", action: null, bind: "eqClip", when: "on" });
    expect(by("eqPresetButton")).toMatchObject({ action: "eqPresets", bind: "eqMenu", when: "open" });
    // The curve is the window's to draw, in the box the skin gives it.
    expect(by("eqCurveWell")).toMatchObject({ type: "image", rect: [4, 42, 60, 55] });
  });

  // The rail is drawn at full alpha and quieted here, where a skin can change
  // it (D126); a slider with no track opacity draws its track at full strength.
  it("carries the EQ rail's strength as the track's opacity", () => {
    const { skin } = parseSkin(eyewall);
    const eq = skin.windows.equalizer.full.elements;
    const sliders = eq.filter((e) => e.type === "slider");
    expect(sliders).toHaveLength(11);
    for (const s of sliders) expect(s).toMatchObject({ trackOpacity: 0.22 });
    const seek = skin.windows.main.full.elements.find((e) => e.name === "seek");
    expect(seek).toMatchObject({ trackOpacity: 1 });
    const bad = JSON.parse(JSON.stringify(eyewall));
    bad.windows.equalizer.elements.eqPre.track.opacity = 1.5;
    expect(() => parseSkin(bad)).toThrow(/eqPre\.track\.opacity/);
  });

  it("draws the playlist's interior: the rows, seven buttons, the count and the link field (D99, D124)", () => {
    const { skin } = parseSkin(eyewall);
    const els = elementsOf(skin, "playlist", false).elements;
    const by = (n: string) => els.find((e) => e.name === n);
    // The rows in their well, under their edge, and all three grow with the
    // window (D30).
    for (const name of ["listWell", "list", "listFrame"]) {
      expect(by(name), name).toMatchObject({ rect: [4, 17, 267, 80], stretch: "xy" });
    }
    const names = els.map((e) => e.name);
    expect(names.indexOf("listWell")).toBeLessThan(names.indexOf("list"));
    // The edge over the rows, so a selected row never covers it.
    expect(names.indexOf("list")).toBeLessThan(names.indexOf("listFrame"));
    expect(by("list")).toMatchObject({
      type: "list",
      rowHeight: 10,
      font: "row",
      tint: "text",
      opacity: 0.72,
      current: "alert",
      selected: "accent",
    });
    // Seven buttons on the bottom edge, one box between them, each with its
    // words, side by side 23 px apart.
    const buttons = [
      "addButton",
      "urlButton",
      "removeButton",
      "libraryButton",
      "selectButton",
      "shuffleButton",
      "repeatButton",
    ];
    expect(buttons.map((n) => by(n)?.rect[0])).toEqual([4, 27, 50, 73, 96, 119, 142]);
    const box = by("addButton");
    for (const name of buttons) {
      const b = by(name);
      // A case-none face, so REP's "1x" reads 1x, as Main's 2x toggle does.
      expect(b, name).toMatchObject({ anchor: "bottom", label: { font: "label", hover: expect.any(String) } });
      if ((b?.type === "button" || b?.type === "toggle") && (box?.type === "button" || box?.type === "toggle")) {
        expect(b.sprite.rect, name).toEqual(box.sprite.rect);
        expect(b.rect[3], name).toBe(13);
        // The faint well the CSS bar had behind each button, under it (D90).
        const well = by(name.replace("Button", "Well"));
        expect(well, name).toMatchObject({ type: "image", rect: b.rect, anchor: "bottom", opacity: 0.3 });
        expect(names.indexOf(name.replace("Button", "Well"))).toBeLessThan(names.indexOf(name));
      }
    }
    expect(skin.fonts.label).toMatchObject({ type: "system", case: "none" });
    expect(by("addButton")).toMatchObject({ type: "button", action: "add", label: { value: "ADD" } });
    expect(by("urlButton")).toMatchObject({ action: "addUrl", label: { value: "URL" } });
    // REM waits for a selection, and warns in strike rather than arc.
    expect(by("removeButton")).toMatchObject({
      action: "remove",
      disabled: { bind: "plCanRemove", when: "no" },
      label: { hover: "alert" },
    });
    expect(by("libraryButton")).toMatchObject({ action: "library" });
    // SEL loads the list selected in the library, beside the button that opens it.
    expect(by("selectButton")).toMatchObject({ type: "button", action: "loadSelected", label: { value: "SEL" } });
    // The play order's switches light from what the library says (#115).
    expect(by("shuffleButton")).toMatchObject({ type: "toggle", action: "shuffle", bind: "shuffle", when: "on" });
    expect(by("repeatButton")).toMatchObject({
      type: "toggle",
      action: "repeat",
      bind: "repeatOn",
      when: "on",
      label: { bind: "repeatLabel", value: null, on: "accent" },
    });
    // The count takes the rest of the bar and follows the right edge; the
    // link field lies over the whole bar, last, so it is on top while open.
    expect(by("listStatus")).toMatchObject({ type: "slot", anchor: "bottom", stretch: "x" });
    expect(by("urlField")).toMatchObject({ type: "slot", rect: [4, 100, 267, 13], anchor: "bottom", stretch: "x" });
    expect(names.at(-1)).toBe("urlField");
    const status = by("listStatus")!;
    expect(status.rect[0] + status.rect[2]).toBe(271);
    // And starts after the last button, so the count never sits under REP.
    const rep = by("repeatButton")!;
    expect(status.rect[0]).toBeGreaterThanOrEqual(rep.rect[0] + rep.rect[2]);
  });

  it("lights a playlist switch with a fill and leaves the unlit box empty", () => {
    const { skin } = parseSkin(eyewall);
    const rnd = elementsOf(skin, "playlist", false).elements.find((e) => e.name === "shuffleButton");
    if (rnd?.type !== "toggle") throw new Error("shuffleButton is not a toggle");
    for (const [file, k] of [
      ["chrome.png", 1],
      ["chrome@2x.png", 2],
    ] as const) {
      const alpha = alphaOf(file);
      const inside = (r: Rect) => alpha((r[0] + 1) * k, (r[1] + 1) * k);
      const edge = (r: Rect) => alpha(r[0] * k, r[1] * k);
      expect(inside(rnd.sprite.rect), `off at ${k}x`).toBe(0);
      expect(inside(rnd.on.sprite.rect), `on at ${k}x`).toBeGreaterThan(0);
      // A quiet ring at rest, a full one lit, like the EQ's switch.
      expect(edge(rnd.sprite.rect)).toBeLessThan(edge(rnd.on.sprite.rect));
    }
  });

  it("reuses one ring and one solid at the strengths each box wants (D93)", () => {
    const { skin } = parseSkin(eyewall);
    const els = elementsOf(skin, "main", false).elements;
    const frame = els.find((e) => e.name === "frame");
    const strip = els.find((e) => e.name === "stripFrame");
    expect(frame).toMatchObject({ type: "nineslice", fill: true, opacity: 0.3 });
    expect(strip).toMatchObject({ type: "nineslice", fill: false, rect: [4, 63, 267, 17], opacity: 0.14 });
    // The same eight-by-eight sprite, drawn at two strengths.
    expect(frame?.type === "nineslice" && frame.sprite.rect).toEqual(
      strip?.type === "nineslice" && strip.sprite.rect,
    );
    for (const name of ["stripWell", "seekWell", "volWell"]) {
      expect(els.find((e) => e.name === name)).toMatchObject({ type: "image", sprite: { tint: "surface" } });
    }
  });

  it("ships a sheet at 1x and 2x, and every sprite lies inside both", () => {
    const { skin } = parseSkin(eyewall);
    const sizes: Record<string, { w: number; h: number }> = {};
    for (const per of Object.values(skin.sheets)) {
      for (const file of Object.values(per)) sizes[file] = pngSize(file);
    }
    expect(Object.keys(sizes).length).toBe(2);
    const one = sheetFor(skin, "chrome", 1);
    const two = sheetFor(skin, "chrome", 2);
    expect(one.scale).toBe(1);
    expect(two.scale).toBe(2);
    expect(sizes[two.file].w).toBe(sizes[one.file].w * 2);
    expect(sizes[two.file].h).toBe(sizes[one.file].h * 2);
    expect(checkSheetBounds(skin, sizes)).toEqual([]);
    expect(sprites(skin).length).toBeGreaterThan(20);
  });
});

// The skin that ships with Purricane (D132): the designer's layout in the
// designer's colours, drawn by tools/purricane-sheet.ps1.
describe("the Purricane manifest", () => {
  const PURRICANE_DIR = new URL("../../skins/purricane/", import.meta.url);

  it("parses clean, paints its own colours and draws the kaleidoscope", () => {
    const { skin, warnings } = parseSkin(purricane);
    expect(warnings).toEqual([]);
    expect(skin.art).toBe("final");
    expect(skin.colors).toBe("own");
    expect(skin.visualizer.component).toBe("kaleidoscope");
    const vis = elementsOf(skin, "main", false).elements.find((e) => e.name === "vis");
    expect(vis).toMatchObject({ type: "visualizer", shape: "round", rect: [5, 23, 34, 34] });
  });

  it("takes its colours from design/tokens.json", () => {
    const { skin } = parseSkin(purricane);
    const t = tokens.themes.purricane;
    // The window, the wells and the ink are the theme's; the words are the
    // designer's plum, the playing row the designer's rose, and a warning the butter
    // the theme wears.
    expect(skin.palette.ground).toBe(t.colors.ground);
    expect(skin.palette.surface).toBe(t.colors.surface);
    expect(skin.palette.text).toBe(t.colors.text);
    expect(skin.palette.accent).toBe(t.art.plum);
    expect(skin.palette.alert).toBe(t.art.rose);
    expect(skin.palette.warn).toBe(legible(t.colors).warn);
    expect(skin.viscolor).toEqual(t.visualizer.palette);
  });

  it("has the kaleidoscope's pills on Main", () => {
    const { skin } = parseSkin(purricane);
    const els = elementsOf(skin, "main", false).elements;
    expect(els.find((e) => e.name === "calm")).toMatchObject({ type: "toggle", action: "calm", bind: "calm", when: "on" });
    expect(els.find((e) => e.name === "segments6")).toMatchObject({ action: "segments6", bind: "segments", when: "6" });
    expect(els.find((e) => e.name === "segments8")).toMatchObject({ action: "segments8", bind: "segments", when: "8" });
  });

  it("ships a sheet at 1x and 2x, and every sprite lies inside both", () => {
    const { skin } = parseSkin(purricane);
    const sizes: Record<string, { w: number; h: number }> = {};
    for (const per of Object.values(skin.sheets)) {
      for (const file of Object.values(per)) sizes[file] = pngSize(file, PURRICANE_DIR);
    }
    const one = sizes[sheetFor(skin, "chrome", 1).file];
    const two = sizes[sheetFor(skin, "chrome", 2).file];
    expect(two.w).toBe(one.w * 2);
    expect(two.h).toBe(one.h * 2);
    expect(checkSheetBounds(skin, sizes)).toEqual([]);
  });
});

describe("parseSkin refuses rather than half-loads", () => {
  const refuse = (mutate: (m: any) => void, message: RegExp) => {
    expect(() => parseSkin(broken(mutate))).toThrow(SkinError);
    expect(() => parseSkin(broken(mutate))).toThrow(message);
  };

  it("the wrong format", () => refuse((m) => (m.format = "hp-skin/9"), /format/));
  it("a missing window", () => refuse((m) => delete m.windows.equalizer, /windows\.equalizer/));
  it("a missing shade strip", () => refuse((m) => delete m.windows.main.shade, /shade.*required/));
  it("a shade strip of the wrong size", () =>
    refuse((m) => (m.windows.main.shade.size = [275, 20]), /shade\.size/));
  it("a window of the wrong size", () => refuse((m) => (m.windows.eq = m.windows.main.size = [300, 116]), /size/));
  it("an undeclared resizable", () => refuse((m) => delete m.windows.playlist.resizable, /resizable/));
  it("the wrong playlist step (D30)", () => refuse((m) => (m.windows.playlist.resizeStep = [10, 10]), /D30/));
  it("an unknown action", () => refuse((m) => (m.windows.main.elements.shade.action = "explode"), /action/));
  it("a sprite naming no sheet", () =>
    refuse((m) => (m.windows.main.elements.shade.sprite.sheet = "nope"), /names no sheet/));
  it("a rect with three numbers", () =>
    refuse((m) => (m.windows.main.elements.shade.sprite.rect = [0, 0, 13]), /rect/));
  it("a rect with a zero size", () =>
    refuse((m) => (m.windows.main.elements.shade.sprite.rect = [0, 0, 0, 9]), /rect\[2\]/));
  it("a text naming no font", () => refuse((m) => (m.windows.main.elements.title.font = "serif"), /names no font/));
  it("a missing token", () => refuse((m) => delete m.palette.warn, /palette\.warn/));
  it("a colour that is not a hex", () => refuse((m) => (m.palette.accent = "cyan"), /RRGGBB/));
  it("a ramp of the wrong length", () => refuse((m) => m.viscolor.pop(), /24/));
  it("a title bar that is not the drag handle", () =>
    refuse((m) => delete m.windows.main.elements.titlebar.role, /titlebar.*drag/));
  it("a tint outside the six", () =>
    refuse((m) => (m.windows.main.elements.titlebar.sprite.tint = "cyan"), /tint/));
  it("a toggle that neither clicks nor watches a binding", () =>
    refuse((m) => {
      delete m.windows.main.elements.play.action;
      delete m.windows.main.elements.play.bind;
    }, /action.*indicator|indicator/));
  it("a text with nothing to say", () =>
    refuse((m) => {
      delete m.windows.main.elements.tagPlay.value;
      delete m.windows.main.elements.tagPlay.bind;
    }, /bind.*value|value/));
  it("a slider with no track, fill or thumb", () =>
    refuse((m) => {
      delete m.windows.main.elements.seek.fill;
      delete m.windows.main.elements.seek.thumb;
    }, /track.*fill.*thumb/));
  it("a slider with no binding", () =>
    refuse((m) => delete m.windows.main.elements.seek.bind, /bind.*required/));
  it("an opacity outside 0..1", () =>
    refuse((m) => (m.windows.main.elements.frame.opacity = 1.5), /between 0 and 1/));
  it("a lit block with no binding", () =>
    refuse((m) => delete m.windows.main.elements.tagPlay.lit.bind, /lit\.bind/));
  it("a slider origin outside 0..1", () =>
    refuse((m) => (m.windows.equalizer.elements.eqBand3.origin = 1.5), /origin.*between 0 and 1/));
  it("a hot zone on a slider with no centre to measure it from", () =>
    refuse((m) => delete m.windows.equalizer.elements.eqBand3.origin, /hot.*origin/));
  it("a text alignment the renderer does not know", () =>
    refuse((m) => (m.windows.equalizer.elements.eqPreLabel.align = "justify"), /align/));
  it("a list naming no font", () => refuse((m) => (m.windows.playlist.elements.list.font = "serif"), /names no font/));
  it("a list with no font at all", () =>
    refuse((m) => delete m.windows.playlist.elements.list.font, /list\.font/));
  it("a button label with nothing to say", () =>
    refuse((m) => delete m.windows.playlist.elements.addButton.label.value, /label.*bind.*value/));
  it("a button label naming no font", () =>
    refuse((m) => (m.windows.playlist.elements.addButton.label.font = "serif"), /label\.font.*names no font/));
  it("a disabled block with no binding", () =>
    refuse((m) => delete m.windows.playlist.elements.removeButton.disabled.bind, /disabled\.bind/));
  it("a disabled block with no value to compare", () =>
    refuse((m) => delete m.windows.playlist.elements.removeButton.disabled.when, /disabled/));
  // The names the windows fill are part of the format (D99): renamed, the
  // skin would load with nowhere to put the rows, the curve or the analyser.
  it("a playlist whose rows were renamed", () =>
    refuse((m) => {
      m.windows.playlist.elements.rows = m.windows.playlist.elements.list;
      delete m.windows.playlist.elements.list;
    }, /list.*named "list".*rows/));
  it("a playlist with no link field", () =>
    refuse((m) => delete m.windows.playlist.elements.urlField, /"urlField".*link field/));
  it("a playlist whose count is a text instead of a slot", () =>
    refuse(
      (m) =>
        (m.windows.playlist.elements.listStatus = { type: "text", rect: [146, 100, 125, 13], font: "tag", value: "0" }),
      /slot named "listStatus"/,
    ));
  it("an EQ with no box for its curve", () =>
    refuse((m) => delete m.windows.equalizer.elements.eqCurveWell, /"eqCurveWell".*curve/));
  it("a Main with no visualizer where the analyser goes", () =>
    refuse((m) => delete m.windows.main.elements.vis, /visualizer named "vis".*analyser/));

  // Every object has these two, so a look-up that asks `in` finds a sheet, a
  // font or a colour where the skin has none. Drawing from such a sheet throws;
  // such a font or colour is drawn wrong, and nothing says so.
  for (const name of ["constructor", "toString"]) {
    it(`a sprite naming a sheet called ${name}`, () =>
      refuse((m) => (m.windows.main.elements.shade.sprite.sheet = name), /shade\.sprite\.sheet: names no sheet/));
    it(`a text naming a font called ${name}`, () =>
      refuse((m) => (m.windows.main.elements.title.font = name), /title\.font: names no font/));
    it(`a list and a label naming a font called ${name}`, () => {
      refuse((m) => (m.windows.playlist.elements.list.font = name), /list\.font: names no font/);
      refuse((m) => (m.windows.playlist.elements.addButton.label.font = name), /label\.font: names no font/);
    });
    it(`a glyph font on a sheet called ${name}`, () =>
      refuse(
        (m) => (m.fonts.tag = { type: "bitmap", sheet: name, glyphSize: [5, 6], map: "abc" }),
        /fonts\.tag\.sheet: names no sheet/,
      ));
    it(`a tint called ${name}`, () =>
      refuse((m) => (m.windows.main.elements.titlebar.sprite.tint = name), /sprite\.tint: must be one of/));
  }
  it("a sheet called __proto__, which a manifest can name and no object can hold", () => {
    const json = JSON.stringify(eyewall)
      .replace('"sheets":{', '"sheets":{"__proto__":"x.png",')
      .replace('"sheet":"chrome"', '"sheet":"__proto__"');
    expect(() => parseSkin(JSON.parse(json))).toThrow(/names no sheet/);
  });

  it("a nine-slice whose corners do not fit in its sprite", () => {
    // The frame's sprite is 8 x 8.
    const frame = (insets: number[]) => (m: any) => (m.windows.main.elements.frame.insets = insets);
    const said = /frame\.insets: must fit in the sprite, which is 8x8/;
    refuse(frame([1, 5, 1, 4]), said);
    refuse(frame([5, 1, 4, 1]), said);
    refuse(frame([1, 60000, 1, 1]), said);
    // Meeting in the middle is a frame with no centre, which draws.
    expect(() => parseSkin(broken(frame([4, 4, 4, 4])))).not.toThrow();
  });

  it("an analyser bigger than the window, whose canvas is made to fit it", () => {
    const said = /vis\.rect: must be no bigger than a classic window, 275x116/;
    refuse((m) => (m.windows.main.elements.vis.rect = [0, 0, 30000, 30000]), said);
    refuse((m) => (m.windows.main.elements.vis.rect = [0, 0, 275, 117]), said);
    expect(() => parseSkin(broken((m) => (m.windows.main.elements.vis.rect = [0, 0, 275, 116])))).not.toThrow();
  });

  it("a glyph bigger than the window, whose canvas is made to fit it", () => {
    const font = (glyphSize: number[]) => (m: any) =>
      (m.fonts.tag = { type: "bitmap", sheet: "chrome", glyphSize, map: "abc" });
    refuse(font([20000, 20000]), /fonts\.tag\.glyphSize: must be no bigger than a classic window, 275x116/);
    expect(() => parseSkin(broken(font([9, 13])))).not.toThrow();
  });

  it("words longer than a skin has any use for, each letter of which may be a glyph", () => {
    const said = (at: string) => new RegExp(`${at}\\.value: must be no longer than ${MAX_WORDS} characters`);
    const long = "x".repeat(MAX_WORDS + 1);
    refuse((m) => (m.windows.main.elements.title.value = long), said("title"));
    refuse((m) => (m.windows.playlist.elements.addButton.label.value = long), said("addButton\\.label"));
    expect(() => parseSkin(broken((m) => (m.windows.main.elements.title.value = long.slice(1))))).not.toThrow();
  });

  it("a list with more in it than a window could be drawn from", () => {
    const more = <T>(n: number, of: T) => Object.fromEntries(Array.from({ length: n }, (_, i) => [`x${i}`, of]));
    const said = (what: string) => new RegExp(`^${what}: has \\d+ entries, and may have ${MAX_ENTRIES}$`);
    const box = { type: "slot", rect: [0, 0, 1, 1] };
    refuse((m) => Object.assign(m.sheets, more(MAX_ENTRIES, "a.png")), said("sheets"));
    refuse((m) => Object.assign(m.fonts, more(MAX_ENTRIES, m.fonts.tag)), said("fonts"));
    refuse((m) => Object.assign(m.windows.main.elements, more(MAX_ENTRIES, box)), said("windows\\.main\\.elements"));
    refuse((m) => Object.assign(m.windows.main.shade.elements, more(MAX_ENTRIES, box)), said("windows\\.main\\.shade\\.elements"));
    const room = MAX_ENTRIES - Object.keys(eyewall.windows.main.elements).length;
    expect(() => parseSkin(broken((m) => Object.assign(m.windows.main.elements, more(room, box))))).not.toThrow();
  });
});

describe("element names", () => {
  it("are the whole key, dots and all", () => {
    // Read back off the path, "bar.add" was "add", and two such keys collided.
    const { skin } = parseSkin(
      broken((m) => {
        const well = m.windows.playlist.elements.addWell;
        m.windows.playlist.elements["bar.add"] = well;
        m.windows.playlist.elements["menu.add"] = well;
      }),
    );
    const names = elementsOf(skin, "playlist", false).elements.map((e) => e.name);
    expect(names).toContain("bar.add");
    expect(names).toContain("menu.add");
    expect(new Set(names).size).toBe(names.length);
  });

  it("a key ending in .titlebar is not the title bar", () =>
    expect(() =>
      parseSkin(
        broken((m) => {
          m.windows.main.elements["x.titlebar"] = m.windows.main.elements.titlebar;
          delete m.windows.main.elements.titlebar;
        }),
      ),
    ).toThrow(/titlebar/));
});

describe("parseSkin warns on the soft cases", () => {
  it("an unknown bind renders empty", () => {
    const { skin, warnings } = parseSkin(broken((m) => (m.windows.main.elements.title.bind = "mood")));
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatch(/mood/);
    const title = elementsOf(skin, "main", false).elements.find((e) => e.name === "title");
    expect(title?.type === "text" && title.bind).toBeNull();
  });

  it("an unknown visualizer falls back to bars", () => {
    const { skin, warnings } = parseSkin(broken((m) => (m.visualizer.component = "vectrex")));
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatch(/vectrex/);
    expect(skin.visualizer.component).toBe("spectrum-bars");
    // The kaleidoscope is one the app has now (#147).
    expect(parseSkin(broken((m) => (m.visualizer.component = "kaleidoscope"))).warnings).toEqual([]);
  });

  it("gives a list with only a face and a row height the usual colours (D99)", () => {
    const { skin, warnings } = parseSkin(
      broken(
        (m) => (m.windows.playlist.elements.rows = { type: "list", rect: [12, 20, 243, 58], rowHeight: 12, font: "row" }),
      ),
    );
    expect(warnings).toEqual([]);
    const rows = elementsOf(skin, "playlist", false).elements.find((e) => e.name === "rows");
    expect(rows).toMatchObject({
      type: "list",
      rowHeight: 12,
      tint: "text",
      opacity: 1,
      current: "alert",
      selected: "accent",
    });
  });

  it("ignores unknown keys", () => {
    const { warnings } = parseSkin(broken((m) => (m.windows.main.elements.title.glitter = true)));
    expect(warnings).toEqual([]);
  });

  it("defaults tint to text and art to final", () => {
    const { skin } = parseSkin(
      broken((m) => {
        delete m.art;
        delete m.glow;
        delete m.windows.main.elements.titlebar.sprite.tint;
      }),
    );
    expect(skin.art).toBe("final");
    expect(skin.glow).toBe("baked");
    const bar = elementsOf(skin, "main", false).elements.find((e) => e.name === "titlebar");
    expect(bar?.type === "image" && bar.sprite.tint).toBe("text");
  });
});

describe("sheets per scale", () => {
  it("a plain file name is the sheet at authoredScale", () => {
    const { skin } = parseSkin(broken((m) => (m.sheets.chrome = "chrome.png")));
    expect(sheetFor(skin, "chrome", 1)).toEqual({ file: "chrome.png", scale: 1 });
    expect(sheetFor(skin, "chrome", 2)).toEqual({ file: "chrome.png", scale: 1 });
  });

  it("a 2x-only skin serves its sheet at every ratio, scaled", () => {
    const { skin } = parseSkin(
      broken((m) => {
        m.authoredScale = 2;
        m.sheets.chrome = "chrome@2x.png";
      }),
    );
    expect(sheetFor(skin, "chrome", 1)).toEqual({ file: "chrome@2x.png", scale: 2 });
    expect(sheetFor(skin, "chrome", 1.5)).toEqual({ file: "chrome@2x.png", scale: 2 });
  });

  it("bounds are checked in the sheet's own pixels", () => {
    const { skin } = parseSkin(eyewall);
    const one = pngSize("chrome.png");
    const tooSmall = checkSheetBounds(skin, { "chrome.png": one, "chrome@2x.png": { w: one.w * 2, h: 100 } });
    expect(tooSmall.length).toBeGreaterThan(0);
    expect(tooSmall.every((p) => p.includes("2x"))).toBe(true);
    const huge = checkSheetBounds(skin, {
      "chrome.png": { w: 5000, h: one.h },
      "chrome@2x.png": { w: one.w * 2, h: one.h * 2 },
    });
    expect(huge).toHaveLength(1);
    expect(huge[0]).toMatch(/over the cap/);
  });

  it("a file named like something every object has is not one that was opened", () => {
    const { skin } = parseSkin(broken((m) => (m.sheets.chrome = "constructor")));
    expect(checkSheetBounds(skin, {})).toEqual(['sheet "chrome" at 1x: constructor was not decoded']);
  });

  it("sheets that each pass are refused when together they do not", () => {
    // The most one sheet may be at both scales is 80 MB; two are over 128.
    const big = { "a.png": { w: 2048, h: 2048 }, "a@2x.png": { w: MAX_SHEET_SIDE, h: MAX_SHEET_SIDE } };
    const a = { "1": "a.png", "2": "a@2x.png" };
    const one = parseSkin(broken((m) => (m.sheets = { chrome: a }))).skin;
    expect(checkSheetBounds(one, big)).toEqual([]);
    const two = parseSkin(broken((m) => (m.sheets = { chrome: a, more: a }))).skin;
    expect(checkSheetBounds(two, big)).toEqual(["its sheets come to 160 MB decoded, over the cap of 128 MB"]);
  });

  it("sprites cut from one good sheet are refused when together they are too much", () => {
    // Each is a canvas of its own, 64 MB of it, from a sheet that passes.
    const whole = { sheet: "chrome", rect: [0, 0, MAX_SHEET_SIDE, MAX_SHEET_SIDE] };
    const { skin } = parseSkin(
      broken((m) => {
        m.sheets.chrome = "chrome.png";
        for (const e of ["shade", "minimize", "close"]) m.windows.main.elements[e].sprite = whole;
      }),
    );
    const problems = checkSheetBounds(skin, { "chrome.png": { w: MAX_SHEET_SIDE, h: MAX_SHEET_SIDE } });
    expect(problems).toHaveLength(1);
    expect(problems[0]).toMatch(/^its sprites come to \d+ MB decoded, over the cap of 128 MB$/);
  });

  // A font of the skin's own, worn by the texts of Main a test names.
  const lettered = (map: string, glyphSize: number[], sheet: unknown, on: Record<string, object> = {}) =>
    parseSkin(
      broken((m) => {
        m.sheets = { chrome: "chrome.png", letters: sheet };
        m.fonts.letters = { type: "bitmap", sheet: "letters", glyphSize, map };
        for (const [name, more] of Object.entries(on)) Object.assign(m.windows.main.elements[name], { font: "letters" }, more);
      }),
    ).skin;
  const CHROME = { "chrome.png": { w: 275, h: 245 } };
  /** Characters no two of which are the same. */
  const letters = (n: number) => String.fromCharCode(...Array.from({ length: n }, (_, i) => 0x4e00 + i));

  it("a font whose map names glyphs its sheet has not got is refused", () => {
    const file = { "1": "a.png", "2": "a@2x.png" };
    const at = (w: number, h: number) => ({ ...CHROME, "a.png": { w, h }, "a@2x.png": { w: w * 2, h: h * 2 } });
    // Ten across and two down.
    expect(checkSheetBounds(lettered(letters(20), [5, 6], file), at(50, 12))).toEqual([]);
    expect(checkSheetBounds(lettered(letters(21), [5, 6], file), at(50, 12))).toEqual([
      "fonts.letters.map: names 21 glyphs, and at 1x a.png (50x12) has 20",
      "fonts.letters.map: names 21 glyphs, and at 2x a@2x.png (100x24) has 20",
    ]);
    // A file short at one scale is a broken skin at the other too.
    const short = { ...at(50, 12), "a@2x.png": { w: 100, h: 12 } };
    expect(checkSheetBounds(lettered(letters(20), [5, 6], file), short)).toEqual([
      "fonts.letters.map: names 20 glyphs, and at 2x a@2x.png (100x12) has 10",
    ]);
  });

  it("a sheet has the glyphs that are drawn from it: whole ones across, and any part of a row", () => {
    expect(glyphRoom([155, 18], [5, 6])).toBe(93);
    expect(glyphRoom([159, 13], [5, 6])).toBe(93);
    expect(glyphRoom([154, 18], [5, 6])).toBe(90);
    expect(glyphRoom([155, 12], [5, 6])).toBe(62);
    // Narrower than one glyph, the first is still drawn from what there is.
    expect(glyphRoom([1, 1], [5, 6])).toBe(1);
  });

  it("glyphs are counted with the sprites, in every tint they are worn in", () => {
    // Three hundred glyphs the size of a window, from one sheet that passes:
    // 37 MB of them for each tint.
    const big = { ...CHROME, "a.png": { w: MAX_SHEET_SIDE, h: MAX_SHEET_SIDE } };
    const problems = (on: Record<string, object>) => checkSheetBounds(lettered(letters(300), [275, 116], "a.png", on), big);
    const over = [expect.stringMatching(/^its sprites come to \d+ MB decoded, over the cap of 128 MB$/)];
    const lit = (tint: string) => ({ bind: "playState", when: "playing", tint });
    expect(problems({ title: { tint: "text", lit: lit("accent") }, clock: { tint: "alert" } })).toEqual([]);
    expect(problems({ title: { tint: "text", lit: lit("accent") }, clock: { tint: "alert", lit: lit("warn") } })).toEqual(over);
    // The same tint again is the same glyphs again.
    expect(problems({ title: { tint: "text", lit: lit("accent") }, clock: { tint: "alert", lit: lit("text") } })).toEqual([]);
  });

  it("the words a text has of its own are counted a glyph a letter, the same letter or not", () => {
    // One glyph, half a megabyte of it at 2x.
    const one = { ...CHROME, "a@2x.png": { w: 550, h: 232 } };
    const own = (n: number) => {
      const value = "x".repeat(n);
      return checkSheetBounds(lettered("x", [275, 116], { "2": "a@2x.png" }, { title: { value }, clock: { value } }), one);
    };
    expect(own(100)).toEqual([]);
    expect(own(200)).toEqual([expect.stringMatching(/^its sprites come to/)]);
  });

  it("a refusal says the first two things and how many more there are", () => {
    expect(sayProblems(["one"])).toBe("one");
    expect(sayProblems(["one", "two"])).toBe("one; two");
    expect(sayProblems(["one", "two", "three", "four"])).toBe("one; two (and 2 more)");
  });
});

describe("placeRect", () => {
  const base: [number, number] = [275, 116];
  it("leaves a plain rect alone in a bigger window", () => {
    expect(placeRect({ name: "a", rect: [4, 0, 216, 14] }, base, [300, 145])).toEqual({ x: 4, y: 0, w: 216, h: 14 });
  });
  it("moves a right-anchored rect with the right edge", () => {
    expect(placeRect({ name: "a", rect: [258, 2, 13, 9], anchor: "right" }, base, [300, 116])).toEqual({
      x: 283,
      y: 2,
      w: 13,
      h: 9,
    });
  });

  it("moves a bottom-right-anchored rect with both edges (D103)", () => {
    // A classic skin's bottom-right block carries the running time and the
    // grip, and wants the corner, not an edge.
    expect(placeRect({ name: "a", rect: [125, 78, 150, 38], anchor: "bottom-right" }, base, [300, 145])).toEqual({
      x: 150,
      y: 107,
      w: 150,
      h: 38,
    });
  });
  it("grows a stretched rect along the axes named", () => {
    expect(placeRect({ name: "a", rect: [0, 0, 275, 14], stretch: "x" }, base, [325, 174])).toEqual({
      x: 0,
      y: 0,
      w: 325,
      h: 14,
    });
    expect(placeRect({ name: "a", rect: [0, 0, 275, 116], stretch: "xy" }, base, [325, 174])).toEqual({
      x: 0,
      y: 0,
      w: 325,
      h: 174,
    });
  });
  it("is the identity at base size", () => {
    expect(placeRect({ name: "a", rect: [258, 2, 13, 9], anchor: "right", stretch: "xy" }, base, base)).toEqual({
      x: 258,
      y: 2,
      w: 13,
      h: 9,
    });
  });
});
