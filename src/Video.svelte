<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { mediaSrc } from "./lib/media";
  import {
    canPlay,
    fileSays,
    firstLevel,
    hasPicture,
    isPlaying,
    levelOf,
    neverPlays,
    playHeld,
    soundAlone,
    videoState,
    videoStep,
    wearLevel,
    windowTitle,
    type Level,
    type TrackFile,
  } from "./lib/player";
  import { engineFacts, WHOLE } from "./lib/engine";
  import { holdKeys } from "./lib/mediakeys";
  import { emitTo, listen } from "@tauri-apps/api/event";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { applyTheme, isWearable } from "./lib/theme";
  // The cooler capybara (#62): the "moved or deleted" state, here as in Main.
  import cooler from "./assets/capybara-cooler.png";
  // The video window's "Loading…" moment (#62): waiting with the boombox,
  // a seagull on his head. Brief, but a home is a home.
  import waiting from "./assets/capybara-seagull-boombox.png";

  type MediaRow = {
    id: number;
    title: string;
    uploader: string | null;
    duration_s: number | null;
    path: string;
    kind: string;
  };

  let track = $state<MediaRow | null>(null);
  // Where the element plays it from (D185). `load` finds it before it changes
  // the track and sets the two together, so between one video and the next
  // the window is never without a source and the <video> on screen stays the
  // same element, its volume, its mute and its full screen with it. Resolved
  // in an effect after the track changed, it was blank for a moment on every
  // switch, and that moment took the element down and built another.
  let src = $state("");
  let error = $state<string | null>(null);
  // The disk says that the file has gone (D259), the one case where "remove
  // it" is the right offer (#78).
  let missing = $state(false);
  // Its sound plays and its picture cannot (`soundAlone`).
  let blind = $state(false);
  // Which showing of a video this is, for what is said of one later on: the
  // disk's answer, or a look some seconds after it opened.
  let showing = 0;
  // What this system's web view leaves to this page (D258).
  let engine = $state(WHOLE);
  engineFacts().then((e) => (engine = e));
  // Whether the video was paused by a command, and when the window was last
  // seen again: a video that starts by itself then was not asked to
  // (`startedItself`).
  let held = false;
  let seen = -Infinity;
  let video = $state<HTMLVideoElement | undefined>();
  // How loud the window is, and whether it is muted: the window's, not the
  // element's, so a <video> built after a message or a removed track starts
  // where the last one was left and not at full volume. `level` is what its
  // element wears, null before the window has built one. It is the window's
  // `own` from the first video that plays in it (`played`); until then
  // `load` takes the track's level for each video it is asked for, the one
  // it already holds included (`takeTracksLevel`, D214).
  let level: Level | null = null;
  let own = false;
  // The element, whenever the window gets one or loses it. A new one wears
  // the window's level. And the moment there is none, whatever took it (the
  // track let go, a message in the picture's place), Rust is told the window
  // has nothing to play, so the channel goes back to the track (D209).
  $effect(() => {
    const v = video;
    untrack(() => {
      if (!v) return report();
      wearLevel(v, level);
      level = levelOf(v);
    });
  });

  // The title bar names the video the window holds, and reads as it did
  // before it held any once it holds none (`windowTitle`): the page's own
  // title, which is the one the window is opened with. From an effect on the
  // track itself, so every way of letting go of it is covered; the old
  // video's title used to stay over "That track is no longer in the
  // library." Naming the window is cosmetic, so a failure is logged and
  // nothing else: caught where it could set `error`, a missing
  // `core:window:allow-set-title` once put a message where the video was.
  $effect(() => {
    const title = windowTitle(track, document.title);
    Promise.resolve()
      .then(() => getCurrentWindow().setTitle(title))
      .catch((e) => console.warn("couldn't set the window title:", e));
  });

  // The media keys, where they come to the page, and what the system shows
  // beside them (D260).
  $effect(() => {
    if (engine.keys_to_page) return holdKeys(navigator.mediaSession);
  });

  /** Take the row out of the library (#78). The window stays (D69), and says so. */
  function removeMissing() {
    if (!track) return;
    const id = track.id;
    // The drive is asked first, and another video may be on by the time it
    // has answered (D218): that one is not let go of.
    invoke("remove_from_library", { id })
      .then(() => track?.id === id && letGo("Removed from the library."))
      .catch((e) => track?.id === id && (error = String(e)));
  }

  /** The track is no longer ours to show. */
  function letGo(why: string) {
    showing++;
    track = null;
    missing = false;
    error = why;
    report();
  }

  /**
   * The video will not play: say so, and ask what became of its file (D259),
   * gone, away with its drive, or there and not to be played here. The disk
   * can take its time, so its answer is for this showing alone. `failed` is
   * the element's own word for one that opened and then broke.
   */
  function wontPlay(failed: string | null = null) {
    if (!track) return;
    const nth = ++showing;
    error = failed ?? fileSays(null, "video").said;
    missing = false;
    report();
    invoke<TrackFile | null>("track_file", { id: track.id })
      .then((file) => {
        if (!file || nth !== showing || (failed && file.is === "there")) return;
        ({ said: error, remove: missing } = fileSays(file, "video"));
      })
      .catch(() => {});
  }

  /**
   * A Mac's web view can open a video it has no decoder for and never play
   * it, with no error (`neverPlays`, D259). It is looked at again once any
   * that plays has long had its first picture, and again for as long as it
   * has none and is still reading its file.
   */
  function opened() {
    if (!engine.blind_without_error) return;
    const [nth, el] = [showing, video];
    const look = () => {
      if (!el || el !== video || nth !== showing) return;
      if (neverPlays(el)) wontPlay();
      else if (!hasPicture(el)) setTimeout(look, 4000);
    };
    setTimeout(look, 4000);
  }

  /**
   * A look at the element when it says anything of playing. Once a video
   * has played here the level is the window's own (`isPlaying`), so the
   * track's is never taken over one the person has heard, and an element
   * that never played, its file not opening, leaves the window without one.
   */
  function played() {
    if (!own && video && isPlaying(video)) own = true;
    // Once it can play, playing or not: a pause does not take the words away.
    if (engine.blind_without_error && video && canPlay(video.readyState)) blind = soundAlone(video);
  }

  /**
   * The first video to play in the window plays where Main's volume is
   * (D214), so while none has, the level is asked for each time the window
   * is asked for a video: before there is an element to wear it, or onto
   * the one that has yet to play. Rust mirrors what Main last set (D70),
   * and a command asks only Rust, so no window is sent an event for this.
   * With no answer the element is left as it is.
   */
  async function takeTracksLevel() {
    const mains = await invoke<number | null>("track_level").catch(() => null);
    // A video may have played while Rust was asked: `own` is read again.
    level = firstLevel(level, own, mains);
    if (video) wearLevel(video, level);
  }

  /**
   * Mirror into Rust as the video transport (D70), the same call Main makes
   * for audio. Rust answers `status` from whichever kind last said it was
   * playing, so a video on screen is what the channel describes.
   */
  function report() {
    const v = video;
    invoke("report_state", {
      state: {
        state: videoState(v, !!track && !error),
        kind: "video",
        media_id: track?.id ?? null,
        title: track?.title ?? null,
        uploader: track?.uploader ?? null,
        duration_s: v && Number.isFinite(v.duration) ? v.duration : (track?.duration_s ?? null),
        pos_s: v?.currentTime ?? 0,
        volume: v?.volume ?? 1,
      },
    }).catch(() => {});
  }

  /** Play and pause for whoever is not at this window's own controls. */
  function resume() {
    held = false;
    playHeld(video);
  }
  function hold() {
    held = true;
    video?.pause();
  }

  /**
   * WebKit starts a video that was played and paused while its window was
   * minimised or covered, once the window is seen again (its bug 325646,
   * D261). It has no press on the window's controls to be told from but the
   * moment: it comes as the window does.
   */
  function startedItself(): boolean {
    return engine.starts_when_shown && held && performance.now() - seen < 1000;
  }

  /** A transport command Rust routed here because this window is the transport. */
  function onCommand(cmd: string, arg: unknown) {
    const v = video;
    if (!v) return;
    if (cmd === "play") resume();
    else if (cmd === "pause") hold();
    else if (cmd === "toggle") v.paused ? resume() : hold();
    else if (cmd === "stop") {
      // Stop is pause and rewind; the window stays open on its first frame
      // (D69: nothing closes a window the user opened).
      hold();
      v.currentTime = 0;
      report();
    } else if (cmd === "seek") {
      v.currentTime = Number(arg) || 0;
      report();
    } else if (cmd === "volume") {
      v.volume = Math.min(1, Math.max(0, Number(arg)));
      report();
    }
  }

  // Show track `id`. Runs on mount for the ?id= the window was opened with,
  // and again for every switch after that (D68). The track and its `src` are
  // set together, so the element stays and its source is swapped in place;
  // nothing reloads.
  async function load(id: number) {
    if (!Number.isFinite(id) || id <= 0) {
      error = "No track specified.";
      return;
    }
    // Re-clicking the track already showing is not a switch. Returning here is
    // what keeps it playing from where it was instead of restarting (D68).
    const again = track?.id === id;
    if (videoStep(track?.id ?? null, id, !!error) === "resume") {
      // A video that has yet to play here is still the window's first, and
      // plays where Main's volume is now (D214). The track may be let go of
      // while Rust is asked, and then there is nothing here to play.
      if (!own) {
        await takeTracksLevel();
        if (track?.id !== id) return;
      }
      // And it is asked to play: nothing to a video that is playing, a resume
      // for one left paused (D69), from the top for one that has ended, which
      // is repeat one (#115). Returning without this left a video that had
      // ended on its last frame, and a click on a paused one's row paused the
      // music and started nothing.
      resume();
      return;
    }
    // Any other, and the one held here with a message in its place: one that
    // would not play, or one a failed switch left its message over. The
    // element went when the message came, so it is opened as any other is,
    // from its row as it is now (`videoStep`).
    try {
      const rows = await invoke<MediaRow[]>("list_tracks");
      const found = rows.find((r) => r.id === id);
      if (!found) {
        letGo("That track is no longer in the library.");
        return;
      }
      const url = await mediaSrc(found.path);
      // Until a video has played here the level is the track's, asked for
      // before this one is shown (`takeTracksLevel`, D214): one that would
      // not open, asked for again once its file is back, used to play at the
      // level Main had when it failed, and that became the window's own.
      if (!own) await takeTracksLevel();
      // Taken out of the library while Rust was asked: it stays let go of.
      if (again && track?.id !== id) return;
      showing++;
      held = false;
      blind = false;
      track = found;
      src = url;
      error = null;
      missing = false;
    } catch (e) {
      error = String(e);
      missing = false;
      return;
    }

    // The window is opened with ?id=N rather than being told over IPC, so a
    // reload reopens the same track instead of a blank window. A switch has to
    // keep that true, or F5 rewinds to whatever the window was opened with
    // (D68). Only after a successful load: a failed one leaves the URL on the
    // last track that worked.
    history.replaceState(null, "", `?id=${id}`);
  }

  onMount(() => {
    applyTheme("eyewall");
    // The theme the person picked (#147), now and when it changes.
    const wear = (t: unknown) => applyTheme(isWearable(t) ? t : "eyewall");
    invoke<string>("get_theme").then(wear, () => {});
    const themeSub = listen<string>("theme:changed", (e) => wear(e.payload), {
      target: { kind: "WebviewWindow", label: "video" },
    });
    const id = Number(new URLSearchParams(location.search).get("id"));

    // A switch arrives as an event and is acked with a command, because the
    // emit that carries it cannot tell Rust whether this window was alive to
    // receive it (D67). Ack after load whatever load decided: the ack means
    // "handled", and what the window shows is the window's business.
    const sub = listen<number>("hp://switch-track", async (e) => {
      await load(e.payload);
      await invoke("video_ready", { id: e.payload });
    });

    // The first load runs after the listener is registered, and acks the same
    // way. Rust holds every later click until this ack arrives, so this order
    // is what makes "up" mean "and listening" (D68). A listen that fails is
    // logged and the load still runs: the window can show its track even if
    // it can never be switched.
    sub
      .catch((e) => console.warn("couldn't listen for switches:", e))
      .then(async () => {
        await load(id);
        if (Number.isFinite(id)) await invoke("video_ready", { id });
      });

    // One transport (D69): the Main window starting a track pauses this one.
    // The window stays open on its frame; nothing resumes it.
    const pauseSub = listen("hp://pause", hold);

    const sight = () => {
      if (document.visibilityState === "visible") seen = performance.now();
    };
    document.addEventListener("visibilitychange", sight);

    // The library removed a row (#78). If it is the one showing, let go of
    // it; the window stays, as it always does (D69).
    const removedSub = listen<number>(
      "hp://removed",
      (e) => {
        if (track?.id === e.payload) letGo("That track is no longer in the library.");
      },
      { target: { kind: "WebviewWindow", label: "video" } },
    );

    // Its file was deleted to be downloaded again (D220). The track is still
    // in the library, so the words are its own; the file is as gone. They
    // hold too where the delete was done and the download was not queued.
    const refetchSub = listen<number>(
      "hp://refetch",
      (e) => {
        if (track?.id === e.payload) letGo("This video's file was deleted, to download it again. Open it from the library once it has landed.");
      },
      { target: { kind: "WebviewWindow", label: "video" } },
    );

    // Transport over the control pipe (D70). Targeted at this window: Rust
    // sends a command to whichever window is the transport, and a listener
    // with no target would also hear the ones meant for Main.
    const cmdSub = listen<{ cmd: string; arg: unknown }>(
      "control-command",
      (e) => onCommand(e.payload.cmd, e.payload.arg),
      { target: { kind: "WebviewWindow", label: "video" } },
    );

    return () => {
      document.removeEventListener("visibilitychange", sight);
      sub.then((unlisten) => unlisten());
      pauseSub.then((unlisten) => unlisten()).catch(() => {});
      removedSub.then((unlisten) => unlisten()).catch(() => {});
      refetchSub.then((unlisten) => unlisten()).catch(() => {});
      cmdSub.then((unlisten) => unlisten()).catch(() => {});
      themeSub.then((unlisten) => unlisten()).catch(() => {});
    };
  });
