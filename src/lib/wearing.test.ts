import { beforeEach, describe, expect, it, vi } from "vitest";
import eyewall from "../../skins/eyewall/manifest.json";
import { madeManifest } from "./madeskin";
import { type Skin, TOKENS } from "./skin";
import { type LoadedSkin, loadSkin } from "./skinsheet";
import { blindTogglesIn, EYEWALL, readSkin } from "./skins";
import { dresser, putOn, type Refused, sayRefused, turns } from "./wearing";
import { wszManifest } from "./wsz";

// A webview to put a skin on, as much of one as that takes: Rust's side of the
// commands, a folder of skins, an image that knows its size, and a canvas that
// writes down what was asked of it. What a test is after is most often what
// was *not* asked: a canvas, a `set_skin`.

type Size = [number, number];
type OnDisk = { manifest: string; sheets: Record<string, Size | null> };

const app = {
  skin: "eyewall",
  theme: "eyewall",
  disk: {} as Record<string, OnDisk>,
  /** Whether the art inside the app opens, as it always does. */
  shipped: true,
  /** Every skin Rust was told to wear. */
  told: [] as string[],
  /** Every canvas made, by size. */
  canvases: [] as string[],
};

/** Things made to wait: a skin's manifest or a sheet, by a piece of its name. */
const holds = new Map<string, { reached: () => void; go: Promise<void> }>();

/** Hold up whatever is asked for by this name: `reached` once something has
 * asked, and nothing comes back until `release`. */
function hold(key: string) {
  let reached!: () => void;
  let release!: () => void;
  const asked = new Promise<void>((r) => (reached = r));
  const go = new Promise<void>((r) => (release = r));
  holds.set(key, { reached, go });
  return { reached: asked, release };
}

async function wait(name: string) {
  for (const [key, h] of holds) {
    if (!name.includes(key)) continue;
    h.reached();
    await h.go;
  }
}

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => path,
  invoke: async (cmd: string, args: any) => {
    switch (cmd) {
      case "get_skin":
        return app.skin;
      case "get_theme":
        return app.theme;
      case "set_skin":
        app.told.push(args.id);
        app.skin = args.id;
        await wait(`tell ${args.id}`);
        return app.theme;
      case "read_skin": {
        const id: string = args.id;
        await wait(`read ${id}`);
        const s = app.disk[id];
        if (!s) throw `"${id}" is not a skin in the skins folder`;
        return { manifest: s.manifest, dir: `skins/${id}`, files: Object.keys(s.sheets), pledit: null, viscolor: null };
      }
      case "write_skin_manifest":
        app.disk[args.id].manifest = args.json;
        return;
      default:
        throw new Error(`nothing here answers ${cmd}`);
    }
  },
}));

function sizeAt(url: string): Size | null {
  if (url.includes("eyewall/") && !app.shipped) return null;
  if (url.includes("eyewall/chrome@2x")) return [550, 490];
  if (url.includes("eyewall/chrome")) return [275, 245];
  const [, id, file] = /^skins\/([^/]+)\/([^?]+)/.exec(url) ?? [];
  return app.disk[id]?.sheets[file] ?? null;
}

class FakeImage {
  naturalWidth = 0;
  naturalHeight = 0;
  onload = () => {};
  onerror = () => {};
  set src(url: string) {
    wait(url).then(() => {
      const size = sizeAt(url);
      if (!size) return this.onerror();
      [this.naturalWidth, this.naturalHeight] = size;
      this.onload();
    });
  }
}

/** Written down when it is drawn on, which is after it has been given its
 * size and is when a webview finds the memory. */
class FakeCanvas {
  constructor(
    public width = 0,
    public height = 0,
  ) {}
  getContext() {
    app.canvases.push(`${this.width}x${this.height}`);
    return { drawImage() {}, getImageData: () => ({ data: [], width: 0, height: 0 }) };
  }
}

vi.stubGlobal("Image", FakeImage);
vi.stubGlobal("OffscreenCanvas", FakeCanvas);
vi.stubGlobal("document", { createElement: () => new FakeCanvas() });
vi.stubGlobal("window", { devicePixelRatio: 1 });

