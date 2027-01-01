<script lang="ts">
  // The Main window owns playback. The <audio> element and the Web Audio graph
  // (D5) live here, so the analyser reads the sound that is actually coming
  // out; the library window is a remote that says "play this" and mirrors what
  // is playing. Transport arriving from the control pipe lands here too.
  import { invoke } from "@tauri-apps/api/core";
  import { mediaSrc } from "../lib/media";
  import {
    anewAtPause,
    askSays,
    betterAnew,
    canPlay,
    fileSays,
    hasBegun,
    landsLikeASeek,
    looked,
    playAsks,
    playRefusal,
    playStep,
    stripSays,
    toggleStep,
    trackSays,
    trackShows,
    type Handed,
    type PlayState,
    type Shown,
    type TrackFile,
  } from "../lib/player";
  import { engineFacts, WHOLE } from "../lib/engine";
  import { holdKeys } from "../lib/mediakeys";
  import { byTimer, byWorker } from "../lib/ticks";
  import { emit, emitTo, listen } from "@tauri-apps/api/event";
  import Classic from "./Classic.svelte";
  import SpectrumBars from "./SpectrumBars.svelte";
  import Oscilloscope from "./Oscilloscope.svelte";
  import Kaleidoscope from "./Kaleidoscope.svelte";
  import { untrack } from "svelte";
  import { AudioGraph, clampVolume } from "../lib/audio";
  import { scrolls } from "../lib/fitline";
  import { sourceFromAnalyser, VizCapture, type Demand } from "../lib/vizstream";
  import { loadEq, type EqState } from "../lib/eq";
  import { kaleidoscopeFor, rampWorn, viscolor, visualizerFor } from "../lib/theme";
  import { HUE_PERIOD_S } from "../lib/kaleidoscope";
  import type { Readout } from "../lib/radar";
  import { loadVisMode, nextVisMode, saveVisMode, type VisMode } from "../lib/vis";
  // The cooler capybara's home (#62): the display, while a file cannot be
  // opened. The analyser has nothing to draw then, and he has a drink.
  import cooler from "../assets/capybara-cooler.png";

  type Track = {
    id: number;
    title: string;
    uploader: string | null;
    duration_s: number | null;
    path: string;
    kind: string;
    /** The person pressed play on this row: Main may come forward (#191). */
    raise?: boolean;
  };

  // What this system's web view leaves to this page (D258).
  let engine = $state(WHOLE);
  const facts = engineFacts().then((e) => (engine = e));

  let audio: HTMLAudioElement;
  let graph: AudioGraph | null = null;
  let analyser = $state<AnalyserNode | null>(null);
  // The viz channel's source (control-api.md). Rust says when and how fast;
  // this reads the graph's unsmoothed tap and ships bytes, not JSON.
  const viz = new VizCapture(
    (bins, headers) => invoke("viz_frame", bins, { headers }),
    undefined,
    undefined,
    (tick, ms) => (engine.slows_hidden ? byWorker() : byTimer)(tick, ms),
  );
  // The analyser's ramp is the skin's, and the theme's until one is worn
  // (D101): `VISCOLOR.TXT` is read at import for this, and an imported skin
  // that brings a green-on-black ramp should not draw Eyewall's radar.
  let palette = $state(viscolor("eyewall"));
  // The pipe's `palette_changed` (#183): Rust hears the ramp drawn here, on
  // mount and whenever a skin or a theme changes it, and tells clients when
  // it differs. Purricane's is its base ramp, not the kaleidoscope's drift.
  $effect(() => {
    invoke("report_palette", { viscolor: $state.snapshot(palette) }).catch(() => {});
  });
  // What draws in the bars' place, and in which colours (#147): the theme's
  // analyser for a skin that wears the theme, Purricane's kaleidoscope among
  // them, and the skin's own for a skin with its own colours.
  let component = $state("spectrum-bars");
  let kaleido = $state(kaleidoscopeFor("eyewall"));
  // Calm: the kaleidoscope still (#147). The library holds the switch, and
  // Purricane's Main a pill for it (D132).
  let calm = $state(false);
  // What Cone's radar readout says while it is on (#85), for the strip.
  let radarSaid = $state<Readout | null>(null);
  // The six or eight segments a person picked on Purricane's Main (D132);
  // null until they pick, and the theme's number until then.
  let segments = $state<6 | 8 | null>(null);
  // The OS's reduced motion, which stills the kaleidoscope whatever calm says;
  // here only so Main's words for what it is doing tell the truth.
  let reduced = $state(false);
  $effect(() => {
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    reduced = mq.matches;
    const on = () => (reduced = mq.matches);
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  });
  // The EQ window owns the sliders and the saved copy; this is the applied
  // copy. Same saved state at mount, then live updates over eq:set.
  let eq: EqState = loadEq(localStorage);

  // Click the display to cycle bars, scope, off, as the classic did (D20:
  // the visualizer is a swappable component; the theme names the default).
  let visMode = $state<VisMode>(loadVisMode(localStorage));
  function cycleVis() {
    visMode = nextVisMode(visMode);
    saveVisMode(localStorage, visMode);
  }

  let track = $state<Track | null>(null);
  // `shown` is what this window's display reads of the track: what the track
  // last said of itself (`show`, D214), so it follows the element once it
  // has begun to play the track, not when it is asked to, and holds what it
  // read while the element opens one. `stopped` is the transport's own state,
  // because a paused track and a stopped one both have the element paused; it
  // is set at the ask, where the display is not.
  let shown = $state<Shown>("none");
  let playing = $derived(shown === "playing");
  let stopped = $state(true);
  // The track whose file the element was last handed, and whether the
  // element has begun to play it (`looked`). Not `track`: between taking a
  // track and handing its file over, the element still holds the last one.
  let handed: Handed | null = null;
  // Whether the track is meant to play: what was asked for last, and not what
  // the engine did since. Its pause as the computer sleeps leaves it so.
  let wanted = false;
  // Where the element plays it from, for loading it anew (`goTo`).
  let source: string | null = null;
  let pos = $state(0);
  let dur = $state(0);
  let vol = $state(1);
  let error = $state<string | null>(null);
  // The disk says that the file has gone (D259), the one case where "remove
  // it" is the right offer (#78).
  let missing = $state(false);

  // Main is the one transport (D81). When the video window is the thing
  // playing, Rust mirrors its state here as `player:current` (the same state
  // the pipe's `status` reports, D70), and this window's clock, title, tags,
  // seek bar, volume and buttons follow it. `remote` is that mirror while the
  // video is the transport, and null while the track here is.
  type Remote = {
    state: string;
    kind: string;
    title?: string | null;
    uploader?: string | null;
    duration_s?: number | null;
    pos_s?: number | null;
    volume: number;
  };
  let remote = $state<Remote | null>(null);
  function absorbCurrent(s: Remote) {
    remote = s.kind === "video" ? s : null;
  }

  const mmss = (s: number) =>
    `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
  const nameOf = (t: { title?: string | null; uploader?: string | null } | null) =>
    t?.title ? (t.uploader ? `${t.uploader} — ${t.title}` : t.title) : "hurricane-party";

  // What the window shows: the video's state while it is the transport, this
  // element's otherwise. Everything below the fold reads these, never the raw
  // audio state directly.
  let uiPlaying = $derived(remote ? remote.state === "playing" : playing);
  let uiPaused = $derived(remote ? remote.state === "paused" : shown === "paused");
  let uiStopped = $derived(remote ? remote.state === "stopped" : shown === "stopped");
  let uiPos = $derived(remote ? (remote.pos_s ?? 0) : pos);
  let uiDur = $derived(remote ? (remote.duration_s ?? 0) : dur);
  let uiVol = $derived(remote ? remote.volume : vol);
  let elapsed = $derived(mmss(uiPos));
  let title = $derived(remote ? nameOf(remote) : nameOf(track));
  // What the strip says is wrong, said only of what has the channel (D214).
  // `error` is this window's track's or its engine's, and waits while a
  // video is the transport: the strip, the mini-player's line and the
  // picture beside them read this, never `error` itself.
  let wrong = $derived(stripSays(error, !!remote));
  // Scroll only when there is something to scroll and something happening.
  // The shade's line is narrower: three buttons and the clock share it. So it
  // is measured (D284), as the other lines are (D278), and again when the room
  // changes: the clock grows a digit, the radar's age comes and goes.
  let shadeLine = $state<HTMLElement>();
  let shadeName = $state<HTMLElement>();
  let shadeOver = $state(false);
  let shadeMarquee = $derived(uiPlaying && shadeOver);
  /** The title `shadeOver` is about. */
  let shadeSaid = "";
  $effect(() => {
    const said = title;
    const line = shadeLine;
    const name = shadeName;
    if (!line || !name) return;
    // It says the size it finds as well as each new one, so this is the first
    // measurement too.
    const watch = new ResizeObserver(() => {
      const already = shadeOver && shadeSaid === said;
      shadeOver = scrolls(name.getBoundingClientRect().width, line.getBoundingClientRect().width, already);
      shadeSaid = said;
    });
    watch.observe(line);
    return () => watch.disconnect();
  });
  // A control in the title strip: neither a drag nor a double-tap (Classic).
  const eat = (e: Event) => e.stopPropagation();

  // Built on first play rather than at mount: an AudioContext made before any
  // gesture starts suspended, and resume() is the same call either way.
  function ensureGraph() {
    if (!graph) {
      graph = new AudioGraph(audio, vol);
      graph.applyEq(eq);
      analyser = graph.analyser;
      viz.source = sourceFromAnalyser(graph.stream);
    }
    graph.resume().catch((e) => (error = `Audio engine: ${String(e)}`));
    // A resume the browser refuses (no gesture in this document yet) leaves
    // the promise pending rather than rejecting it, so the context has to be
    // asked directly. Say so instead of playing silence.
    setTimeout(() => {
      if (graph && graph.ctx.state !== "running" && !audio.paused) {
        error = "Audio engine is suspended. Click Play in this window once.";
      }
    }, 400);
  }

  async function load(t: Track) {
    error = null;
    missing = false;
    // Re-clicking the track already loaded is "play", not "start over" (the
    // same rule the video window keeps, D68). One that failed to open is not
    // loaded: asked for again it is opened again, from the row as it is now,
    // since its file may have moved with its drive (D143).
    if (playStep(track?.id === t.id, stopped, !!audio.error) === "resume") {
      await play();
      return;
    }
    track = t;
    stopped = false;
    pos = 0;
    dur = t.duration_s ?? 0;
    // Come forward so the person sees it start, without taking their focus,
    // but only when they pressed play on that row. A track ending into the
    // next, Next, the tray and the pipe leave the windows where they are,
    // and a minimised group stays minimised whatever asked (#191, D152).
    if (t.raise) invoke("wm_raise", { label: "main" }).catch(() => {});
    ensureGraph();
    const url = await mediaSrc(t.path);
    audio.src = url;
    // The element holds this track's file from here, and has not begun it.
    handed = { id: t.id, begun: false };
    source = url;
    // A place asked of a file that had yet to open is the element's, and not
    // that file's: it would be this one's start.
    if (engine.anew_on_pause) audio.currentTime = 0;
    // One transport (D69): starting a track pauses a video that is playing.
    // Nothing resumes it; the video window stays on its paused frame.
    emitTo("video", "hp://pause").catch(() => {});
    await play();
    tell();
  }

  async function play() {
    // A standing start, nothing loaded or stopped, is the library's call
    // (#116, D97): it knows the list showing and the row the playlist window
    // points at, and answers by loading one, which is the stopped track again
    // when nothing was picked. Stopped used to replay the loaded track here,
    // so a row clicked after Stop was never heard from. Main is the one
    // transport (D81), so its Play, the strip's and the pipe's all reach this.
    //
    // A track that failed to open is the library's call too. Play here, the
    // strip's, the pipe's and the toggle from its row all used to be refused
    // by the element without a word. The element cannot be asked to read its
    // source again: that is the path Main was handed before the failure, and
    // the file is somewhere else once its drive is back under another letter
    // (D143). The library holds the row as it is now, and answers one of
    // three ways (D209): with a load; or by saying the drive is still out,
    // sending nothing; or, when the row has gone from the library since,
    // with `player:removed`, on which this window lets go of the track as it
    // does for a removal, and the next Play is a standing start.
    const ask = playAsks(playStep(!!track, stopped, !!audio.error));
    if (ask) {
      emitTo("library", ask, track?.id ?? null).catch(() => {});
      // What the strip says was true when the open failed. The drive may
      // have gone since, and then it is the drive to name, with no remove.
      if (ask === "player:reopen" && track) askFile(track.id);
      return;
    }
    stopped = false;
    // The element holds no error here, so what the strip says is the
    // engine's, or a refusal's, from an earlier press. This press is the
    // retry: if it fails too, it says so again. Left standing, "Click Play in
    // this window once" outlived the click.
    error = null;
    ensureGraph();
    // A track that has not begun takes the channel from a video here, at the
    // ask, read as paused until it plays (`askSays`, D214).
    handed = looked(handed, audio.readyState);
    const started = askSays(track?.id ?? null, handed);
    if (started) report(started, true);
    wanted = true;
    // One that has ended begins again, which is a seek to its start.
    if (audio.ended && engine.anew_on_seek) goTo(0);
    await audio.play().catch(refused);
    push();
  }

  /** What to say of a `play()` that was refused. */
  function refused(e: unknown) {
    // The element's own verdict (onError: "can't open this file") is the
    // specific one, and it is racing this rejection for the same strip. When
    // the element holds an error, it has said or is about to say what went
    // wrong; this generic line is for the refusals that never reach it. And
    // a play() that a newer load or a pause overtook is no refusal at all:
    // said here, it landed after that load had cleared the strip and sat
    // over the next track for as long as it played.
    const said = playRefusal(e, !!audio.error);
    if (said) error = said;
  }

  /**
   * Put the track at `at` seconds, playing or paused as it was.
   *
   * On macOS 27 what follows a seek is old sound, unless the file is loaded
   * anew at the new place (`Engine.anew_on_seek`, D258). One still opening
   * only has its place changed, so a drag along the seek bar loads it as
   * often as it opens and not at every step.
   *
   * Says whether it loaded the file anew.
   */
  function goTo(at: number): boolean {
    const can = engine.anew_on_seek && landsLikeASeek(track?.path ?? "", at);
    if (!can || !source || audio.error || audio.readyState === 0) {
      audio.currentTime = at;
      return false;
    }
    const on = !audio.paused;
    loadAnew(source, at);
    // In this same turn, so nobody hears of a pause: the element is asked to
    // play before any of its events arrive.
    if (on) audio.play().catch(refused);
    return true;
  }

  /** `handed` stays as it is: this is the track that has begun, not a new one (D214). */
  function loadAnew(url: string, at: number) {
    audio.src = url;
    audio.currentTime = at;
  }

  /**
   * On a Mac what follows a pause skips some of the track, or on macOS 27
   * plays old sound first. Loaded anew here, where it stands, the track goes
   * on from here (`Engine.anew_on_pause`, D258), if its kind lets it
   * (`betterAnew`).
   *
   * Only at a pause that was asked for, and so not in `onpause`: WebKit
   * pauses the element itself as the computer goes to sleep and plays it
   * again once it wakes, which it would not do for a file loaded since.
   */
  function pause() {
    const on = !audio.paused;
    wanted = false;
    audio.pause();
    const anew = engine.anew_on_pause && betterAnew(track?.path ?? "", dur, engine.anew_on_seek);
    if (on && anew && source && anewAtPause(audio, hasBegun(track?.id ?? null, handed))) {
      loadAnew(source, audio.currentTime);
      // Taking a file, the element drops the `pause` it was about to send.
      wentQuiet();
      return;
    }
    push();
  }

  function wentQuiet() {
    graph?.idle();
    heard();
  }

  /**
   * Play / Pause as one press: the mini-player's button, the track's own
   * row in the library, the tray's and the pipe's `toggle`. It goes by what
   * the track reads after a look at the element (`toggleStep`, D214), the
   * word the mini-player's button and the row's are labelled from, and not
   * by the element's `paused`, which is false from the moment a track is
   * asked to play: while one opened under a button that said Play, the
   * press paused it, and it never sounded.
   */
  function toggle() {
    show();
    if (toggleStep(shown) === "pause") pause();
    else play();
  }

  function stop() {
    const on = !audio.paused;
    wanted = false;
    audio.pause();
    const loaded = goTo(0);
    pos = 0;
    stopped = true;
    show();
    push();
    // The element's `pause` was dropped with the file it was about.
    if (on && loaded) wentQuiet();
  }

  // The play order lives with the library, which knows which list is showing.
  function step(delta: number) {
    emitTo("library", "player:step", delta).catch(() => {});
  }

  function seekTo(frac: number) {
    if (dur <= 0) return;
    goTo(frac * dur);
    pos = audio.currentTime;
    push();
  }

  function setVol(frac: number) {
    vol = clampVolume(frac);
    // The graph's gain, not the element's volume, which WebKitGTK does not
    // apply through the graph (#267). Before the first play there is no
    // graph, and `ensureGraph` builds it at `vol`.
    graph?.setVolume(vol);
    push();
  }

  // The buttons, seek bar and volume act on whatever is playing (D81). With
  // the video as the transport they go through Rust's router, the same one
  // the pipe uses, so a press here and a `pause` over the pipe are the same
  // thing; otherwise they act on the element here directly.
  function remoteCmd(cmd: string, arg?: number) {
    invoke("transport", { cmd, arg: arg ?? null }).catch(() => {});
  }
  const uiPlay = () => (remote ? remoteCmd("play") : play());
  const uiPause = () => (remote ? remoteCmd("pause") : pause());
  const uiToggle = () => (remote ? remoteCmd("toggle") : toggle());
  const uiStop = () => (remote ? remoteCmd("stop") : stop());
  const uiSeek = (frac: number) =>
    remote ? remoteCmd("seek", frac * (remote.duration_s ?? 0)) : seekTo(frac);
  const uiVolume = (frac: number) => (remote ? remoteCmd("volume", frac) : setVol(frac));

  /**
   * What Main says of its track right now, or null while the element is
   * still opening it (`trackSays`, D214). Everything Main says of playing,
   * to the channel (`push`), to the other windows (`tell`) and on its own
   * display (`show`), is this, so none of them says a track is playing
   * before its element has begun to play it.
   */
  function says(): PlayState | null {
    handed = looked(handed, audio.readyState);
    return trackSays(track?.id ?? null, stopped, audio.paused, !!audio.error, handed);
  }

  /**
   * The display takes the track's word as it stands now, and keeps what it
   * read while the track has none (`trackShows`). Called wherever the track
   * may have something new to say; taking a track is not one of them, so
   * the tags stay as they were until its element answers.
   */
  function show() {
    shown = trackShows(track?.id ?? null, says(), shown);
  }

  /**
   * The element has something to say about playing: it was asked to, it
   * can, it is. Take its word as it stands now, show it and pass it on. A
   * track resumed has begun, and is playing the moment it is asked; one just
   * handed over is playing when the element has opened it. Until then the
   * display stays as it was, and so does the channel while the track has it,
   * so one that will not open is never playing, and from one track to the
   * next there is no pause on the way in.
   */
  function heard() {
    show();
    push();
    tell();
  }

  /**
   * Tell every window which track Main holds, and whether it is playing, so
   * the library's and the playlist's rows can light up. The track is told at
   * once, playing or not: the EQ window brings that track's own EQ (#121),
   * and should have it before the sound starts.
   */
  function tell() {
    emit("player:now", { id: track?.id ?? null, playing: says() === "playing" }).catch(() => {});
  }

  /**
   * Mirror into Rust so the control channel answers `status` truthfully.
   * Nothing is said while the element is still opening the track.
   */
  function push() {
    const state = says();
    if (state) report(state);
  }

  /**
   * The report itself. `started` goes with the one made as a track that has
   * not begun is asked to play (`askSays`): on it the mirror gives the track
   * the channel a video has, and hears nothing if the track has it already
   * (D214).
   */
  function report(state: PlayState, started = false) {
    invoke("report_state", {
      state: {
        state,
        kind: "audio",
        media_id: track?.id ?? null,
        title: track?.title ?? null,
        uploader: track?.uploader ?? null,
        duration_s: dur > 0 ? dur : null,
        pos_s: pos,
        volume: vol,
      },
      started,
    }).catch(() => {});
  }

  // A file that has gone missing used to play as silence with no message (#43).
  // The element does say so, in the error event; it just has to be listened to.
  function onError() {
    // Letting go of a track (unload) empties the element, and an empty
    // element has nothing to fail on.
    if (!track) return;
    const code = audio.error?.code;
    const unopened = code === MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED;
    missing = false;
    error = unopened
      ? fileSays(null, "file").said
      : `Playback failed (${audio.error?.message || code || "unknown"})`;
    // An element that failed is paused here, not left to the engine. Nothing
    // in the spec pauses it: Edge does, for an element in the document, a
    // moment after this event, and one outside a document stays `paused ===
    // false` for good. The toggle read `paused` when this was written, and
    // left as it was a failed track toggled to a silent pause where it
    // should be tried again. It goes by what the track says now
    // (`toggleStep`, D214), which is paused for a failed element either way;
    // the element is paused all the same, so that `paused` is true of a
    // track that makes no sound for whatever else reads it, and its `pause`
    // event tells the graph to let go of the device (#88).
    wanted = false;
    audio.pause();
    // Paused, with whatever the channel is: a track that failed before it
    // began took it when it was started (`askSays`, D214), so Play is the
    // retry (D209); one the person has left for a video since takes nothing
    // back by failing late.
    heard();
    // The library is where the click came from and where the row is; it
    // says the same, with the way out beside it (#78).
    if (unopened) {
      emitTo("library", "player:missing", { id: track.id, title: track.title }).catch(() => {});
      askFile(track.id);
    }
  }

  /**
   * What became of the file that would not open (D259): gone, away with its
   * drive (D143), or there and not to be played here. The disk can take its
   * time, so the answer is for the failure it was asked about: not for
   * another track, nor for this one once it is opened again.
   */
  function askFile(id: number) {
    invoke<TrackFile | null>("track_file", { id })
      .then((file) => {
        if (!file || track?.id !== id || !audio.error) return;
        ({ said: error, remove: missing } = fileSays(file, "file"));
      })
      .catch(() => {});
  }

  /** Let go of the track: the library removed it (#78), here or from its own window. */
  function unload() {
    wanted = false;
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
    handed = null;
    source = null;
    track = null;
    error = null;
    missing = false;
    stopped = true;
    pos = 0;
    dur = 0;
    heard();
  }

  function removeMissing() {
    if (!track) return;
    const id = track.id;
    // The drive is asked first, and another track may be on by the time it
    // has answered (D218): that one is not let go of.
    invoke("remove_from_library", { id })
      .then(() => track?.id === id && unload())
      .catch((e) => track?.id === id && (error = String(e)));
  }

  $effect(() => {
    // Say "stopped, volume 1" up front: until the first play nobody has
    // reported anything, and `status` over the pipe answered with blanks.
    // Untracked: push() reads pos, vol and the rest, and without this the
    // effect re-ran on every timeupdate, tearing down and re-subscribing
    // every listener below four times a second. timeupdate pushes itself.
    untrack(push);
    // What the channel says is playing (D81): pulled once here, pushed on
    // every change after. A reload of this window while a video plays must
    // come back showing the video, not a blank clock.
    invoke<Remote>("transport_state").then(absorbCurrent).catch(() => {});
    invoke<boolean>("get_calm").then((on) => (calm = on)).catch(() => {});
    invoke<number | null>("get_segments")
      .then((n) => (segments = n === 6 || n === 8 ? n : null))
      .catch(() => {});
    const subs = [
      listen<Remote>("player:current", (e) => absorbCurrent(e.payload), {
        target: { kind: "WebviewWindow", label: "main" },
      }),
      listen<Track>("player:load", (e) => load(e.payload)),
      // The library removed a row (#78), or was handed back a track whose row
      // had already gone (D209); if it is the one loaded here, let go.
      listen<number>("player:removed", (e) => {
        if (track?.id === e.payload) unload();
      }, { target: { kind: "WebviewWindow", label: "main" } }),
      // The library opened a video (D69), or clicked the row that is playing.
      listen("player:pause", () => pause()),
      listen("player:toggle", () => toggle()),
      listen<EqState>("eq:set", (e) => {
        eq = e.payload;
        graph?.applyEq(eq);
      }),
      // The EQ window follows the track Main holds, for its own EQ (#121),
      // and asks once when it opens.
      listen("eq:hello", () => tell(), { target: { kind: "WebviewWindow", label: "main" } }),
      listen<boolean>("vis:calm", (e) => (calm = e.payload), { target: { kind: "WebviewWindow", label: "main" } }),
      listen<number>("vis:segments", (e) => (segments = e.payload === 8 ? 8 : 6), {
        target: { kind: "WebviewWindow", label: "main" },
      }),
      // Targeted at this window: Rust routes a transport command to whichever
      // window is the transport (D70), and a listener with no target would
      // also receive the ones aimed at the video window.
      listen<{ cmd: string; arg: unknown }>(
        "control-command",
        (e) => {
          const { cmd, arg } = e.payload;
          if (cmd === "play") play();
          else if (cmd === "pause") pause();
          else if (cmd === "toggle") toggle();
          else if (cmd === "stop") stop();
          else if (cmd === "next") step(1);
          else if (cmd === "prev") step(-1);
          else if (cmd === "seek") {
            goTo(Number(arg) || 0);
            pos = audio.currentTime;
            push();
          } else if (cmd === "volume") setVol(Number(arg));
        },
        { target: { kind: "WebviewWindow", label: "main" } },
      ),
    ];
    return () => {
      for (const s of subs) s.then((off) => off());
    };
  });

  // The media keys, where they come to the page, and what the system shows
  // beside them (D260).
  $effect(() => {
    if (engine.keys_to_page) return holdKeys(navigator.mediaSession);
  });

  // The viz channel's source loop follows Rust's demand. Its own effect,
  // reading no state, so nothing in this window can restart the timer: a
  // restart defers the next frame by a whole period, and that showed up as a
  // 67 ms gap four times a second when it lived in the effect above.
  $effect(() => {
    // Ask whether a rig is already listening: a reload of this window must
    // not silently end a stream Rust still has subscribers for.
    // After the engine's facts, which say what the ticks are to come from.
    facts
      .then(() => invoke<Demand>("viz_demand"))
      .then((d) => viz.apply(d))
      .catch(() => {});
    const off = listen<Demand>("viz:capture", (e) => facts.then(() => viz.apply(e.payload)));
    return () => {
      viz.stop();
      off.then((f) => f());
    };
  });

  // The clip check (D21): while sound plays, look at each block that reached
  // the analyser and tell the EQ window when one went past the ceiling.
  // Rate-limited so a sustained clip is a few events a second, not sixty.
  let clipBuf: Float32Array<ArrayBuffer> | null = null;
  let clipRaf = 0;
  let lastClipAt = 0;

  function clipLoop() {
    clipRaf = 0;
    if (!graph || !playing) return;
    clipBuf ??= new Float32Array(graph.analyser.fftSize);
    if (graph.clipping(clipBuf)) {
      const now = performance.now();
      if (now - lastClipAt > 120) {
        lastClipAt = now;
        emitTo("eq", "eq:clip", true).catch(() => {});
      }
    }
    clipRaf = requestAnimationFrame(clipLoop);
  }

  $effect(() => {
    if (playing && !clipRaf) clipRaf = requestAnimationFrame(clipLoop);
    return () => {
      if (clipRaf) cancelAnimationFrame(clipRaf);
      clipRaf = 0;
    };
  });

  // ---- what the skin draws (#3) ----
  //
  // The manifest says where the clock, the tags, the seek bar and the
  // transport are and how they are drawn; this window says what they read.
  // Nothing below knows a pixel.
  //
  // A classic skin puts four more controls here than Eyewall does: SHUFFLE,
  // REPEAT, EQ and PL (D109). The first two are the library's to own (D74),
  // exactly as the playlist window's pair are; the last two show and hide a
  // window. Eyewall draws none of them, which is why they sat dead until a
  // `.wsz` drew them.
  let shuffle = $state(false);
  let repeat = $state<"off" | "all" | "one">("off");
  let eqOpen = $state(true);
  let plOpen = $state(true);

  $effect(() => {
    const subs = [
      listen<{ shuffle: boolean; repeat: "off" | "all" | "one" }>("play:mode", (e) => {
        shuffle = e.payload.shuffle;
        repeat = e.payload.repeat;
      }),
      // By these buttons, or from a Mac's menu bar (D276).
      listen<{ label: string; on: boolean }>(
        "window:switched",
        ({ payload: { label, on } }) => (label === "eq" ? (eqOpen = on) : (plOpen = on)),
        { target: { kind: "WebviewWindow", label: "main" } },
      ),
    ];
    // The library's first broadcast may have gone out before this window had a
    // listener (D67), and a push it missed is a push it never gets.
    emit("play:hello").catch(() => {});
    // A switch before this window was listening is one it never heard of. A
    // satellite that was hidden before a reload must come back drawn as hidden.
    invoke<boolean>("wm_switched_on", { label: "eq" }).then((v) => (eqOpen = v)).catch(() => {});
    invoke<boolean>("wm_switched_on", { label: "playlist" }).then((v) => (plOpen = v)).catch(() => {});
    return () => {
      for (const s of subs) s.then((off) => off());
    };
  });
  let playState = $derived(
    uiPlaying ? "playing" : uiPaused ? "paused" : uiStopped ? "stopped" : "none",
  );
  let binds = $derived({
    elapsed,
    // The same time in halves, for a clock drawn as four glyphs with the
    // colon painted into the window behind them (D104). Minutes are padded
    // with a blank, seconds with a zero, as the classic did.
    elapsedMinutes: String(Math.floor(uiPos / 60)).padStart(2, " "),
    elapsedSeconds: String(Math.floor(uiPos % 60)).padStart(2, "0"),
    // The strip is the one line the window has, so the error takes it (#43).
    trackTitle: wrong ?? title,
    position: uiDur > 0 ? uiPos / uiDur : 0,
    volume: uiVol,
    volumePercent: Math.round(uiVol * 100),
    playState,
    // The same words the playlist's own pair read, so one skin can draw the
    // switches wherever it likes and they say the same thing (D109).
    shuffle: shuffle ? "on" : "off",
    repeatOn: repeat === "off" ? "off" : "on",
    repeatLabel: repeat === "one" ? "1x" : repeat === "all" ? "ALL" : "REP",
    eqOpen: eqOpen ? "on" : "off",
    plOpen: plOpen ? "on" : "off",
    // The kaleidoscope's, for Purricane's pills and the words under them.
    calm: calm ? "on" : "off",
    segments: String(segments ?? kaleido.segments),
    visMotion: calm || reduced ? "STATIC MANDALA" : `HUE DRIFT ${HUE_PERIOD_S}s`,
  });

  function action(name: string) {
    if (name === "prev") step(-1);
    else if (name === "next") step(1);
    else if (name === "play") uiPlay();
    else if (name === "pause") uiPause();
    else if (name === "stop") uiStop();
    // The library owns the order (D74); these only ask, and the buttons light
    // from what it says back over `play:mode`.
    else if (name === "shuffle") emitTo("library", "play:shuffle").catch(() => {});
    else if (name === "repeat") emitTo("library", "play:repeat").catch(() => {});
    // Hidden, not closed (D109): a closed satellite cannot come back until the
    // next launch, and these are buttons a person presses to clear the screen.
    else if (name === "eq" || name === "playlist") {
      const label = name === "eq" ? "eq" : "playlist";
      invoke("wm_toggle_visible", { label }).catch(() => {});
    }
    // The classic's eject opened files. This app's files come from the
    // library, which is what the playlist's own LOAD LIST button says too.
    else if (name === "eject") invoke("show_library").catch(() => {});
    // The visuals window, or it forward if it is open (#167, D169).
    else if (name === "visuals") invoke("open_visuals").catch(() => {});
    // Saved, and said to every window that shows it (D132): the library's
    // calm box moves with this pill.
    else if (name === "calm") {
      calm = !calm;
      invoke("set_calm", { on: calm }).catch(() => {});
    } else if (name === "segments6" || name === "segments8") {
      segments = name === "segments8" ? 8 : 6;
      invoke("set_segments", { n: segments }).catch(() => {});
    }
  }

  function slide(bind: string, frac: number) {
    if (bind === "position") uiSeek(frac);
    else if (bind === "volume") uiVolume(frac);
  }
