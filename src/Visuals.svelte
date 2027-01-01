<script lang="ts">
  // The visuals window (#167, D169): a window of its own for the visual that
  // fills a room, fed sixty times a second from the analyser Main already has.
  // The style changes only when the person picks another; full screen on a
  // double-click or F11, and Esc leaves it.
  import { onMount } from "svelte";
  import { Channel, invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { applyTheme, isWearable, rampWorn, type ThemeName } from "./lib/theme";
  import type { Skin } from "./lib/skin";
  import { currentSkin } from "./lib/skins";
  import { turns } from "./lib/wearing";
  import { Flow } from "./lib/flow";
  import { Fractal } from "./lib/fractal";
  import { Stage } from "./lib/stage";
  import { parseVisualsFrame, silentFrame, type VisualsFrame } from "./lib/visualsframe";

  const LABEL = "visuals";
  const target = { target: { kind: "WebviewWindow" as const, label: LABEL } };

  /** The styles to pick from, in the order the bar shows them. */
  const STYLES = [
    { id: "flow", name: "Flow" },
    { id: "fractal", name: "Fractal" },
  ] as const;
  type StyleId = (typeof STYLES)[number]["id"];
  const STYLE_KEY = "hp.visuals.style";

  function savedStyle(): StyleId {
    try {
      const s = localStorage.getItem(STYLE_KEY);
      if (STYLES.some((x) => x.id === s)) return s as StyleId;
    } catch {
      // No storage: the first style.
    }
    return STYLES[0].id;
  }

  let canvas: HTMLCanvasElement;
  let style = $state<StyleId>(savedStyle());
  let full = $state(false);
  /** F11 is a Mac's own key, for showing the desktop. */
  let fullKey = $state("F11");
  let bar = $state(true);
  /** Why a style could not start, by style: shown while it is picked. */
  let broken = $state<Partial<Record<StyleId, string>>>({});
  /** The machine can take the graphics away, and may be slow to return them. */
  let graphics = $state<"here" | "lost" | "gone">("here");

  let frame: VisualsFrame = silentFrame();
  let stage: Stage<StyleId>;
  let calmSetting = false;
  let reduced = false;

  function pick(id: StyleId) {
    style = id;
    try {
      localStorage.setItem(STYLE_KEY, id);
    } catch {
      // Remembered for this window only.
    }
  }

  function applyCalm() {
    stage.setCalm(calmSetting || reduced);
  }

  async function toggleFull(on?: boolean) {
    try {
      full = await invoke<boolean>("visuals_fullscreen", { on: on ?? null });
    } catch (e) {
      console.error(e);
    }
  }

  // A Mac has ways of its own in and out of full screen: the green button and
  // the View menu (D276). The button's words and Esc go by what the window is.
  async function readFull() {
    full = await getCurrentWindow().isFullscreen();
  }

  // The bar shows while the mouse moves and fades after a moment's rest,
  // with the pointer, so nothing sits over the visual.
  let restTimer: ReturnType<typeof setTimeout> | null = null;
  function woke() {
    bar = true;
    if (restTimer) clearTimeout(restTimer);
    restTimer = setTimeout(() => (bar = false), 2500);
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "F11") {
      e.preventDefault();
      toggleFull();
    } else if (e.key === "Escape" && full) {
      toggleFull(false);
    }
  }

  // Newest wins: two changes close together can be read back in either order.
  const turn = turns();
  // The skin these colours are from, kept when the next cannot be read.
  let worn: Skin | undefined;
  function loadColours() {
    const latest = turn();
    const asked = invoke<string>("get_theme").catch(() => "eyewall");
    Promise.all([currentSkin(worn), asked]).then(([skin, t]) => {
      if (!latest()) return;
      worn = skin;
      const theme: ThemeName = isWearable(t) ? t : "eyewall";
      applyTheme(theme);
      stage.setRamp(rampWorn(skin, theme));
    });
  }

  onMount(() => {
    // Every style shares the canvas's one context; one that cannot start
    // says why when it is picked, and the others still work.
    stage = new Stage<StyleId>(
      canvas,
      {
        flow: () => new Flow(canvas),
        fractal: () => new Fractal(canvas),
      },
      (t) => ({ broken, graphics } = t),
    );
    loadColours();
    invoke<boolean>("get_calm").then((c) => {
      calmSetting = c;
      applyCalm();
    }, () => {});
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onMotion = () => {
      reduced = motion.matches;
      applyCalm();
    };
    onMotion();
    motion.addEventListener("change", onMotion);

    // The frames: newest wins, drawn on the next animation frame.
    const channel = new Channel<ArrayBuffer>((buf) => {
      const f = parseVisualsFrame(buf);
      if (f) frame = f;
    });
    invoke("visuals_subscribe", { frames: channel }).catch((e) => console.error(e));

    // The canvas in physical pixels, so the trails are as fine as the screen.
    const sizer = new ResizeObserver((entries) => {
      const e = entries[0];
      const box = e.devicePixelContentBoxSize?.[0];
      const w = Math.max(1, Math.round(box ? box.inlineSize : e.contentRect.width * devicePixelRatio));
      const h = Math.max(1, Math.round(box ? box.blockSize : e.contentRect.height * devicePixelRatio));
      canvas.width = w;
      canvas.height = h;
      stage.resize(w, h);
    });
    try {
      sizer.observe(canvas, { box: "device-pixel-content-box" });
    } catch {
      sizer.observe(canvas);
    }

    let raf = 0;
    let last = performance.now();
    const loop = (now: number) => {
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      stage.render(style, frame, now / 1000, dt);
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);

    invoke<string>("os_name").then((os) => os === "macos" && (fullKey = "Ctrl+Cmd+F"), () => {});

    const subs = [
      getCurrentWindow().onResized(() => readFull().catch(() => {})),
      listen("skin:changed", () => loadColours(), target),
      listen("theme:changed", () => loadColours(), target),
      listen<boolean>("vis:calm", (e) => {
        calmSetting = e.payload;
        applyCalm();
      }, target),
    ];
    woke();

    return () => {
      cancelAnimationFrame(raf);
      sizer.disconnect();
      motion.removeEventListener("change", onMotion);
      subs.forEach((s) => s.then((un) => un()));
      stage.dispose();
    };
  });