const SHEETS: Record<string, Size> = { "chrome.png": [275, 245], "chrome@2x.png": [550, 490] };

/** Put a skin in the folder: Eyewall under another name, and what a test
 * does to its manifest and to its sheets. */
function install(id: string, mutate: (m: any) => void = () => {}, sheets: OnDisk["sheets"] = {}) {
  const m = JSON.parse(JSON.stringify(eyewall));
  m.name = id;
  mutate(m);
  app.disk[id] = { manifest: JSON.stringify(m), sheets: { ...SHEETS, ...sheets } };
}

/** A skin the validator passes and its sheets do not. */
const installBad = (id = "bad") => install(id, undefined, { "chrome.png": [100, 100] });
const BAD = /leaves chrome\.png \(100x100\)/;

/** A window: what it was painted for, what it wore, what it was refused. */
function windowOf() {
  const seen = { painted: [] as string[], worn: [] as string[], refused: [] as Refused[] };
  const reload = dresser({
    paint: (s: Skin, theme) => seen.painted.push(`${s.name} in ${theme}`),
    wear: (s: LoadedSkin) => seen.worn.push(s.skin.name),
    refused: (r) => seen.refused.push(r),
  });
  return { ...seen, reload };
}

beforeEach(() => {
  Object.assign(app, { skin: "eyewall", theme: "eyewall", disk: {}, shipped: true, told: [], canvases: [] });
  holds.clear();
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.spyOn(console, "warn").mockImplementation(() => {});
});