</script>

<!-- The windowshade: the always-on-top mini-player, "the state you'll live
     in" (theme.md, D79). Transport, the title, the clock, in fourteen pixels. -->
{#snippet shade()}
  <div class="shade">
    <button class="sb" onpointerdown={eat} onclick={() => step(-1)} title="Previous">◀◀</button>
    <button
      class="sb"
      class:lit={uiPlaying}
      onpointerdown={eat}
      onclick={uiToggle}
      title={uiPlaying ? "Pause" : "Play"}>{#if uiPlaying}<i class="bars"></i>{:else}▶{/if}</button
    >
    <button class="sb" onpointerdown={eat} onclick={() => step(1)} title="Next">▶▶</button>
    <span class="sep"></span>
    <span class="stext" class:err={!!wrong} bind:this={shadeLine}>
      {#if wrong}
        {wrong}
      {:else if shadeMarquee}
        <span class="scroll" style:animation-duration="{title.length * 0.35}s">
          <span bind:this={shadeName}>{title}</span>&nbsp;&nbsp;&nbsp;///&nbsp;&nbsp;&nbsp;{title}&nbsp;&nbsp;&nbsp;///&nbsp;&nbsp;&nbsp;
        </span>
      {:else}
        <span bind:this={shadeName}>{title}</span>
      {/if}
    </span>
    {#if radarSaid}
      <!-- Cone (#85): the strip is the state a person lives in, so the loop's
           age rides here too, in the warning colour once it is stale. -->
      <span class="stag" class:radarwarn={radarSaid.warn} title={radarSaid.text}>{radarSaid.short}</span>
    {/if}
    <span class="stime">{elapsed}</span>
  </div>
{/snippet}

<!-- The analyser, in whatever rectangle the skin gave the visualizer. Click
     it to cycle bars, scope, off, as the classic did (D20: the visualizer is
     a swappable component; the theme names the default). -->
{#snippet vis()}
  <div
    class="visbox"
    class:off={visMode === "off"}
    role="button"
    tabindex="0"
    onclick={cycleVis}
    onkeydown={(e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        cycleVis();
      }
    }}
    title={visMode === "bars"
      ? `${component === "kaleidoscope" ? "Kaleidoscope" : "Spectrum"}. Click for scope`
      : visMode === "scope"
        ? "Scope. Click for off"
        : `Off. Click for ${component === "kaleidoscope" ? "kaleidoscope" : "spectrum"}`}
  >
    {#if wrong}
      <img class="oops" src={cooler} alt="" draggable="false" />
    {:else if visMode === "bars" && component === "kaleidoscope"}
      <Kaleidoscope
        {analyser}
        ramp={palette}
        active={playing}
        {calm}
        segments={segments ?? kaleido.segments}
        degPerSec={kaleido.degPerSec}
        maxBloomHz={kaleido.maxBloomHz}
      />
    {:else if visMode === "bars"}
      <SpectrumBars {analyser} {palette} active={playing} />
    {:else if visMode === "scope"}
      <Oscilloscope {analyser} {palette} active={playing} />
    {/if}
  </div>
{/snippet}

<!-- A file that will not open takes the title strip, and the way out rides on
     the message itself (#78). The skin drew the strip; this is what goes in
     it while there is something wrong, in place of the track's name. -->
{#snippet strip()}
  <!-- The whole message on hover: the strip is one line and most errors are
       longer than it. The CSS strip always offered this; it came back with
       the error's move into the skin's slot. -->
  <span class="errline" title={wrong}>{wrong}</span>
  {#if missing && track}
    <button class="act" onpointerdown={eat} onclick={removeMissing} title="Remove from the library">
      remove
    </button>
  {/if}
{/snippet}

<Classic
  label="main"
  title="MAIN"
  {shade}
  {binds}
  slots={wrong ? { vis, trackTitle: strip } : { vis }}
  onaction={action}
  onslide={slide}
  onradar={(r) => (radarSaid = r)}
  onskin={(s, t) => {
    palette = rampWorn(s, t);
    component = visualizerFor(s, t);
    kaleido = kaleidoscopeFor(t);
  }}
/>

<!-- crossorigin is load-bearing. The file comes from the asset protocol,
     which is another origin, and a media element inside a Web Audio graph
     outputs SILENCE for a cross-origin resource fetched without CORS: the
     element plays, the clock runs, and nothing reaches the speakers or
     the analyser. Tauri's asset handler answers with Access-Control-Allow-
     Origin for the app's origin, so anonymous mode is enough.

     It lives here, outside every skin element, because it must outlive
     all of them. It once sat in the visualizer's slot, and the shade
     layout has no visualizer: shading Main destroyed the element
     mid-song, and every button after that talked to nothing. Hidden,
     so it takes no space; the skin still owns every box on screen. -->
<!-- svelte-ignore a11y_media_has_caption -->
<audio
  bind:this={audio}
  crossorigin="anonymous"
  hidden
  onplay={() => {
    // Nobody asked: WebKit starts a track that was played and paused while
    // Main was minimised or covered, once Main is seen again (its bug
    // 325646, D261). Before anything is told of it, and before the graph has
    // the device back.
    if (engine.starts_when_shown && !wanted) {
      audio.pause();
      return;
    }
    // One transport (D69), on the element's own event so it holds for
    // every way of starting: this window's button, the pipe, a key. The
    // library's row click already did this; this window's play did not,
    // and a video kept running under a resumed track.
    emitTo("video", "hp://pause").catch(() => {});
    // Where the engine has the media keys (Linux, D231), a key starts the
    // element itself, and `ensureGraph` is never asked. The pause before it
    // had set the graph to let go of the device (#88): two seconds after
    // that pause the sound and the clock stood still, with Main saying that
    // it plays.
    graph?.resume().catch(() => {});
    // Such a key can start a stopped track too, which then plays, and says so.
    // Not on a `play` that a Stop has overtaken: the element is paused by then.
    if (track && !audio.paused) stopped = false;
    // `play` is the asking, and comes before a file just handed over has
    // been opened. Whether the track is playing is the element's to say.
    heard();
  }}
  onplaying={heard}
  oncanplay={heard}
  onpause={() => {
    // WebKit pauses a track that is still being opened as Main goes out of
    // sight, and would play it once Main is seen again (its bug 325646,
    // D261). It is meant to play now. Not a pause for the computer's sleep,
    // which is of a track that can play.
    const unseen = engine.starts_when_shown && document.hidden;
    if (unseen && wanted && !audio.ended && !audio.error && !canPlay(audio.readyState)) {
      audio.play().catch(refused);
      return;
    }
    // Pause, stop, ended: every way of going quiet ends here, so this is
    // where the graph is told to let go of the device (#88). Not an unload,
    // nor a pause or a stop that loads the file anew (D258): an element
    // whose file is taken from it drops its `pause`. Those two call
    // `wentQuiet` themselves, and the graph listens for the unload.
    wentQuiet();
  }}
  onended={() => {
    wanted = false;
    // Not step(1): an ending is not a press of Next, and only an ending
    // honours repeat one (#115). The library decides what follows.
    emitTo("library", "player:ended").catch(() => {});
  }}
  ontimeupdate={() => {
    pos = audio.currentTime;
    // A tick of the clock while nothing has said playing may be the first
    // the element says of it: an engine owes no order to its events.
    if (playing) push();
    else heard();
  }}
  ondurationchange={() => {
    if (Number.isFinite(audio.duration)) dur = audio.duration;
  }}
  onerror={onError}
></audio>

<style>
  /* The analyser's box. The skin positions it; what is inside is the app's,
     and it is the one place in this window that draws per frame -- no
     filter here or on anything above it, ever (D73). */
  .visbox {
    width: 100%;
    height: 100%;
    cursor: pointer;
  }
  /* A file that cannot be opened: the cooler capybara where the bars were,
     the well behind him, the message in the strip below. */
  .visbox .oops {
    display: block;
    height: 100%;
    width: 100%;
    object-fit: contain;
    object-position: center bottom;
    padding: 2px 0 0;
    box-sizing: border-box;
    background: var(--surface);
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--warn) 30%, transparent);
  }
  /* Off: the well, and nothing drawing into it. */
  .visbox.off {
    background: color-mix(in srgb, var(--surface) calc(var(--vis-well, 1) * 100%), transparent);
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent) 14%, transparent);
    border-radius: var(--vis-radius, 0);
  }

  .errline {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--warn);
    /* The text box lets the pointer through to the title bar; this one line
       takes it back, or the tooltip never shows. */
    pointer-events: auto;
  }
  /* The action on the message: a word in the strip's own type, boxed so it
     reads as a control, ember like the state it belongs to. The message
     yields to it rather than the other way round. */
  .act {
    flex: 0 0 auto;
    margin-left: auto;
    padding: 0 4px;
    font: inherit;
    font-size: 9px;
    letter-spacing: 1px;
    text-transform: uppercase;
    line-height: 13px;
    color: var(--warn);
    background: transparent;
    border: 1px solid color-mix(in srgb, var(--warn) 55%, transparent);
    cursor: pointer;
    pointer-events: auto;
  }
  .act:hover {
    background: color-mix(in srgb, var(--warn) 18%, transparent);
    border-color: var(--warn);
  }

  /* The windowshade strip's scrolling title. The strip's contents are still
     this window's own markup (the shade snippet above), so its marquee is
     this window's CSS: it went missing when the interior's styles moved to
     the skin, and the strip sat still behind an ellipsis. */
  .scroll {
    display: inline-block;
    animation: marquee linear infinite;
  }
  @keyframes marquee {
    from {
      transform: translateX(0);
    }
    to {
      transform: translateX(-50%);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .scroll {
      animation: none;
    }
  }
</style>
