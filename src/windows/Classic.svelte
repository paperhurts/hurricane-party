<script lang="ts">
  import type { Snippet } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { emitTo, listen } from "@tauri-apps/api/event";
  import { applyTheme, colorsWorn, ownsColours, type ThemeName } from "../lib/theme";
  import { readout, type Readout, type RadarStatus } from "../lib/radar";
  import RadarBackdrop from "./RadarBackdrop.svelte";
  import { elementsOf, TOKENS, type Element, type Skin } from "../lib/skin";
  import type { LoadedSkin } from "../lib/skinsheet";
  import { windowNameOf } from "../lib/skins";
  import { dresser } from "../lib/wearing";
  import Sprite from "./Sprite.svelte";

  // Shared shell for the three classic 275px windows. They differ only in what
  // is inside them — the drag, seam and focus wiring is identical for all three
  // and belongs in one file. A window with real contents passes them as
  // children; one that has none yet shows the placeholder label.
  let {
    label,
    title,
    body = "",
    resizable = false,
    children,
    shade,
    binds = {},
    slots = {},
    onaction,
    onslide,
    onskin,
    onradar,
  }: {
    label: string;
    title: string;
    body?: string;
    /** Shows the corner grip. Only the playlist resizes (D30). */
    resizable?: boolean;
    children?: Snippet;
    /**
     * What the 275 x 14 strip shows while shaded (D60, D79). Rendered inside
     * the title bar, so the strip stays the one move handle and the
     * double-click that expands it; a window without one shows its name.
     */
    shade?: Snippet;
    /**
     * What this window is showing, by binding name (`skin.ts` BINDS): the
     * skin says where the clock goes and how it is drawn, the window says
     * what time it is.
     */
    binds?: Record<string, unknown>;
    /**
     * Content to place inside a named element's box. The skin positions it;
     * the window fills it. `vis` is how the analyser lands in whatever
     * rectangle the skin gave the visualizer.
     */
    slots?: Record<string, Snippet>;
    /** A button the shell does not own itself: transport, mostly. */
    onaction?: (action: string) => void;
    /** A slider moved, by binding name, 0..1 along its length. */
    onslide?: (bind: string, frac: number) => void;
    /** The skin this window is now wearing, each time one loads: the window
     * draws what the sheet cannot, and the analyser's ramp is the skin's. */
    onskin?: (skin: Skin, theme: ThemeName) => void;
    /** What the radar readout says while Cone is on, null otherwise (#85):
     * Main's windowshade strip carries the loop's age too. */
    onradar?: (r: Readout | null) => void;
  } = $props();

  // Each window is its own document, so each applies the theme itself. Cheap:
  // a handful of custom properties on :root, from design/tokens.json.
  applyTheme();

  /**
   * D101's one condition, which the shell owed the format until now: the
   * theme owns the app's palette, and **a skin whose art is `final` is the
   * exception**. Its pixels cannot be tinted, so the colours that sit beside
   * them are its own — the playlist's rows, the seam, every word these three
   * windows draw. That is what `PLEDIT.TXT` was read for (D101, #107); until
   * this ran, an imported skin's own colours were derived, written, validated
   * and never shown, and its rows wore Eyewall's cyan and magenta.
   *
   * A `mask` skin declares a palette that stays validated and ignored, which
   * is what lets one grey sheet wear whichever theme is on. Re-applying the
   * theme first is what makes switching back from an imported skin work.
   */
  // The theme the person picked (#147), read with every skin load so a
  // theme change and a skin change take one path.
  let theme = $state<ThemeName>("eyewall");

  function paintFrom(s: Skin) {
    applyTheme(theme);
    const worn = colorsWorn(s, theme);
    for (const t of TOKENS) {
      document.documentElement.style.setProperty(`--${t}`, worn[t]);
    }
  }

  type Side = "top" | "right" | "bottom" | "left";
  // null = no bond on that edge, true = live splitter, false = bonded but the
  // seam is a move handle (D35).
  type Edges = Record<Side, boolean | null>;

  const SIDES: Side[] = ["top", "right", "bottom", "left"];

  // Focus and seams are both group properties, so Rust owns both answers — only
  // Rust holds the bond graph. A window cannot work out on its own whether a
  // sibling being focused should light it up, or whether its bottom edge is
  // somebody else's top edge.
  type WmState = { edges: Edges; active: boolean; shaded: boolean; double: boolean };

  let active = $state(true);
  let shaded = $state(false);
  // 2x chrome (#47). Rust re-zooms the webview and re-lays the windows; this
  // only drives the toggle's label.
  let double = $state(false);
  let edges = $state<Edges>({ top: null, right: null, bottom: null, left: null });

  // The skin (#3, D73). Every window loads it itself, like the theme: three
  // documents, a few small sheets each. Until it arrives the window is its
  // `void` ground and nothing else; a skin that fails validation is refused
  // whole and logged, never half-drawn (skin-manifest.md), and the window
  // keeps the one it has (D225).
  let skin = $state<LoadedSkin | null>(null);
  let win = $derived(windowNameOf(label));
  const reloadSkin = dresser({
    paint: (s, t) => {
      theme = t;
      paintFrom(s);
      onskin?.(s, t);
    },
    wear: (s) => (skin = s),
    // A skin that will not load used to fall back in silence, which looks
    // exactly like nothing happening (#107). The library is the window with a
    // line to say it in. Three windows report the same failure; it shows one
    // notice.
    refused: (r) => {
      if (r.id !== "eyewall") emitTo("library", "skin:failed", r).catch(() => {});
    },
  });
  reloadSkin();
  // The sheet is chosen for the screen's pixel ratio, and that changes under
  // the window: the 2x toggle re-zooms the webview (D76) and a drag across a
  // DPI boundary re-scales it. A media query on the current ratio fires once
  // when it stops being true; re-arm it on the new one and load again.
  $effect(() => {
    let mq: MediaQueryList | null = null;
    const onChange = () => {
      reloadSkin();
      arm();
    };
    const arm = () => {
      mq?.removeEventListener("change", onChange);
      mq = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
      mq.addEventListener("change", onChange);
    };
    arm();
    return () => mq?.removeEventListener("change", onChange);
  });

  // The window's logical size, for the playlist's right-anchored and
  // stretched elements (D30). CSS px are logical px whatever the zoom (D76).
  let current = $state<[number, number]>([window.innerWidth, window.innerHeight]);
  $effect(() => {
    const onResize = () => (current = [window.innerWidth, window.innerHeight]);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  });

  // The glow toggle (#108, D100): a person's say over the halo a `glow:
  // renderer` skin gets. Saved in settings; every classic window asks at
  // mount and hears the change, so all three turn over together.
  let glowOn = $state(true);
  $effect(() => {
    invoke<boolean>("get_glow").then(
      (on) => (glowOn = on),
      () => {},
    );
    const subs = [
      listen<boolean>("chrome:glow", (e) => (glowOn = e.payload), {
        target: { kind: "WebviewWindow", label },
      }),
      // A skin the person picked or imported (#107): worn now, not at the
      // next launch.
      listen("skin:changed", () => reloadSkin(), { target: { kind: "WebviewWindow", label } }),
      // A theme the person picked (#147): the same reload, which reads it.
      listen("theme:changed", () => reloadSkin(), { target: { kind: "WebviewWindow", label } }),
    ];
    return () => {
      for (const s of subs) s.then((off) => off());
    };
  });

  let set = $derived(skin ? elementsOf(skin.skin, win, shaded) : null);
  // The interior starts under the title bar, and the title bar's height is
  // the skin's to say.
  let bodyTop = $derived.by(() => {
    const bar = set?.elements.find((e) => e.name === "titlebar");
    return bar && bar.type === "image" ? bar.rect[1] + bar.rect[3] : 14;
  });

  // A button's `action` is a name from the app's list (skin.ts ACTIONS). The
  // shell owns the four that are about the window itself; everything else is
  // the window's, and reaches it through `onaction`.
  function act(action: string | null) {
    switch (action) {
      case null:
        return;
      case "minimize":
        // #86, D86: minimise is Main's gesture and takes the whole group; a
        // satellite has no taskbar button to come back from (D59).
        invoke("wm_minimize");
        return;
      case "shade":
        toggleShade();
        return;
      case "zoom":
        toggleDouble();
        return;
      case "close":
        // D63: closing Main saves the layout and exits, and it is the app's
        // only way out. Rust closes the window rather than exiting here, so
        // this takes the one exit path the title bar's × always took.
        invoke("wm_close", { label });
        return;
      default:
        onaction?.(action);
    }
  }

  // A toggle shows its `on` art for the state it names: the 2x button while
  // the chrome is doubled, the shade button while the window is the strip
  // (its arrow points the way the window will go).
  function toggleOn(el: Element): boolean {
    if (el.type !== "toggle") return false;
    if (el.action === "zoom") return double;
    if (el.action === "shade") return shaded;
    return false;
  }

  // The window's own bindings, plus the one the shell always knows. A window
  // never has to pass its own name in.
  // Cone (#85, D135): the radar behind the chrome of a skin that wears the
  // theme. A skin with its own colours is its own art and keeps it.
  let cone = $derived(theme === "cone" && !!skin && !ownsColours(skin.skin));
  let radar = $state<RadarStatus | null>(null);
  let now = $state(Date.now());
  $effect(() => {
    if (!cone) return;
    // Each status is read against the clock as it is when it arrives. The
    // tick below only runs under Cone and stops while the machine sleeps, so
    // `now` may be hours old here, and frames newer than it would read as a
    // clock gone wrong (D208).
    const take = (s: RadarStatus) => {
      now = Date.now();
      radar = s;
    };
    invoke<RadarStatus>("get_radar").then(take, () => {});
    const sub = listen<RadarStatus>("radar:updated", (e) => take(e.payload), {
      target: { kind: "WebviewWindow", label },
    });
    // The age in the words moves on its own, fetch or no fetch.
    const tick = setInterval(() => (now = Date.now()), 20000);
    return () => {
      sub.then((off) => off());
      clearInterval(tick);
    };
  });
  let said = $derived(cone ? readout(radar, now) : null);
  $effect(() => onradar?.(said));

  // Main's title bar is where the loop says how old it is, always in view
  // (theme.md: "Age is always visible in the chrome, not buried in a
  // tooltip").
  let allBinds = $derived({
    windowTitle: said && label === "main" ? said.text : title,
    ...binds,
  });

  // The discharge (#9, theme.md): a bond that just broke blooms for ~120 ms
  // and is gone. Detected here, from the edge going from bonded to null in a
  // state push, so both windows of the broken bond flash their own side.
  // The seam element itself is gone the moment the edge is null, so the
  // bloom is its own element, kept just long enough to finish.
  let bloom = $state<Record<Side, boolean>>({ top: false, right: false, bottom: false, left: false });
  const bloomTimers: Partial<Record<Side, number>> = {};

  function absorb(s: WmState) {
    for (const side of SIDES) {
      if (edges[side] !== null && s.edges[side] === null) {
        bloom[side] = true;
        clearTimeout(bloomTimers[side]);
        bloomTimers[side] = window.setTimeout(() => (bloom[side] = false), 240);
      }
    }
    edges = s.edges;
    active = s.active;
    shaded = s.shaded;
    double = s.double;
  }

  // Which seam is being dragged as a splitter, so it can render as such.
  let dragSide = $state<Side | null>(null);

  function toggleDouble() {
    invoke("wm_set_double", { on: !double });
  }

  $effect(() => {
    // One event carrying the whole picture. Seams, focus and shade all derive
    // from the same locked state in Rust, so splitting them into separate
    // messages would only let this window hold two of them from different
    // moments.
    // Targeted at THIS window. A listener with no target receives every
    // emit, including the pushes Rust aims at the other two windows, and the
    // last of the three to arrive won: Main would end up wearing the
    // playlist's edges, with a seam on top and none on the bottom, after any
    // click. A targeted listener still receives global emits.
    const subs = [
      listen<WmState>("wm:state", (e) => absorb(e.payload), {
        target: { kind: "WebviewWindow", label },
      }),
    ];
    // Subscribe first, then ask. The push events fire when something changes,
    // and the first one is emitted during Rust setup -- long before this bundle
    // has loaded. Without the pull the seams simply never appear, and every
    // click on one falls through to the title bar underneath and moves the
    // group instead of resizing it.
    invoke<WmState | null>("wm_hello", { label }).then((s) => {
      if (s) absorb(s);
    });
    return () => {
      for (const s of subs) s.then((off) => off());
    };
  });

  // One frame in flight at a time. Rust reads the live cursor on every call, so
  // a skipped frame costs nothing — whereas letting the invokes queue would make
  // the windows trail further behind the pointer the longer the gesture ran.
  let pending = false;
  // Which gesture the seam actually gave us. A seam with no resizable neighbour
  // degrades to a group move rather than offering a splitter that does nothing.
  type Gesture = "splitter" | "move" | "resize" | "none";
  let gesture: Gesture = "none";
  // Which press the gesture belongs to (D191). Every start and end names
  // its press, so Rust starts nothing for a press whose end it has already
  // heard (invokes are separate requests, not ordered), and a reply from Rust
  // that arrives after its gesture ended, or after the next one began, is for
  // a gesture that is no longer this one and changes nothing. Numbered from a
  // random base so a reloaded window never reuses one Rust has seen ended.
  let lastSeq = Math.floor(Math.random() * 2 ** 31) * 1024;
  let currentSeq = 0;

  function frame(fn: () => Promise<unknown>) {
    if (pending) return;
    pending = true;
    fn().finally(() => {
      pending = false;
    });
  }

  // ---- title bar: always a group move ----

  // Capture on <html>, never on the element that was clicked, and never until
  // the pointer has actually moved.
  //
  // Two separate lessons, both learned the hard way.
  //
  // Capture is required at all because the cursor leaves the 275px window
  // almost immediately during a drag, and without it the move events stop
  // arriving the moment it does. But capture dies with the element holding it,
  // and these elements are Svelte-rendered — a `wm:state` push arriving
  // mid-gesture replaces the very seam strip the pointer is captured to, and
  // the drag goes silent with no error anywhere. <html> is outside Svelte's
  // control and cannot be re-rendered out from under a gesture.
  //
  // Taking capture on pointerdown then breaks double-click, because a captured
  // pointer retargets the derived click and dblclick events to the capture
  // element — so the title bar never sees the double-click that toggles shade.
  // Waiting for the first move fixes both: a click that never moves takes no
  // capture at all, and dblclick behaves normally.
  function arm(e: PointerEvent, begin: (seq: number) => void) {
    if (e.button !== 0) return;
    const root = document.documentElement;
    let started = false;
    const seq = ++lastSeq;
    currentSeq = seq;
    // Every press starts clean; an older press whose release never came keeps
    // its own kind in `mine` (D192).
    gesture = "none";
    dragSide = null;
    // The gesture this press got, kept here as well as in `gesture`: once a
    // newer press has begun, `gesture` is that press's (D192).
    let mine: Gesture = "none";

    // A move with the button up is a release that was lost, or one still to
    // come: WebKit on a Mac says which buttons are down now, not which were
    // when the pointer moved, so the last moves of a fast drag can say none.
    let late: ReturnType<typeof setTimeout> | undefined;
    let lateAt = 0;

    const detach = () => {
      clearTimeout(late);
      root.removeEventListener("pointermove", onMove);
      root.removeEventListener("pointerup", onUp);
      root.removeEventListener("pointercancel", onUp);
      root.removeEventListener("lostpointercapture", onLost);
    };
    const onMove = (ev: PointerEvent) => {
      // D192: a press whose release never came (Alt+Tab, before or after the
      // first move) leaves its listeners here. With the button up, or once a
      // newer press has begun, it is over: ended under its own press. Another
      // pointer's move (a pen hovering in range during a mouse drag) says
      // nothing about this one's button.
      if (currentSeq !== seq) {
        onUp();
        return;
      }
      if (ev.pointerId !== e.pointerId) return;
      if ((ev.buttons & 1) === 0) {
        lateAt ||= performance.now();
        late ??= setTimeout(() => onUp(), 1000);
        return;
      }
      if (!started) {
        started = true;
        root.setPointerCapture(e.pointerId);
        begin(seq);
      }
      mine = gesture;
      if (gesture === "splitter") frame(() => invoke("wm_splitter_move"));
      else if (gesture === "move") frame(() => invoke("wm_drag_move"));
      else if (gesture === "resize") frame(() => invoke("wm_resize_move"));
    };
    // `ev` is the release, when there is one: only a real release moves the
    // group to where the pointer let go (D192).
    const onUp = (ev?: PointerEvent) => {
      if (ev && ev.pointerId !== e.pointerId) return;
      detach();
      const release = ev?.type === "pointerup";
      if (!started) return; // a plain click: leave click/dblclick alone
      const current = currentSeq === seq;
      const kind = current ? gesture : mine;
      // Ended under its own press, so Rust ends it if it is still live and
      // leaves alone the newer press's if that one has begun.
      if (kind === "splitter") invoke("wm_splitter_end", { label, seq });
      else if (kind === "move") invoke("wm_drag_end", { label, seq, release, why: `${ev?.type ?? "no event"}${late ? `, ${Math.round(performance.now() - lateAt)} ms after a move with no button` : ""}` });
      else if (kind === "resize") invoke("wm_resize_end", { label, seq });
      // The shared state is the newer press's once there is one. Before
      // D192 a lost release's handler cleared it under the next press, whose
      // own release then sent no end at all.
      if (!current) return;
      gesture = "none";
      dragSide = null;
      // A reply still on its way is for a gesture that has ended.
      currentSeq = 0;
    };

    // The release can be lost (capture taken away by Alt+Tab or a system
    // dialog); <html> losing the capture ends the gesture as a release would.
    // Only <html>'s own: the event bubbles, and a child's capture changing
    // hands is not this gesture's.
    const onLost = (ev: PointerEvent) => {
      if (ev.target === root && ev.pointerId === e.pointerId) onUp();
    };

    root.addEventListener("pointermove", onMove);
    root.addEventListener("pointerup", onUp);
    root.addEventListener("pointercancel", onUp);
    root.addEventListener("lostpointercapture", onLost);
  }


  // ---- title bar: always a group move ----

  // Double-click, detected from pointerdown timing rather than from the DOM's
  // dblclick event.
  //
  // dblclick is a *derived* event, and it stops being generated here: raising
  // the group on the first click re-applies window ownership and z-order
  // through Win32, and WebView2 does not produce a dblclick across that. The
  // click events themselves arrive fine — both reach Rust — so the timing is
  // all that is actually needed, and reading it directly removes the
  // dependency on a synthesised event surviving a native window operation.
  //
  // Keyed per target so a click on the title bar followed by one on a seam is
  // never mistaken for a double-click on either.
  let lastTapAt = 0;
  let lastTapKey = "";

  function doubleTap(key: string): boolean {
    const now = Date.now();
    const hit = key === lastTapKey && now - lastTapAt < 400;
    // Reset on a hit so a triple-click is not read as two overlapping doubles.
    lastTapAt = hit ? 0 : now;
    lastTapKey = hit ? "" : key;
    return hit;
  }

  // What a press becomes, event by event (docs/spike-macos.md, first clicks).
  $effect(() => {
    const kinds = ["pointerdown", "pointerup", "pointercancel", "lostpointercapture", "mousedown", "mouseup", "click"];
    const say = (e: Event) => {
      const at = e.target instanceof Element ? `${e.target.tagName} ${e.target.getAttribute("title") ?? e.target.className}` : "";
      invoke("spike_say", { line: `event ${label} ${e.type} on ${at} at ${e.timeStamp.toFixed(0)}, focus ${document.hasFocus()}` });
    };
    for (const k of kinds) window.addEventListener(k, say, true);
    return () => kinds.forEach((k) => window.removeEventListener(k, say, true));
  });

  function titleDown(e: PointerEvent) {
    if (e.button === 0 && doubleTap("title")) {
      toggleShade();
      return;
    }
    // The drag measures from the press, not from the first move it waits for
    // (D182).
    if (e.button === 0) invoke("wm_press");
    arm(e, (seq) => {
      gesture = "move";
      invoke("wm_drag_start", { label, seq });
    });
  }

  // ---- seam: splitter, or a move handle where nothing can resize ----

  function seamDown(e: PointerEvent, side: Side) {
    if (edges[side] === null) return;
    if (e.button === 0 && doubleTap(`seam:${side}`)) {
      demagnetize(side);
      return;
    }
    // A seam that cannot resize is a move handle (D35), and a move measures
    // from the press (D182). Also replaces any press a title click left.
    if (e.button === 0) invoke("wm_press");
    arm(e, (seq) => {
      // Provisionally a move, so the frames arriving before Rust answers are
      // not dropped. Rust decides which it really is: a seam whose neighbours
      // cannot resize degrades to a group move (D35).
      gesture = "move";
      // Spelled out: after the assignment above TypeScript narrows `gesture`
      // to "move", and `typeof gesture` would carry that narrowing here.
      invoke<"splitter" | "move" | "none">("wm_seam_down", { label, edge: side, seq }).then((g) => {
        // D191: only for the gesture that asked. A late answer used to turn
        // a later grip or title drag into a splitter, whose end never came.
        if (seq === currentSeq && gesture !== "none") {
          gesture = g;
          if (g === "splitter") dragSide = side;
        }
      });
    });
  }

  // ---- corner grip: resize the free edges on the D30 grid ----

  // Which edges the grip can move. A bonded edge belongs to its seam.
  let gripAxes = $derived(
    !resizable || shaded
      ? "none"
      : edges.right === null && edges.bottom === null
        ? "both"
        : edges.right === null
          ? "w"
          : edges.bottom === null
            ? "h"
            : "none",
  );
  let gripCursor = $derived(
    gripAxes === "both" ? "nwse-resize" : gripAxes === "w" ? "ew-resize" : "ns-resize",
  );

  function gripDown(e: PointerEvent) {
    if (gripAxes === "none") return;
    // Stop it here: the chrome underneath would otherwise start a raise, and
    // the seam bands share this corner.
    e.stopPropagation();
    arm(e, (seq) => {
      // Provisionally a resize; Rust says no if there is nothing to resize.
      gesture = "resize";
      invoke<boolean>("wm_resize_start", { label, seq }).then((ok) => {
        if (!ok && seq === currentSeq && gesture === "resize") gesture = "none";
      });
    });
  }

  // D60. The seam already owns dblclick for demagnetize, and its 4px strip
  // stacks above the title bar, so the hit target decides which one fires.
  function toggleShade() {
    invoke("wm_toggle_shade", { label });
  }

  function demagnetize(side: Side) {
    if (edges[side] === null) return;
    invoke("wm_demagnetize", { label, edge: side });
  }

  // Belt and braces with the OS focus event: clicking a webview normally
  // activates its window, but the group has to raise even if it does not.
  function raise() {
    invoke("wm_focus", { label });
  }

  function cursorFor(side: Side): string {
    if (edges[side] === null) return "default";
    // D35: the cursor tells the truth. A splitter cursor appears only where a
    // neighbour can actually resize; everywhere else this is a move handle.
    if (!edges[side]) return "move";
    return side === "top" || side === "bottom" ? "ns-resize" : "ew-resize";
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="chrome"
  data-radar={said ? said.state : undefined}
  data-radar-warn={said?.warn && label === "main" ? "yes" : undefined}
  data-active={active}
  data-shaded={shaded}
  data-glow={glowOn ? "on" : "off"}
  onpointerdown={raise}
>
  {#if cone && !shaded}
    <!-- Cone's radar, under every sprite (#85). Not in the 14 px strip, which
         says the loop's age instead. -->
    <RadarBackdrop status={radar} window={win} warn={!!said?.warn} />
  {/if}
  {#if skin && set}
    <!-- The chrome, element by element in the manifest's order, which is the
         z-order: the frame first. The title bar is the one move handle (D35)
         and keeps the double-tap that toggles shade (D60); a button on it
         stops the pointerdown, so a click there is neither. The windowshade
         snippet (D79) renders where the title would, so the strip stays the
         move handle around it. -->
    {#each set.elements as el (el.name)}
      {@const common = { el, skin, base: set.size, current, binds: allBinds, glowing: glowOn }}
      {#if el.type === "image" && el.role === "drag"}
        <Sprite {...common} onpointerdown={titleDown} />
      {:else if el.type === "button" || el.type === "toggle"}
        <Sprite {...common} on={toggleOn(el)} onclick={() => act(el.action)} />
      {:else if el.type === "text" && el.bind === "windowTitle" && shaded && shade}
        <Sprite {...common} slot={shade} />
      {:else if el.type === "slider"}
        <Sprite {...common} onslide={(f) => el.bind && onslide?.(el.bind, f)} />
      {:else}
        <Sprite {...common} slot={Object.hasOwn(slots, el.name) ? slots[el.name] : undefined} />
      {/if}
    {/each}
  {/if}
  {#if children || body}
    <div class="body" style:top="{bodyTop}px">
      {#if children}
        {@render children()}
      {:else}
        <span class="placeholder">{body}</span>
      {/if}
    </div>
  {/if}

  {#each SIDES as side (side)}
    {#if edges[side] !== null}
      <!-- The grab band sits *inside* the window. Two bonded windows are
           flush, so there is no gap between them to put a handle in — each
           side contributes half the band. -->
      <div
        class="seam {side}"
        class:live={edges[side] === true}
        class:dragging={dragSide === side}
        style:cursor={cursorFor(side)}
        onpointerdown={(e) => seamDown(e, side)}
      ></div>
    {/if}
    {#if bloom[side]}
      <div class="discharge {side}"></div>
    {/if}
  {/each}

  {#if gripAxes !== "none"}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="grip" style:cursor={gripCursor} onpointerdown={gripDown} title="Resize"></div>
  {/if}
</div>