</script>

<svelte:window onkeydown={onKey} onmousemove={woke} />

<main class:rest={!bar}>
  <canvas bind:this={canvas} class:lost={graphics !== "here"} ondblclick={() => toggleFull()}></canvas>
  {#if graphics === "gone"}
    <p class="broken">
      This machine's graphics stopped and have not come back. The visuals carry on here if they do; if they don't, close
      this window and open it again.
    </p>
  {:else if broken[style]}
    <p class="broken">This style would not start on this machine's graphics: {broken[style]}</p>
  {/if}
  <nav class:hidden={!bar} aria-label="Visuals">
    {#each STYLES as s (s.id)}
      <button class:on={style === s.id} aria-pressed={style === s.id} onclick={() => pick(s.id)}>{s.name}</button>
    {/each}
    <span class="gap"></span>
    <button onclick={() => toggleFull()} title="Full screen: double-click or {fullKey}; Esc leaves it">
      {full ? "Leave full screen" : "Full screen"}
    </button>
  </nav>
</main>

<style>
  :global(html),
  :global(body) {
    margin: 0;
    height: 100%;
    overflow: hidden;
    background: var(--ground);
  }
  main {
    position: fixed;
    inset: 0;
  }
  main.rest {
    cursor: none;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
  }
  /* A canvas whose graphics are lost is painted white, with a sad face. Clear
     rather than hidden, so a double-click on it still leaves full screen. */
  canvas.lost {
    opacity: 0;
  }
  nav {
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 12px;
    display: flex;
    gap: 6px;
    align-items: center;
    transition: opacity 400ms;
  }
  nav.hidden {
    opacity: 0;
    pointer-events: none;
  }
  .gap {
    flex: 1;
  }
  button {
    font: 12px var(--mono, ui-monospace, monospace);
    color: var(--text);
    background: color-mix(in srgb, var(--surface) 80%, transparent);
    border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
    border-radius: 4px;
    padding: 4px 10px;
    cursor: pointer;
  }
  button:hover,
  button.on {
    border-color: var(--accent);
    color: var(--accent);
  }
  .broken {
    position: absolute;
    inset: 40% 10% auto;
    color: var(--alert);
    font: 14px var(--mono, ui-monospace, monospace);
    text-align: center;
  }
</style>