describe("a skin is checked before it is worn (D225)", () => {
  const PAST = "over the cap";
  const cases: [string, () => void, string][] = [
    ["a sheet over the cap", () => install("bad", undefined, { "chrome.png": [30000, 30000] }), `chrome.png is 30000x30000, ${PAST}`],
    [
      "a sheet over the cap at the scale this screen does not draw",
      () => install("bad", undefined, { "chrome@2x.png": [30000, 30000] }),
      `chrome@2x.png is 30000x30000, ${PAST}`,
    ],
    ["a sheet too short for its sprites", () => installBad(), "leaves chrome.png (100x100)"],
    ["a sheet nothing can read", () => install("bad", undefined, { "chrome.png": null }), "chrome.png was not decoded"],
    [
      "a sprite naming a sheet called constructor",
      () => install("bad", (m) => (m.windows.main.elements.shade.sprite.sheet = "constructor")),
      "windows.main.elements.shade.sprite.sheet: names no sheet",
    ],
    [
      "a nine-slice cut wider than its sprite",
      () => install("bad", (m) => (m.windows.main.elements.frame.insets = [1, 9000, 1, 1])),
      "windows.main.elements.frame.insets: must fit in the sprite",
    ],
    [
      "a manifest that is no manifest",
      () => (app.disk.bad = { manifest: "null", sheets: {} }),
      'format: must be "hp-skin/1"',
    ],
    ["a skin that is not there", () => {}, '"bad" is not a skin in the skins folder'],
  ];
  for (const [what, put, reason] of cases) {
    it(`${what} is refused, and nothing is drawn or worn`, async () => {
      put();
      const e = await putOn("bad").then(
        () => "it was worn",
        (e) => (e instanceof Error ? e.message : String(e)),
      );
      expect(e).toContain(reason);
      expect(app.told).toEqual([]);
      expect(app.canvases).toEqual([]);
    });
  }

  it("a classic skin the importer mapped is held to the same caps", async () => {
    const sheets: Record<string, Size> = {
      "main.bmp": [20000, 20000],
      "titlebar.bmp": [344, 87],
      "cbuttons.bmp": [136, 36],
      "shufrep.bmp": [20000, 20000],
    };
    const files = Object.keys(sheets);
    const { manifest } = wszManifest({ files, name: "Old", sizes: sheets });
    app.disk.old = { manifest: JSON.stringify(manifest), sheets };
    // Read back during the import, before the skin has been checked.
    expect(await blindTogglesIn("skins/old", files)).toEqual([]);
    await expect(putOn("old")).rejects.toThrow(/main\.bmp is 20000x20000, over the cap/);
    expect(app.told).toEqual([]);
    expect(app.canvases).toEqual([]);
  });

  it("a made skin's picture is held to them before it is given its room (D127)", async () => {
    const palette = Object.fromEntries(TOKENS.map((t) => [t, EYEWALL.palette[t]])) as Skin["palette"];
    const manifest = madeManifest({ name: "Made", palette, viscolor: EYEWALL.viscolor });
    app.disk.made = {
      manifest: JSON.stringify(manifest),
      sheets: { "picture.png": [275, 60000], "picture@2x.png": [550, 60000] },
    };
    await expect(putOn("made")).rejects.toThrow(/picture\.png is 275x60000, over the cap/);
    expect(app.told).toEqual([]);
    expect(app.canvases).toEqual([]);
  });

  it("a good one is worn, and looking at it draws nothing", async () => {
    install("good");
    expect(await putOn("good")).toEqual({ theme: "eyewall", at: null });
    expect(app.told).toEqual(["good"]);
    expect(app.canvases).toEqual([]);
  });

  it("nothing stands between a person and a skin that ships", async () => {
    app.shipped = false;
    expect(await putOn("eyewall")).toEqual({ theme: "eyewall", at: null });
    expect(app.told).toEqual(["eyewall"]);
  });

  it("the one picked last is worn, whichever is ready first", async () => {
    install("slow");
    install("quick");
    const sheet = hold("skins/slow/chrome.png");
    const first = putOn("slow");
    await sheet.reached;
    expect(await putOn("quick")).toEqual({ theme: "eyewall", at: null });
    sheet.release();
    expect(await first).toBeNull();
    expect(app.told).toEqual(["quick"]);
  });

  it("one that was on for a moment is not answered as the one that is", async () => {
    install("slow");
    install("quick");
    const told = hold("tell slow");
    const first = putOn("slow");
    await told.reached;
    expect(await putOn("quick")).not.toBeNull();
    told.release();
    expect(await first).toBeNull();
    expect(app.skin).toBe("quick");
  });

  it("one that is refused after another was picked is not complained of", async () => {
    installBad();
    install("quick");
    const sheet = hold("skins/bad/chrome.png");
    const first = putOn("bad");
    await sheet.reached;
    await putOn("quick");
    sheet.release();
    expect(await first).toBeNull();
    expect(app.told).toEqual(["quick"]);
  });
});

describe("a skin's sheets are drawn only once they have all passed", () => {
  it("draws the one file this screen uses, and no other", async () => {
    install("good");
    const { skin, resolve } = await readSkin("good");
    const at1 = await loadSkin(skin, resolve, 1);
    expect(app.canvases).toEqual(["275x245"]);
    expect(at1.sheetSize("chrome")).toEqual({ w: 275, h: 245 });
    app.canvases = [];
    await loadSkin(skin, resolve, 2);
    expect(app.canvases).toEqual(["550x490"]);
  });

  it("draws nothing when a later sheet fails, though the first was good", async () => {
    install("bad", (m) => (m.sheets.more = "more.png"), { "more.png": [30000, 30000] });
    const { skin, resolve } = await readSkin("bad");
    await expect(loadSkin(skin, resolve, 1)).rejects.toThrow(/more\.png is 30000x30000, over the cap/);
    expect(app.canvases).toEqual([]);
  });
});