</script>

<main>
  {#if error}
    <div class="oops">
      <img src={cooler} alt="" draggable="false" width="200" height="200">
      <p class="error">{error}</p>
      {#if missing && track}
        <!-- The way out, on the message (#78). The file is gone; nothing to
             offer to delete. -->
        <button class="act" onclick={removeMissing}>Remove from library</button>
      {/if}
    </div>
  {:else if track && src}
    <!-- svelte-ignore a11y_media_has_caption -->
    <!-- A file that has moved used to leave this blank and silent (#43). The
         element reports it; it just has to be listened to. -->
    <video
      bind:this={video}
      {src}
      controls
      autoplay
      onplay={() => {
        // Before Main is told to pause for it.
        if (startedItself()) return video?.pause();
        held = false;
        // One transport (D69), the other way round: this window's own
        // controls resuming the video pauses the track in Main, not only the
        // library's click that opened it.
        emitTo("main", "player:pause").catch(() => {});
        played();
        report();
      }}
      onplaying={played}
      onpause={report}
      ontimeupdate={() => {
        played();
        report();
      }}
      onvolumechange={() => {
        if (video) level = levelOf(video);
        report();
      }}
      onloadedmetadata={opened}
      onerror={() => {
        const e = video?.error;
        const broke = e && e.code !== MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED;
        wontPlay(broke ? `Playback failed (${e.message || e.code})` : null);
      }}
      onended={() => {
        report();
        // An ending, not a press of Next: repeat one plays the video again
        // (#115), and the library decides what follows.
        emitTo("library", "player:ended").catch(() => {});
      }}
    ></video>
    {#if blind}
      <p class="blind">This computer can't show this video's picture. Its sound plays.</p>
    {/if}
    <footer>
      <span class="title">{track.title}</span>
      {#if track.uploader}<span class="by">{track.uploader}</span>{/if}
    </footer>
  {:else}
    <div class="wait">
      <img src={waiting} alt="" draggable="false" width="160" height="160">
      <p class="loading">Loading…</p>
    </div>
  {/if}
</main>

<style>
  /* The video window is decorated and resizable (D13) and is NOT part of the
     bond group, so it fills whatever size the OS gives it. */
  :global(body) { overflow: hidden; }
  main {
    position: fixed;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--surface);
  }
  video {
    flex: 1 1 auto;
    min-height: 0;
    width: 100%;
    /* The letterbox bars around a video that doesn't fill the window follow the
       theme rather than being a literal black (D65). `well` is the deepest
       colour in the palette, so this still reads as black in practice. */
    background: var(--surface);
  }
  /* Over the picture that is not there. The controls under it stay in reach. */
  .blind {
    position: absolute;
    inset: 40% 0 auto;
    margin: 0;
    text-align: center;
    font-size: 13px;
    color: var(--warn);
    pointer-events: none;
  }
  footer {
    flex: 0 0 auto;
    display: flex;
    gap: 10px;
    align-items: baseline;
    padding: 6px 10px;
    background: var(--ground);
    border-top: 1px solid color-mix(in srgb, var(--accent) 20%, transparent);
    font-size: 12px;
  }
  .title {
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .by { color: color-mix(in srgb, var(--text) 45%, transparent); }
  .error, .loading {
    margin: auto;
    font-size: 13px;
    color: color-mix(in srgb, var(--text) 55%, transparent);
  }
  /* Waiting: the capybara above the word, centred, briefly. */
  .wait { margin: auto; display: flex; flex-direction: column; align-items: center; gap: 4px; }
  .wait img { width: 160px; height: 160px; }
  .wait .loading { margin: 0; }
  .error { color: var(--warn); }
  /* The cooler capybara above the message, centred in the window. */
  .oops { margin: auto; display: flex; flex-direction: column; align-items: center; gap: 6px; }
  .oops img { width: 200px; height: 200px; filter: drop-shadow(0 0 18px color-mix(in srgb, var(--warn) 25%, transparent)); }
  .oops .error { margin: 0; }
  .oops .act { margin-top: 6px; font: inherit; font-size: 11px; letter-spacing: 1px; text-transform: uppercase;
               padding: 3px 10px; color: var(--warn); background: transparent; cursor: pointer;
               border: 1px solid color-mix(in srgb, var(--warn) 55%, transparent); }
  .oops .act:hover { background: color-mix(in srgb, var(--warn) 18%, transparent); border-color: var(--warn); }
</style>