describe("a window and the skin it is told to wear (D225)", () => {
  it("wears it, on ground of its colours from the start", async () => {
    install("good");
    app.skin = "good";
    const w = windowOf();
    const sheet = hold("skins/good/chrome.png");
    const loading = w.reload();
    await sheet.reached;
    expect(w.painted).toEqual(["good in eyewall"]);
    expect(w.worn).toEqual([]);
    sheet.release();
    await loading;
    expect(w.worn).toEqual(["good"]);
    expect(w.refused).toEqual([]);
  });

  for (const [when, put] of [
    ["its sheets fail", installBad],
    ["its manifest fails", () => install("bad", (m) => delete m.windows.main)],
    ["its folder has gone", () => {}],
  ] as const) {
    it(`at launch, when ${when}, is dressed in Eyewall and says why`, async () => {
      put();
      app.skin = "bad";
      const w = windowOf();
      await w.reload();
      expect(w.worn).toEqual(["Eyewall"]);
      expect(w.painted.at(-1)).toBe("Eyewall in eyewall");
      expect(w.refused).toEqual([{ id: "bad", reason: expect.any(String), kept: "eyewall" }]);
      expect(w.refused[0].reason).not.toBe("");
    });
  }

  it("keeps the one it has on when the next is refused, in the theme that is on", async () => {
    install("good");
    installBad();
    app.skin = "good";
    const w = windowOf();
    await w.reload();
    app.skin = "bad";
    app.theme = "cone";
    await w.reload();
    expect(w.worn).toEqual(["good"]);
    expect(w.painted.at(-1)).toBe("good in cone");
    expect(w.painted.some((p) => p.startsWith("bad"))).toBe(false);
    expect(w.refused).toEqual([{ id: "bad", reason: expect.stringMatching(BAD), kept: "good" }]);
  });

  it("keeps it when it is that very skin that cannot be read again", async () => {
    install("good");
    app.skin = "good";
    const w = windowOf();
    await w.reload();
    delete app.disk.good;
    await w.reload();
    expect(w.worn).toEqual(["good"]);
    expect(w.refused).toMatchObject([{ id: "good", kept: "good" }]);
  });

  /** Two loads: `slow` is asked for, held at `at`, and let go only once
   * `quick`, asked for second, is on. */
  async function overtaken(at: string, slow: () => void) {
    slow();
    install("quick");
    const w = windowOf();
    const held = hold(at);
    app.skin = "slow";
    const first = w.reload();
    await held.reached;
    app.skin = "quick";
    await w.reload();
    const before = JSON.parse(JSON.stringify([w.painted, w.worn, w.refused]));
    expect(w.worn).toEqual(["quick"]);
    held.release();
    await first;
    expect([w.painted, w.worn, w.refused]).toEqual(before);
  }

  it("is not put back into a skin that came in late", () =>
    overtaken("skins/slow/chrome.png", () => install("slow")));

  it("is not told of a failure that came in late", () => overtaken("skins/slow/chrome.png", () => installBad("slow")));

  it("is not put into Eyewall by a refusal it has got past", () =>
    overtaken("eyewall/chrome.png", () => installBad("slow")));

  it("does not take the ground of a skin whose manifest came in late", async () => {
    install("slow");
    install("quick");
    const w = windowOf();
    const slow = hold("read slow");
    app.skin = "slow";
    const first = w.reload();
    await slow.reached;
    const quick = hold("skins/quick/chrome.png");
    app.skin = "quick";
    const second = w.reload();
    await quick.reached;
    slow.release();
    await first;
    expect(w.painted).toEqual(["quick in eyewall"]);
    quick.release();
    await second;
    expect(w.worn).toEqual(["quick"]);
  });
});

describe("what is said of a skin that could not be worn", () => {
  it("names it, what is on instead, and why", () => {
    expect(sayRefused({ id: "storm", reason: "no title bar", kept: "eyewall" })).toBe(
      "storm could not be worn, so the windows kept Eyewall: no title bar",
    );
    expect(sayRefused({ id: "storm", reason: "no title bar", kept: "calm" })).toBe(
      "storm could not be worn, so the windows kept calm: no title bar",
    );
  });

  it("does not say a skin replaced itself", () => {
    expect(sayRefused({ id: "storm", reason: "it is gone", kept: "storm" })).toBe(
      "storm could not be read again, so the windows keep it as it was: it is gone",
    );
  });
});

describe("turns", () => {
  it("only the newest is the latest", () => {
    const turn = turns();
    const a = turn();
    expect(a()).toBe(true);
    const b = turn();
    expect([a(), b()]).toEqual([false, true]);
  });
});
