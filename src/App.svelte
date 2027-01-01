<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { invoke } from "@tauri-apps/api/core";
  import { emit, emitTo, listen } from "@tauri-apps/api/event";
  import { ask, open as openDialog } from "@tauri-apps/plugin-dialog";
  import { applyTheme, isWearable, type Wearable } from "./lib/theme";
  import { checkSkin, readyPicture } from "./lib/skins";
  import { reasonOf, type Refused, sayRefused, turns } from "./lib/wearing";
  import { alertsStale, issued, readout, type RadarStatus } from "./lib/radar";
  import { estimate, meter, pressure, sayAudio, sayPressure, size, tipsOver, type StorageStatus } from "./lib/storage";
  import { endedId, isRepeat, nextRepeat, type Repeat, shuffled, startId, stepId } from "./lib/playorder";
  import { handedBack, rowSays, type TrackFile } from "./lib/player";
  import { onDrive, outRoots, sayOut } from "./lib/drives";
  import { doneLine, MARKS_READ_ON, offerShowing, quietLine, type Report } from "./lib/integrity";
  import { againAsk, againLine, onItsWay } from "./lib/again";
  import { deleteAsk, deleteTip, listedBelow, removedLine } from "./lib/deleting";
  import { between, placeFor, type Place } from "./lib/rows";
  import { findKey } from "./lib/keys";
  import { firstPresses } from "./lib/press";
  import { draftOf, fold, nameFor, ruleFromFind, ruleOf, sayRule, type Draft, type Rule } from "./lib/smart";
  // The build's own number, for the header (D237).
  import { version } from "../package.json";
  // The library's empty state (#62): the surfer, boombox on his shoulder,
  // riding the warning flag. The art is the one place a literal colour is
  // allowed; everything around him is tokens.
  import surfer from "./assets/capybara-surfing.png";
  import type { Choice } from "./lib/dropdown";
  import Dropdown from "./lib/Dropdown.svelte";
  import NameBox from "./lib/NameBox.svelte";

  type Job = {
    id: number;
    url: string;
    status: "queued" | "running" | "done" | "failed" | "paused";
    stage: "probe" | "download" | "extract" | "verify";
    title: string | null;
    progress: number;
    bytes_done: number;
    bytes_total: number | null;
    error: string | null;
    attempts: number;
    /** A video download, which a storage warning can make audio only (#162). */
    want_video: boolean;
    playlist_id: number | null;
    playlist_name: string | null;
    /** The track it is for, when it was asked for from its row (D220). */
    replaces: number | null;
  };

  type MediaRow = {
    id: number;
    title: string;
    uploader: string | null;
    duration_s: number | null;
    filesize: number | null;
    kind: string;
    /** The root it is under: out when that root's drive is (D143). */
    root_id: number;
    path: string;
    position: number | null;
    /** The row's own id in a hand list, what an edit names (#252, D197). */
    item: number | null;
    /** What the last integrity check made of it (#164, D142). */
    integrity: string | null;
  };

  type Root = { id: number; label: string; path: string; count: number; bytes: number; present: boolean };

  // What a scan says, whether the folder was just added or is being looked at
  // again: a known root is found by its path, so the same call serves both.
  type ScanReport = { root_id: number; found: number; added: number; updated: number; missing: number };

  /** `offline`: of `count`, the tracks on a drive that is out (D143). */
  /**
   * `smart`: fills itself from `rule`, which is null only when a stored rule
   * does not read (#165, D144).
   */
  type Playlist = { id: number; name: string; count: number; offline: number; smart: boolean; rule: Rule | null };

  // What Rust says after a row is removed: the file is still at `path`, and
  // the row no longer exists to say so (#78).
  type Removed = { id: number; title: string; path: string };

  let url = $state("");
  let error = $state<string | null>(null);
  let jobs = $state<Job[]>([]);
  let tracks = $state<MediaRow[]>([]);
  let playlists = $state<Playlist[]>([]);
  let selectedList = $state<number | null>(null);
  let listItems = $state<MediaRow[]>([]);
  // Which playlist `listItems` are the rows of: the last one, while the next
  // one's are on their way.
  let listItemsOf = $state<number | null>(null);
  // Two different things, kept apart on purpose. `current` is this window's
  // cursor: the row the user last played, audio or video, and the one next
  // and prev step from. `nowId` is which audio track Main holds and whether
  // it is sounding, for the row's pause bars. Merging them is how skipping onto
  // a video got stuck: Main paused, reported the MP3, and the cursor snapped
  // back to it.
  let current = $state<MediaRow | null>(null);
  let nowId = $state<number | null>(null);
  let isPlaying = $state(false);

  // The play order's two switches (#115, D97). Held here because the order is
  // (D74), saved in settings so they outlive a relaunch, and broadcast so the
  // playlist window's buttons show them.
  let shuffle = $state(false);
  let repeat = $state<Repeat>("off");
  // While shuffle is on, the sequence the transport walks: a permutation of
  // the showing list. Plain, not $state: it changes only when shuffle turns on,
  // the list changes, or a lap of it runs out, never as a side of rendering.
  let shuffleOrder: number[] = [];
  // The row picked in the playlist window, reported on every press, so Play
  // from a standing start begins where the person is pointing (#116, D97).
  // Only a row picked since the last track began: a selection left over from
  // a double-click an album ago must not outrank the song that was stopped.
  // So a track starting clears it, and a pick of the track already current is
  // no pick, since a double-click's selection can arrive after the play it
  // caused. A track Main hands back to be opened again (`player:reopen`) is
  // not one starting, and leaves the pick as it was (D209).
  let picked: number | null = null;
  let libraryPath = $state("");
  // The theme the app wears (#147), picked in the settings window (#233) and
  // followed here: the library's own colours, and Cone's line.
  let theme = $state<Wearable>("eyewall");
  // The skin the classic windows wear, followed so a skin that will not load
  // can be put back from here, the window that says why.
  let skin = $state("eyewall");
  let wantVideo = $state(false);
  let roots = $state<Root[]>([]);
  let scanning = $state(false);
  let notice = $state<string | null>(null);
  // The storage budget (#162, D138): the figures, the notice a warning wrote
  // (shown in the warning colour while it is still the one showing), and the
  // downloads that notice offers to make audio only.
  let storage = $state<StorageStatus | null>(null);
  let storageAt = 0;
  let warnNotice = $state<string | null>(null);
  let pendingAudio = $state<{ ids: number[]; notice: string } | null>(null);
  // A finished video being made into an MP3 (#162): the job, and once it has
  // landed, the offer to remove the video, which leads to D83's delete step.
  let pendingSwap = $state<{ jobId: number; mediaId: number; title: string; bytes: number | null } | null>(null);
  let swapOffer = $state<{ mediaId: number; notice: string } | null>(null);
  let ceilingEditing = $state(false);
  let ceilingGb = $state<number | null>(null);
  let storageMeter = $derived(storage ? meter(storage) : null);
  // Drag-to-reorder within a playlist: the lifted row, by its own id, and
  // the insertion index in `shown` (0..n) it would land at.
  let dragItem = $state<number | null>(null);
  let dropAt = $state<number | null>(null);
  let rowsEl: HTMLUListElement;
  // Which row's "+" menu is open, by track id. One at a time.
  let addMenuFor = $state<number | null>(null);
  // The offers that ride on a notice (#78). Deleting the file is a second,
  // separate step after a removal, never part of it; pruning follows a rescan
  // that found rows whose files are gone. Each is cleared with the notice,
  // and each holds the notice it was made with, as the two storage offers
  // above do: an offer's button is drawn only beside its own line (D211).
  let pendingDelete = $state<{ files: Removed[]; notice: string } | null>(null);
  let pendingPrune = $state<{ rootId: number; count: number; notice: string } | null>(null);
  // The checked rows (D84). Removal from the library is a selection and a
  // button, never a one-click glyph: a × beside every row was one slip away
  // from a row vanishing, and the playlist's × sets the expectation that a ×
  // is small.
  let selected = $state<number[]>([]);
  // A track Main could not open. It says so in its own strip; this is the
  // same message where the row is, with the way out beside it.
  // `file` is what became of its file, null until the disk has said (D259).
  let missing = $state<{ id: number; title: string; file: TrackFile | null } | null>(null);
  // The track that verdict is being asked about. A drive that is going can
  // take half a minute to say so (D218).
  let missingAsked: number | null = null;
  // What an integrity check marked, and whether the list is showing only
  // those rows (#164, D142). `gone`: its file is not there, so there is
  // nothing to accept and nothing to delete (D220).
  type Failed = { id: number; title: string; state: string; note: string | null; path: string; url: string | null; gone: boolean };
  let failures = $state<Failed[]>([]);
  let checkOnly = $state(false);
  let checking = $state(false);
  let failedIds = $derived(new Set(failures.map((f) => f.id)));
  const failureOf = (id: number) => failures.find((f) => f.id === id);

  let active = $derived(jobs.filter((j) => j.status === "running" || j.status === "queued"));
  let finished = $derived(jobs.filter((j) => j.status === "done"));

  // Tracks on a drive that is not plugged in (D143). Their rows stay (D28);
  // the list leaves them out unless asked, and the queue always does, so
  // nothing steps onto a file that cannot open. Rust says within seconds when
  // a drive goes or comes back, as `library-changed`.
  let out = $derived(outRoots(roots));
  const here = (t: MediaRow) => onDrive(t, out);
  let showOut = $state(false);
  let whole = $derived(selectedList == null ? tracks : listItems);
  let outSaid = $derived(sayOut(whole, roots, showOut));
  let shown = $derived(showOut ? whole : whole.filter(here));

  // A smart playlist (#165, D144) fills itself from its rule, so the list
  // showing has no grip, no ×, and no place in a row's + menu.
  let selectedSmart = $derived(playlists.find((p) => p.id === selectedList)?.smart ?? false);
  let handLists = $derived(playlists.filter((p) => !p.smart));
  // The rule being edited, as typed, and what is wrong with it.
  let ruleFor = $state<number | null>(null);
  let draft = $state<Draft | null>(null);
  let draftWrong = $state<string | null>(null);

  /** List the tracks on a drive that is out, greyed, or stop. A check on one that goes out of sight goes with it. */
  function setShowOut(on: boolean) {
    showOut = on;
    if (!on) selected = selected.filter((id) => tracks.some((t) => t.id === id && here(t)));
  }

  // The list playback belongs to (D120): what the classic playlist window
  // shows, and what Next, Previous and a track ending walk. It used to be
  // whatever list the library was showing, so opening Library to look for
  // something replaced the playlist in the other window and changed what
  // played next. Now browsing moves nothing; playing a row from a list makes
  // that list the queue. Until anything has been played it follows the list
  // showing, so a cold start still plays what is on screen.
  //   undefined — not chosen yet, follow the list showing
  //   null      — the whole library
  //   a number  — that playlist
  const QUEUE_KEY = "hp.queueFrom";
  let queueFrom = $state<number | null | undefined>(loadQueueFrom());
  let queueItems = $state<MediaRow[]>([]);
  let queueWhole = $derived(queueFrom === undefined ? whole : queueFrom === null ? tracks : queueItems);
  let queue = $derived(queueWhole.filter(here));
  let queueListId = $derived(queueFrom === undefined ? selectedList : queueFrom);

  function loadQueueFrom(): number | null | undefined {
    try {
      const raw = localStorage.getItem(QUEUE_KEY);
      if (raw === null) return undefined;
      return raw === "library" ? null : Number(raw) || undefined;
    } catch {
      return undefined;
    }
  }

  // ---- finding things in the list showing (D121) ----
  //
  // Search, a type filter and, in the library, a sort. They change what the
  // list shows and nothing else: the queue is still the whole list (D120), so
  // playing a row from a search plays on through its list, not through the
  // search. A playlist keeps the order a person arranged, so only the library
  // sorts; and a grip cannot reorder a list it is not seeing all of, so
  // dragging waits until the search is clear.
  type Kind = "all" | "audio" | "video";
  type Sort = "added" | "title" | "artist" | "longest";
  const VIEW_KEY = "hp.libraryView";
  let search = $state("");
  let kind = $state<Kind>("all");
  let sort = $state<Sort>("added");
  const SORTS: Choice<Sort>[] = [
    { value: "added", label: "Recently added" },
    { value: "title", label: "Title" },
    { value: "artist", label: "Artist" },
    { value: "longest", label: "Longest" },
  ];
  const KINDS: Choice<Draft["kind"]>[] = [
    { value: "all", label: "All" },
    { value: "audio", label: "Audio" },
    { value: "video", label: "Video" },
  ];
  let searchEl = $state<HTMLInputElement | null>(null);
  try {
    const v = JSON.parse(localStorage.getItem(VIEW_KEY) ?? "{}");
    if (["all", "audio", "video"].includes(v.kind)) kind = v.kind;
    if (["added", "title", "artist", "longest"].includes(v.sort)) sort = v.sort;
  } catch {
    // No stored view, or no storage: the defaults stand.
  }
  $effect(() => {
    const v = JSON.stringify({ kind, sort });
    try {
      localStorage.setItem(VIEW_KEY, v);
    } catch {
      // as above
    }
  });

  /** Case- and accent-blind, so "beyonce" finds "Beyoncé". */
  // `fold` is in lib/smart, beside the Rust twin a saved search is matched by.
  let terms = $derived(fold(search).split(/\s+/).filter(Boolean));
  let marked = $derived(checkOnly ? shown.filter((t) => failedIds.has(t.id)) : shown);
  let searched = $derived(
    terms.length === 0
      ? marked
      : marked.filter((t) => {
          const hay = fold(`${t.title} ${t.uploader ?? ""}`);
          return terms.every((w) => hay.includes(w));
        }),
  );
  let kindCounts = $derived({
    all: searched.length,
    audio: searched.filter((t) => t.kind === "audio").length,
    video: searched.filter((t) => t.kind === "video").length,
  });
  let visible = $derived.by(() => {
    const rows = kind === "all" ? searched : searched.filter((t) => t.kind === kind);
    if (selectedList != null || sort === "added") return rows;
    const by = [...rows];
    const text = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: "base", numeric: true });
    if (sort === "title") by.sort((a, b) => text(a.title, b.title));
    else if (sort === "artist") by.sort((a, b) => text(a.uploader ?? "\uffff", b.uploader ?? "\uffff") || text(a.title, b.title));
    else if (sort === "longest") by.sort((a, b) => (b.duration_s ?? -1) - (a.duration_s ?? -1));
    return by;
  });
  /** Whether the list shows less than all of itself, or in another order. */
  let narrowed = $derived(terms.length > 0 || kind !== "all" || checkOnly);

  function clearFind() {
    search = "";
    kind = "all";
    checkOnly = false;
  }

  // ---- smart playlists (#165, D144) -----------------------------------------

  /** Whether the find bar says anything a smart playlist could keep. */
  let saveable = $derived(selectedList == null && (terms.length > 0 || kind !== "all" || sort !== "added"));

  /** Keep what the find bar is showing as a list that stays current, and show it. */
  async function keepSearch() {
    const rule = ruleFromFind(search, kind, sort);
    const name = await nameBox.ask("Smart playlist name", nameFor(rule));
    if (!name) return;
    try {
      const id = await invoke<number>("create_smart_playlist", { name, rule });
      clearFind();
      await refreshLibrary();
      await openList(id);
      notice = `“${name}” is a smart playlist: it fills itself as the library changes, and its rule is in its ⋯ menu.`;
    } catch (e) {
      notice = `Couldn't save it: ${e instanceof Error ? e.message : String(e)}`;
    }
  }

  /** Open a smart list's rule in the editor above its rows. */
  async function editRule(p: Playlist) {
    listMenuFor = null;
    if (selectedList !== p.id) await openList(p.id);
    ruleFor = p.id;
    draft = draftOf(p.rule ?? { v: 1 });
    draftWrong = null;
  }

  async function saveRule() {
    if (ruleFor == null || !draft) return;
    const rule = ruleOf(draft);
    if (typeof rule === "string") {
      draftWrong = rule;
      return;
    }
    try {
      await invoke("set_smart_rule", { id: ruleFor, rule });
      ruleFor = null;
      draft = null;
      draftWrong = null;
      await refreshLibrary();
    } catch (e) {
      draftWrong = e instanceof Error ? e.message : String(e);
    }
  }

  function cancelRule() {
    ruleFor = null;
    draft = null;
    draftWrong = null;
  }

  // ---- integrity checking (#164, D142) --------------------------------------

  /**
   * The marks as the database has them now. A mark is on a row, so it is
   * read again whenever one may have come or gone (D211): on the events in
   * `MARKS_READ_ON`, a check marking or clearing a file and the library's
   * rows changing. The second is how a row removed from Main's strip or the
   * video window reaches this window at all, and the only one of the two
   * that follows a download that landed marked. Accept, a removal, a prune
   * and a download again, which are this window's own, also read them
   * themselves as they finish. The line above the list counts what was last
   * read here, and so does the line a check ends on.
   */
  const marksTurn = turns();
  async function refreshFailures() {
    // Whether each file is there is asked of the disk, off the windows'
    // thread (D218), so two askings can be answered in either order.
    const latest = marksTurn();
    const marks = await invoke<Failed[]>("integrity_failures").catch(() => failures);
    if (!latest()) return;
    failures = marks;
    if (checkOnly && !failures.length) checkOnly = false;
  }

  /** Take the file as it is now: what a person presses when they retagged it themselves. */
  async function acceptFile(id: number) {
    try {
      await invoke("integrity_accept", { id });
      await refreshFailures();
      await refreshLibrary();
      notice = "Taken as it is now, and fingerprinted again.";
    } catch (e) {
      error = String(e);
    }
  }

  /**
   * Fetch a damaged download again (the owner's call): the file goes, behind
   * D83's dialog with its path, and a new one is queued for the same row
   * (D220). One command, so it does all of it or none, and Rust deletes only
   * the path the dialog printed. A track with no file left has nothing to be
   * asked about.
   */
  async function redownload(f: Failed) {
    if (!f.url) return;
    if (!f.gone) {
      const yes = await ask(againAsk(f.path), {
        title: "Download it again",
        kind: "warning",
        okLabel: "Delete and download",
        cancelLabel: "Keep",
      });
      if (!yes) return;
    }
    try {
      await invoke("download_again", { id: f.id, path: f.gone ? null : f.path });
      clearNotice();
      if (missing?.id === f.id) missing = null;
      notice = againLine(f.gone);
      await refreshFailures();
      await refreshLibrary();
      refreshJobs();
    } catch (e) {
      error = String(e);
      // What was refused may be what this row said of its file, so it is read
      // again before it is pressed again.
      await refreshFailures();
    }
  }

  /**
   * The quiet pass could not read a file (D205). Nothing is marked for a
   * read that failed, so this line is where the first three are named, and
   * any past them counted. A check a person asked for is not talked over
   * while it runs, since it says the same itself when it ends, and neither is
   * an offer that is on the line now; the next launch says it again. An
   * offer whose line has gone is not on screen, and holds nothing back; nor
   * does it come back beside this line, which is not the one it was made
   * with (D211).
   */
  function quietDone(r: Report) {
    const said = quietLine(r);
    if (!said || checking) return;
    if (offerShowing(notice, [pendingDelete?.notice, pendingPrune?.notice, pendingAudio?.notice, swapOffer?.notice])) return;
    notice = said;
  }

  /** Check every file now, for the day before a storm. */
  async function checkNow() {
    checking = true;
    clearNotice();
    notice = "Checking every file in the library\u2026";
    try {
      await invoke("integrity_check_now");
    } catch (e) {
      checking = false;
      error = String(e);
    }
  }

  /** Make the list showing the queue, because a row of it was just played. */
  function adoptShowingAsQueue() {
    adoptQueue(selectedList, listItems);
  }

  /** Make a list the queue (D120); `null` is the whole library. */
  function adoptQueue(listId: number | null, items: MediaRow[]) {
    queueFrom = listId;
    queueItems = listId == null ? [] : items;
    try {
      localStorage.setItem(QUEUE_KEY, listId == null ? "library" : String(listId));
    } catch {
      // A private window or a blocked store: the queue still works this session.
    }
  }

  // ---- the library on the pipe (#182) ----
  //
  // Rust answers `playlists` and `search` itself and has already checked
  // that there is something to play before it sends either of these; the
  // queue lives here (D120), so here is where they land.

  /** `queue_playlist`: that list becomes the queue and starts, as Play from a standing start would (D97). */
  async function pipeQueuePlaylist(id: number) {
    const items = await invoke<MediaRow[]>("playlist_items", { id }).catch(() => null);
    if (!items) return;
    adoptQueue(id, items);
    picked = null;
    start(null);
  }

  /** `play` with a `media_id`: that track, in the queue that is current if it is there, otherwise in the library, as a row played from the library would be. */
  async function pipePlayMedia(id: number) {
    let t = queue.find((x) => x.id === id);
    if (!t) {
      if (!tracks.some((x) => x.id === id)) await refreshLibrary();
      t = tracks.find((x) => x.id === id);
      if (!t) return;
      adoptQueue(null, []);
    }
    picked = null;
    play(t);
  }

  /** Re-read the queue's own list, or let go of a playlist that is gone. */
  async function refreshQueue() {
    if (queueFrom === undefined || queueFrom === null) return;
    if (!playlists.some((p) => p.id === queueFrom)) {
      queueFrom = undefined;
      queueItems = [];
      try {
        localStorage.removeItem(QUEUE_KEY);
      } catch {
        // as above
      }
      return;
    }
    queueItems = await invoke<MediaRow[]>("playlist_items", { id: queueFrom });
  }

  const mb = (n: number | null) => (n == null ? "—" : (n / 1_048_576).toFixed(1) + " MB");

  function duration(s: number | null) {
    if (s == null) return "";
    return `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
  }

  async function refreshJobs() {
    try {
      jobs = await invoke<Job[]>("list_jobs");
      if (pendingSwap) swapLanded(pendingSwap);
    } catch (e) {
      error = String(e);
    }
  }

  /** The MP3 made from a video has landed, or failed (#162). */
  function swapLanded(s: { jobId: number; mediaId: number; title: string; bytes: number | null }) {
    const j = jobs.find((j) => j.id === s.jobId);
    if (j?.status === "done") {
      pendingSwap = null;
      notice = `The MP3 of “${s.title}” is in the library. The video still takes ${s.bytes ? size(s.bytes) : "its space"} until you remove it.`;
      swapOffer = { mediaId: s.mediaId, notice };
    } else if (j?.status === "failed") {
      pendingSwap = null;
      error = `The MP3 of “${s.title}” could not be made: ${j.error ?? "the download failed"}`;
    }
  }

  /** Make an MP3 of a video already in the library, from the file on disk (#162, D80). */
  async function audioFromVideo(t: MediaRow) {
    clearNotice();
    try {
      const made = await invoke<{ job_id: number; title: string; bytes: number | null }>("audio_from_video", { id: t.id });
      pendingSwap = { jobId: made.job_id, mediaId: t.id, title: made.title, bytes: made.bytes };
      notice = `Making an MP3 of “${made.title}”. When it lands, this offers to remove the video.`;
      refreshJobs();
    } catch (e) {
      notice = e instanceof Error ? e.message : String(e);
    }
  }
  async function refreshLibrary() {
    tracks = await invoke<MediaRow[]>("list_tracks");
    // The row the message was about may have been removed from another
    // window (Main's strip, the video's); a message about a row that is not
    // there any more is noise.
    if (missing && !tracks.some((t) => t.id === missing!.id)) missing = null;
    playlists = await invoke<Playlist[]>("list_playlists");
    roots = await invoke<Root[]>("list_roots");
    // A drive back in: nothing left to show greyed, so the next time one goes
    // out its tracks are hidden again, as the person first found them (D143).
    if (!out.size) showOut = false;
    // A check on a row that has gone (removed elsewhere, pruned) is dropped,
    // and so is one on a row its drive just took out of sight (D143); the
    // others keep their check across the refresh.
    if (selected.length) selected = selected.filter((id) => tracks.some((t) => t.id === id && (showOut || here(t))));
    if (selectedList != null) await openList(selectedList);
    await refreshQueue();
  }

  /**
   * A skin the classic windows could not wear (#107, D225). They keep the one
   * they had, or Eyewall at launch; this is the window that can say why, and
   * the pick is put back to what they wear. All three report the same
   * failure, so the first to arrive does it and the others name a skin that
   * is not picked any more.
   */
  function skinRefused(r: Refused) {
    if (r.id !== skin) return;
    notice = sayRefused(r);
    if (r.kept === r.id) return;
    skin = r.kept;
    invoke("set_skin", { id: r.kept }).catch(() => {});
  }

  onMount(() => {
    applyTheme("eyewall");
    refreshJobs();
    refreshLibrary();
    invoke<string>("library_path").then((p) => (libraryPath = p));
    refreshDownloadDir();
    refreshStorage();
    refreshFailures();
    invoke<string>("get_theme").then((t) => {
      theme = isWearable(t) ? t : "eyewall";
      applyTheme(theme);
    });
    // The library is open from launch, so it is the one that gives a made
    // skin's picture its room (D127) before anything else asks.
    invoke<string>("get_skin").then(async (s) => {
      skin = s;
      const ready = await readyPicture(s);
      // The windows opened wearing it before its sheet was given room: again.
      if (ready.redrawn) await invoke("set_skin", { id: s });
      // Looked at from here as well (D225). The windows are in Eyewall by now
      // if they could not wear it, but one that said so before this window was
      // listening was never heard, and the next launch went the same way.
      await checkSkin(s).catch((e) => skinRefused({ id: s, reason: reasonOf(e), kept: "eyewall" }));
    });
    // The switches as they were left (#115). Tell the playlist window once
    // they are known, since it may already have asked.
    invoke<{ shuffle: boolean; repeat: string }>("get_play_mode").then((m) => {
      shuffle = m.shuffle;
      repeat = isRepeat(m.repeat) ? m.repeat : "off";
      if (shuffle) reshuffle(current?.id ?? null);
      announceMode();
    });

    const subs = [
      listen("jobs-changed", () => {
        refreshJobs();
        // A drive coming back, or a download waiting for one, shows here.
        refreshDownloadDir();
        refreshStorage();
      }),
      // The theme and skin are picked in the settings window (#233); this
      // window wears the one and keeps track of the other.
      listen<string>("theme:changed", (e) => {
        if (!isWearable(e.payload)) return;
        theme = e.payload;
        applyTheme(theme);
      }, { target: { kind: "WebviewWindow", label: "library" } }),
      listen<string>("skin:changed", (e) => (skin = e.payload), {
        target: { kind: "WebviewWindow", label: "library" },
      }),
      // The library on the pipe (#182): Rust relays what plays, to here.
      listen<number>("pipe:queue-playlist", (e) => pipeQueuePlaylist(e.payload), {
        target: { kind: "WebviewWindow", label: "library" },
      }),
      listen<number>("pipe:play-media", (e) => pipePlayMedia(e.payload), {
        target: { kind: "WebviewWindow", label: "library" },
      }),
      listen("library-changed", () => {
        refreshLibrary();
        // The drive downloads go to may be what came, went or woke (D218).
        refreshDownloadDir();
        refreshStorage();
      }),
      // A check marked something, or cleared it (#164): the rows wear it.
      listen("integrity:changed", () => {
        refreshLibrary();
      }),
      // The marks themselves, on whatever can bring one or take one away
      // (D211): a check, and the rows changing from any window, which is all
      // this one hears of a row removed in Main or the video window, and the
      // only one of the two that follows a download that landed marked.
      // Listened to by name, since the prep window listens for
      // `library-changed` too and a listener that names no window takes an
      // emit aimed at another.
      ...MARKS_READ_ON.map((event) =>
        listen(event, () => refreshFailures(), { target: { kind: "WebviewWindow", label: "library" } }),
      ),
      listen<{ looked: number; failed: number }>("integrity:progress", (e) => {
        notice = `Checking\u2026 ${e.payload.looked} looked at, ${e.payload.failed} failed so far.`;
      }),
      listen<Report>("integrity:done", (e) => {
        checking = false;
        // What an earlier check marked is still listed above this line, and
        // a pass does not look at those files again.
        notice = doneLine(e.payload, failures.length);
      }),
      // The quiet pass after launch speaks through its marks, except for a
      // file it could not read, which has none (D205).
      listen<Report>("integrity:quiet", (e) => quietDone(e.payload)),
      // A root's watch saw files leave (#111): counted and offered, the way
      // a click on the root offers it, never dropped.
      listen<{ root_id: number; root: string; missing: number }>("library-watched", (e) => watchedGone(e.payload)),
      // Playback lives in the Main window (D5); this window is the remote.
      // Main asks for the next or previous track because the play order —
      // which list is showing — is known only here.
      listen<number>("player:step", (e) => step(e.payload)),
      // A track finishing on its own is not a press of Next: repeat one
      // plays it again, and only an ending says so (#115).
      listen("player:ended", ended),
      // Play from a standing start, from any transport (#116): nothing
      // loaded, or stopped on the track it names.
      listen<number | null>("player:start", (e) => start(e.payload ?? null)),
      // The playlist window's selected row, kept so a standing start begins
      // there, and its shuffle and repeat buttons.
      listen<number | null>("queue:select", (e) => (picked = e.payload === current?.id ? null : e.payload)),
      listen("play:shuffle", () => setMode(!shuffle, repeat)),
      listen("play:repeat", () => setMode(shuffle, nextRepeat(repeat))),
      listen("play:hello", announceMode),
      // ...and says what it is playing, so the row can light up and its
      // button can show pause.
      listen<{ id: number | null; playing: boolean }>("player:now", (e) => {
        nowId = e.payload.id;
        isPlaying = e.payload.playing;
      }),
      // ...and when it could not open the file (#43), so the row's window can
      // offer to remove the row (#78).
      listen<{ id: number; title: string }>("player:missing", async (e) => {
        // A file on a drive that is out is not gone, and not a row to offer
        // to remove (D143), and nor is one this computer cannot play (D259).
        // With a drive out the roots are listed again too: it went since they
        // were last looked at, or this row would not have played.
        const id = (missingAsked = e.payload.id);
        const file = await invoke<TrackFile | null>("track_file", { id }).catch(() => null);
        // By now another track may have been started, or this one removed.
        if (missingAsked !== id || !tracks.some((t) => t.id === id)) return;
        missing = { ...e.payload, file };
        if (file?.is === "away") refreshLibrary();
      }),
      // ...and hands a track that failed to open back here when Play is
      // pressed on it, on Main, the strip, the tray or the pipe (D209). The
      // row is opened as it is now, not from the path Main was handed before
      // the failure: its drive may have come back under another letter since
      // (D143). `play` takes the verdict above with it, and says so instead
      // of trying when the drive is still out. It also uses up the pick, as
      // it must for a track beginning, and this is not one: the pick is put
      // back as it was. A row that has gone from the library has nothing to
      // open, so Main is told to let go of the track, as `removeTracks` tells
      // it. The answer is `handedBack`'s, under test.
      listen<number>("player:reopen", (e) => {
        const answer = handedBack(e.payload, queue, tracks, picked);
        if ("letGo" in answer) {
          emitTo("main", "player:removed", answer.letGo).catch(() => {});
          return;
        }
        play(answer.open);
        picked = answer.pick;
      }),
      // A drive came back under another letter, and its root moved with it (D143).
      listen<{ label: string; to: string }[]>("library-moved", (e) => {
        notice = e.payload.map((m) => `${m.label} is at ${m.to} now, where its drive came back.`).join(" ");
      }),
      listen<Refused>("skin:failed", (e) => skinRefused(e.payload)),
      // The classic playlist window mirrors the list showing here. It asks
      // once on mount, in case the first broadcast went out before it had a
      // listener, and sends its clicks back here so the audio/video branch
      // stays in one place.
      listen("queue:hello", () => announceQueue(true)),
      // The playlist window's SEL (D124): make the list showing here the
      // queue, without playing anything. What is playing keeps playing; the
      // playlist window shows the new list, and Next walks it.
      listen("queue:load-selected", adoptShowingAsQueue),
      listen<number>("queue:play", (e) => {
        const t = queue.find((x) => x.id === e.payload);
        // Playing from the playlist window fixes the queue it shows (D120).
        if (queueFrom === undefined) adoptShowingAsQueue();
        // A double-click on a row is a person's press, like a row's button.
        if (t) play(t, true);
      }),
      // The playlist window edits the list it shows, which is the queue, not
      // whatever the library happens to be showing (D120); and it names that
      // list, the row and its track, so an edit made before its last one was
      // drawn back lands on the row pointed at or nowhere (#252, D197).
      listen<{ listId: number; item: number; id: number }>("queue:remove", (e) =>
        removeRow(e.payload.listId, e.payload.item, e.payload.id),
      ),
      // A drop names the showing rows either side of it, so the ones on a
      // drive that is out keep their places (D143).
      listen<{ listId: number; item: number; id: number; place: Place }>("queue:move", (e) =>
        moveRow(e.payload.listId, e.payload.item, e.payload.id, e.payload.place),
      ),
    ];
    // The DB is the source of truth for progress, and it's written throttled
    // to ~4Hz. Polling it while work is in flight beats trying to reconcile a
    // firehose of events against rows that may have been resumed from a
    // previous run.
    const tick = setInterval(() => {
      if (active.length) refreshJobs();
      // The meter follows a download as it writes, every few seconds (#162).
      if (active.length && Date.now() - storageAt > 5000) refreshStorage();
    }, 400);
    // A finished download leaves the list five minutes after it lands. Rust
    // applies that cutoff (jobs::list), but only when asked, and the poll
    // above stops asking the moment the queue empties, so the finished rows
    // sat there until the next download or a relaunch. While any are showing
    // and nothing is in flight, ask again now and then. The cutoff stays in
    // Rust; this only keeps asking.
    const age = setInterval(() => {
      if (!active.length && jobs.some((j) => j.status === "done")) refreshJobs();
    }, 15_000);

    return () => {
      clearInterval(tick);
      clearInterval(age);
      subs.forEach((s) => s.then((f) => f()));
    };
  });

  async function add() {
    const u = url.trim();
    if (!u) return;
    error = null;
    // A URL carrying a list is read first and downloaded second (#137).
    if (isList(u)) {
      await readList(u);
      return;
    }
    await queueOne(u);
  }
  /**
   * A pasted playlist, read before anything downloads (#137, architecture.md
   * phase 1: "a 200-video playlist that starts downloading on paste is
   * hostile"). One probe gets the whole list; nothing is fetched until a
   * person says which of it they want.
   */
  type ListItem = {
    id: string;
    title: string;
    url: string;
    duration_s: number | null;
    /** Held in the library as audio, and as video: per kind (D139). */
    have_audio: boolean;
    have_video: boolean;
    missing: string | null;
  };
  type ListProbe = { id: string; title: string; uploader: string | null; items: ListItem[] };
  let list = $state<ListProbe | null>(null);
  let listPick = $state(new SvelteSet<string>());
  let listBusy = $state(false);

  const isList = (u: string) => /[?&]list=/.test(u);
  let listTotal = $derived(
    (list?.items ?? [])
      .filter((i) => listPick.has(i.id))
      .reduce((n, i) => n + (i.duration_s ?? 0), 0),
  );
  // "In the library" is per kind, and follows the video checkbox (D139): the
  // MP3 of a video is not the video (D80).
  const held = (i: ListItem) => (wantVideo ? i.have_video : i.have_audio);
  const newFor = (items: ListItem[]) => items.filter((i) => !held(i) && !i.missing).map((i) => i.id);
  // Whether a person has changed the picks since the list was read. Until
  // they have, ticking video re-picks it for that kind.
  let listPickTouched = false;
  $effect(() => {
    void wantVideo;
    untrack(() => {
      if (list && !listPickTouched) listPick = new SvelteSet(newFor(list.items));
    });
  });
  let listHave = $derived((list?.items ?? []).filter(held).length);
  // What the picked entries will take, at this library's own rate for the
  // kind being queued, and what that does to the budget (#162).
  let listEstimate = $derived(
    storage && list
      ? estimate(
          list.items.filter((i) => listPick.has(i.id)).map((i) => i.duration_s),
          wantVideo ? storage.video_bps : storage.audio_bps,
        )
      : null,
  );
  let listPressure = $derived(storage && listEstimate ? pressure(storage, listEstimate.bytes) : null);

  /** mm:ss, or a dash for an entry yt-dlp gave no duration. */
  const dur = (s: number | null) =>
    s == null ? "—" : `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
  /** The same total, long enough to need hours. */
  function runtime(s: number): string {
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    return h ? `${h}h ${m}m` : `${m}m ${Math.floor(s % 60)}s`;
  }

  async function readList(u: string) {
    listBusy = true;
    notice = "Reading the list\u2026";
    try {
      const probe = await invoke<ListProbe>("probe_playlist", { url: u });
      list = probe;
      // Everything the library does not already have, which is what a second
      // import of the same list should offer.
      // What is new and what YouTube described; an entry it gave no details
      // for is usually gone, and queueing it only makes a failed row (D119).
      listPick = new SvelteSet(newFor(probe.items));
      listPickTouched = false;
      notice = null;
    } catch (e) {
      // A mix YouTube makes up as it goes, or a list that cannot be read.
      // The video itself is still worth queueing — unless the URL is nothing
      // but a list, in which case there is no video to fall back to (#137).
      notice = e instanceof Error ? e.message : String(e);
      if (await invoke<boolean>("names_a_video", { url: u })) await queueOne(u);
    } finally {
      listBusy = false;
    }
  }

  async function queueOne(u: string) {
    try {
      const { id, already } = await invoke<{ id: number; already: boolean }>("enqueue_url", { url: u, wantVideo });
      url = "";
      refreshJobs();
      // Queued before and not finished (D222): the row that is there is the
      // one, and nothing was added to warn about.
      if (already) {
        notice = "That link is already in Downloads.";
        return;
      }
      // Its size is not known until it is probed, so the warning is about
      // where the budget stands now. It is queued either way (#162).
      await refreshStorage();
      const p = storage ? pressure(storage, 0) : null;
      if (storage && p) {
        warnAbout(`${sayPressure(p, storage, 0)} Queued anyway.`, wantVideo ? [id] : [], null);
      }
    } catch (e) {
      error = String(e);
    }
  }

  /**
   * A storage warning in the notice line (#162, D138): the download is
   * already queued, and the way out is offered beside it when it is a video.
   */
  function warnAbout(text: string, videoIds: number[], videoBytes: number | null) {
    const way = videoIds.length && storage ? sayAudio(storage, videoBytes) : null;
    notice = way ? `${text} ${way}` : text;
    warnNotice = notice;
    pendingAudio = videoIds.length ? { ids: videoIds, notice } : null;
  }

  async function refreshStorage() {
    storageAt = Date.now();
    try {
      storage = await invoke<StorageStatus>("storage_status");
    } catch {
      // The meter keeps its last figures; nothing else depends on it.
    }
  }

  // A double-click is one press (D215). An action made with `onPress` is
  // handed the click that asked for it and is run for the first click of a
  // multi-click and no later one; and once one has run, this window lets no
  // later click of that multi-click reach anything, whatever has been drawn
  // under the pointer by then. One for the window: the buttons are under
  // "stopping downloads" further down.
  const onPress = firstPresses(window);

  /** Where a new playlist is named (#187, D271). What asks for a name is behind
   * `onPress`, so that no second click of a double-click lands in the box. */
  let nameBox: NameBox;
  const saveSmart = onPress(keepSearch);

  /**
   * Make downloads audio only: the way out a warning offers, or a job's own
   * button. Not run for the second click of a double-click (D215, `onPress`):
   * on a running row that click found the download the first had just paused,
   * switched it where it stood, and left the first nothing to resume.
   */
  const makeAudio = onPress(async (ids: number[]) => {
    type Switched = { id: number; outcome: string; leftovers: { path: string; bytes: number }[] };
    pendingAudio = null;
    try {
      const done = await invoke<Switched[]>("make_audio_only", { ids });
      const switched = done.filter((d) => d.outcome === "switched");
      const finished = done.filter((d) => d.outcome === "finished").length;
      const left = done.flatMap((d) => d.leftovers);
      const said: string[] = [];
      if (switched.length) {
        said.push(
          switched.length === 1 ? "It will download as audio only." : `${switched.length} will download as audio only.`,
        );
      }
      if (finished) said.push(finished === 1 ? "One had already finished as a video." : `${finished} had already finished as videos.`);
      if (left.length) {
        const bytes = left.reduce((n, l) => n + l.bytes, 0);
        const more = left.length > 1 ? ` and ${left.length - 1} more` : "";
        said.push(
          `The video download had already written ${size(bytes)} (${left[0].path}${more}). Delete ${left.length === 1 ? "it" : "them"} by hand to get the space back.`,
        );
      }
      notice = said.join(" ") || "Nothing to change: those are audio already.";
      warnNotice = null;
      refreshJobs();
      refreshStorage();
    } catch (e) {
      error = String(e);
    }
  });

  function editCeiling() {
    ceilingGb = storage?.ceiling ? Math.round(storage.ceiling / 1024 ** 3) : null;
    ceilingEditing = true;
  }

  /** A ceiling on the whole library, in GB; empty or zero takes it away. It warns, and never holds a download. */
  async function saveCeiling() {
    const gb = ceilingGb != null && ceilingGb > 0 ? ceilingGb : null;
    try {
      storage = await invoke<StorageStatus>("set_storage_ceiling", { bytes: gb == null ? null : Math.round(gb * 1024 ** 3) });
      ceilingEditing = false;
      notice = gb == null
        ? "No ceiling: the download drive's room is the limit, with a warning at 85% full."
        : `The library's ceiling is ${size(gb * 1024 ** 3)}. Going past it warns, and never stops a download.`;
    } catch (e) {
      error = String(e);
    }
  }

  async function queueList() {
    if (!list) return;
    const picked = list.items.filter((i) => listPick.has(i.id));
    if (picked.length === 0) return;
    listBusy = true;
    // Worked out before the list goes, against the budget as it stands.
    const est = listEstimate;
    const p = listPressure;
    try {
      const made = await invoke<{ playlist_id: number; queued: number; ids: number[] }>("enqueue_playlist", {
        name: list.title,
        urls: picked.map((i) => i.url),
        wantVideo,
      });
      notice = `Queued ${made.queued} of ${list.items.length} into "${list.title}". They land in that playlist as each one finishes.`;
      if (storage && est && p) {
        warnAbout(`${notice} ${sayPressure(p, storage, est.bytes)}`, wantVideo ? made.ids : [], est.bytes);
      }
      list = null;
      url = "";
      refreshJobs();
      refreshLibrary();
    } catch (e) {
      error = String(e);
    } finally {
      listBusy = false;
    }
  }

  function pickAll(which: "all" | "none" | "new") {
    if (!list) return;
    listPickTouched = true;
    const keep = which === "all" ? list.items.map((i) => i.id) : which === "new" ? newFor(list.items) : [];
    listPick = new SvelteSet(keep);
  }

  // The last `queue:set` sent, as sent. Plain, not $state: the effect below
  // must not hear itself.
  let queueSent = "";

  /**
   * Broadcast the play queue, as the playlist window sees it (D120); only
   * when it differs from the last one sent, unless a window asks (D67). A
   * refresh assigns the playlists and the roots before it reads the new
   * order, and each of those re-ran this with the order from before (#252).
   */
  function announceQueue(force = false) {
    // A queue that follows the list showing waits for its rows: the playlist
    // window was sent the new list's name with the old one's rows first.
    const coming = queueFrom === undefined && selectedList != null && listItemsOf !== selectedList;
    if (coming && !force) return;
    const name =
      queueListId == null ? "Library" : (playlists.find((p) => p.id === queueListId)?.name ?? "Playlist");
    const items = queue.map((t) => ({
      id: t.id,
      title: t.title,
      uploader: t.uploader,
      duration_s: t.duration_s,
      kind: t.kind,
      item: t.item,
    }));
    // A smart queue is played and never edited by hand (#165): the playlist
    // window turns REM and its drag off for it.
    const smart = playlists.find((p) => p.id === queueListId)?.smart ?? false;
    // Built whole before the check, so the effect still tracks all of it.
    const payload = { name, listId: queueListId, smart, items };
    const json = JSON.stringify(payload);
    if (!force && json === queueSent) return;
    queueSent = json;
    emit("queue:set", payload).catch(() => {});
  }

  // Re-broadcast whenever the queue changes: a list switch, a scan, a
  // reorder, a removal.
  $effect(() => {
    announceQueue();
  });

  async function openList(id: number | null) {
    selectedList = id;
    if (ruleFor !== null && ruleFor !== id) cancelRule();
    let rows: MediaRow[] = [];
    try {
      if (id != null) rows = await invoke<MediaRow[]>("playlist_items", { id });
    } catch (e) {
      // A smart list whose stored rule does not read says why (#165).
      notice = e instanceof Error ? e.message : String(e);
    }
    // Another was opened while these were read, and it is the one showing.
    if (selectedList !== id) return;
    listItems = rows;
    listItemsOf = id;
  }

  // ---- managing the playlists themselves (D116) ----
  //
  // Rename in place, delete with a question, and drag to put them in order.
  // The same pointer-capture drag the rows of a playlist use, for the same
  // reason: HTML5 drag and drop is eaten by the webview's drop handler.
  let renaming = $state<number | null>(null);
  let renameTo = $state("");
  let listMenuFor = $state<number | null>(null);
  let listDragId = $state<number | null>(null);
  let listDropAt = $state<number | null>(null);
  let navEl: HTMLElement;

  function startRename(p: Playlist) {
    listMenuFor = null;
    renaming = p.id;
    renameTo = p.name;
  }

  async function finishRename(save: boolean) {
    const id = renaming;
    renaming = null;
    if (!save || id == null) return;
    const was = playlists.find((p) => p.id === id)?.name;
    const name = renameTo.trim();
    if (!name || name === was) return;
    try {
      await invoke("rename_playlist", { id, name });
    } catch (e) {
      notice = `That name was refused: ${e instanceof Error ? e.message : String(e)}`;
    }
    refreshLibrary();
  }

  async function deleteList(p: Playlist) {
    listMenuFor = null;
    const tracks = p.count === 1 ? "Its 1 track stays" : `Its ${p.count} tracks stay`;
    const yes = await ask(`Delete the playlist "${p.name}"?\n\n${tracks} in the library.`, {
      title: "Delete playlist",
      kind: "warning",
      okLabel: "Delete playlist",
      cancelLabel: "Keep",
    });
    if (!yes) return;
    try {
      await invoke("delete_playlist", { id: p.id });
      if (selectedList === p.id) await openList(null);
      notice = `Deleted "${p.name}". ${tracks} in the library.`;
    } catch (e) {
      notice = `Couldn't delete "${p.name}": ${e instanceof Error ? e.message : String(e)}`;
    }
    refreshLibrary();
  }

  function listGripDown(e: PointerEvent, i: number) {
    if (e.button !== 0) return;
    e.preventDefault();
    const p = playlists[i];
    const grip = e.currentTarget as HTMLElement;
    grip.setPointerCapture(e.pointerId);
    listDragId = p.id;
    listDropAt = i;
    const onMove = (ev: PointerEvent) => {
      const rows = Array.from(navEl.querySelectorAll<HTMLElement>(".plrow[data-idx]"));
      let at = rows.length;
      for (const r of rows) {
        const b = r.getBoundingClientRect();
        if (ev.clientY < b.top + b.height / 2) {
          at = Number(r.dataset.idx);
          break;
        }
      }
      listDropAt = at;
    };
    const onUp = async () => {
      grip.removeEventListener("pointermove", onMove);
      grip.removeEventListener("pointerup", onUp);
      grip.removeEventListener("pointercancel", onUp);
      const at = listDropAt ?? i;
      listDragId = null;
      listDropAt = null;
      // An index among the rows as they stand; the row leaves first, so a
      // target below it shifts up by one.
      const dest = at > i ? at - 1 : at;
      if (dest === i) return;
      await invoke("move_playlist", { id: p.id, to: dest });
      refreshLibrary();
    };
    grip.addEventListener("pointermove", onMove);
    grip.addEventListener("pointerup", onUp);
    grip.addEventListener("pointercancel", onUp);
  }

  // ---- stopping downloads (D117) ----
  //
  // Pause stops the download and keeps its bytes, Resume picks them up,
  // Cancel drops the job. An import of a playlist is many jobs, so it also
  // gets one line that does the same to all of them at once: a Pause button
  // that flickers past while each 40-second job runs is not a way to stop 40.
  //
  // A double-click is one press (D215). A stop does not wait for the download
  // to be ended (D210), so the list is redrawn between the two clicks and the
  // second lands on what the first one drew: the Resume where Pause was, the
  // Cancel of the row that moved up, or, when the row that went was the last,
  // the library that rose into its place. Each action here is made with
  // `onPress`: it is handed the click that asked for it, is not run for the
  // second or a later click of a multi-click, and once it has run the window
  // lets no later click of that multi-click reach anything else either.
  // Clearing a finished row is not one of them: it loses nothing, and Dismiss
  // pressed quickly down a list of finished rows is how they are cleared.
  /** Clear finished downloads from the list before their five minutes are up. */
  async function dismissJobs(ids: number[]) {
    try {
      await invoke<number>("dismiss_jobs", { ids });
      jobs = jobs.filter((j) => !(ids.includes(j.id) && j.status === "done"));
    } catch (e) {
      error = String(e);
    }
  }

  const downloadAgain = onPress(redownload);

  const jobAction = onPress(async (cmd: "pause_job" | "resume_job" | "cancel_job" | "retry_job", id: number) => {
    try {
      await invoke(cmd, { id });
    } catch (e) {
      error = String(e);
    }
    refreshJobs();
  });

  type Import = {
    id: number;
    name: string;
    left: number;
    running: number;
    queued: number;
    paused: number;
    failed: number;
    done: number;
  };
  // Every playlist import with something still to do, in the order its jobs
  // appear. One job on its own is just a row; the header starts at two.
  let imports = $derived.by(() => {
    const by = new Map<number, Import>();
    for (const j of jobs) {
      if (j.playlist_id == null) continue;
      const g =
        by.get(j.playlist_id) ??
        { id: j.playlist_id, name: j.playlist_name ?? "Playlist", left: 0, running: 0, queued: 0, paused: 0, failed: 0, done: 0 };
      g[j.status] += 1;
      if (j.status !== "done") g.left += 1;
      by.set(j.playlist_id, g);
    }
    return [...by.values()].filter((g) => g.left > 0 && g.left + g.done >= 2);
  });

  // The rule comes before the question, so a double-click on Cancel the rest
  // asks once.
  const importAction = onPress(async (g: Import, action: "pause" | "resume" | "cancel") => {
    if (action === "cancel") {
      const yes = await ask(
        `Cancel the ${g.left} unfinished ${g.left === 1 ? "download" : "downloads"} of "${g.name}"?\n\n` +
          `What already finished stays in the library and in the playlist.`,
        { title: "Cancel import", kind: "warning", okLabel: "Cancel downloads", cancelLabel: "Keep going" },
      );
      if (!yes) return;
    }
    try {
      const n = await invoke<number>("playlist_jobs", { playlistId: g.id, action });
      const verb = action === "pause" ? "Paused" : action === "resume" ? "Resumed" : "Cancelled";
      notice = `${verb} ${n} ${n === 1 ? "download" : "downloads"} of "${g.name}".`;
    } catch (e) {
      error = String(e);
    }
    refreshJobs();
  });

  const newList = onPress(async () => {
    const name = await nameBox.ask("Playlist name");
    if (!name) return;
    error = null;
    try {
      await invoke("create_playlist", { name });
    } catch (e) {
      error = String(e);
    }
    refreshLibrary();
  });

  /** From a row's "+" menu: make the list and put this track in it, one step. */
  const newListWith = onPress(async (mediaId: number) => {
    const name = await nameBox.ask("Playlist name");
    if (!name) return;
    error = null;
    try {
      const id = await invoke<number>("create_playlist", { name });
      await invoke("add_to_playlist", { playlistId: id, mediaId });
    } catch (e) {
      error = String(e);
    }
    refreshLibrary();
  });

  // Reorder by dragging the grip. Pointer events rather than HTML5 drag and
  // drop: on Windows the webview's own drop handler eats HTML5 drags unless
  // it is switched off for the window, and this needs no such switch. The
  // grip captures the pointer, every move re-reads the rows' midpoints to
  // find the insertion index, and release asks Rust to move the row.
  function gripDown(e: PointerEvent, i: number) {
    if (e.button !== 0 || selectedList == null) return;
    const t = shown[i];
    if (t.item == null) return;
    e.preventDefault();
    // The list, the row, and the showing rows either side of where it would
    // land, by name (#252, D197).
    const listId = selectedList;
    const item = t.item;
    let above: number | null = null;
    let below: number | null = item;
    const grip = e.currentTarget as HTMLElement;
    grip.setPointerCapture(e.pointerId);
    dragItem = item;
    dropAt = i;

    const onMove = (ev: PointerEvent) => {
      const rows = Array.from(rowsEl.querySelectorAll<HTMLElement>("li[data-idx]"));
      let at = rows.length;
      for (const r of rows) {
        const b = r.getBoundingClientRect();
        if (ev.clientY < b.top + b.height / 2) {
          at = Number(r.dataset.idx);
          break;
        }
      }
      dropAt = at;
      ({ above, below } = between(
        rows.map((r) => (r.dataset.item ? Number(r.dataset.item) : null)),
        at,
      ));
    };
    const onUp = () => {
      grip.removeEventListener("pointermove", onMove);
      grip.removeEventListener("pointerup", onUp);
      grip.removeEventListener("pointercancel", onUp);
      dragItem = null;
      dropAt = null;
      const place = placeFor(item, above, below);
      if (place) moveRow(listId, item, t.id, place);
    };
    grip.addEventListener("pointermove", onMove);
    grip.addEventListener("pointerup", onUp);
    grip.addEventListener("pointercancel", onUp);
  }

  async function addTo(playlistId: number, mediaId: number) {
    await invoke("add_to_playlist", { playlistId, mediaId });
    refreshLibrary();
  }

  // A row is named by its own id and its track, and Rust finds it where it
  // is now, so a second edit made before the first is drawn back takes the
  // row pointed at, never the one that slid into its place (#252, D197). A
  // refusal is said, not swallowed: Rust turns away a hand edit on a smart
  // playlist (#165) whichever window asked.
  async function removeRow(listId: number | null, item: number, mediaId: number) {
    if (listId == null) return;
    await invoke("remove_playlist_item", { playlistId: listId, item, mediaId }).catch((e) => (notice = String(e)));
    refreshLibrary();
  }

  async function moveRow(listId: number | null, item: number, mediaId: number, place: Place) {
    if (listId == null) return;
    await invoke("move_playlist_item", { playlistId: listId, item, mediaId, place }).catch(
      (e) => (notice = String(e)),
    );
    refreshLibrary();
  }

  /** A row's own play button: play it, and make its list the queue (D120). */
  function playFromView(t: MediaRow) {
    adoptShowingAsQueue();
    play(t, true);
  }

  /**
   * Start a track or a video. `raise` is true only when the person pressed
   * play on that row (here, or a double-click in the playlist window): then
   * Main, or the video window, may come forward, without taking focus. A
   * track ending, Next, a standing start, the tray and the pipe never raise,
   * and nothing ever brings back a window the person minimised (#191, D152).
   */
  function play(t: MediaRow, raise = false) {
    // A new attempt clears the last verdict, whichever kind it was. Clearing
    // only inside the video branch left a video failure sitting over a later
    // audio play that worked.
    error = null;
    missing = null;
    missingAsked = null;
    // A row greyed because its drive is out does not play (D143). Its button
    // is off too; this is for anything else that asks.
    if (!here(t)) {
      const root = roots.find((r) => r.id === t.root_id);
      missing = { id: t.id, title: t.title, file: root ? { is: "away", drive: root.label } : null };
      return;
    }
    // The cursor moves for either kind, so next and prev walk on from a video
    // as well as from a track.
    current = t;
    // A track beginning uses up the pick: from here, Stop and Play means this.
    picked = null;
    // Video gets its own decorated OS window (D13) — it is deliberately not
    // part of the bond group, and the audio element here can't show it.
    if (t.kind === "video") {
      // Resolves when the window confirms the switch, rejects when it does
      // not (D68). Before this the call could not fail (D67), so a dead
      // window read as success.
      invoke("open_video", { id: t.id, raise }).catch((e) => (error = String(e)));
      // One transport (D69): a video starting pauses the audio. It does not
      // resume when the video ends or closes; the user restarts it.
      emitTo("main", "player:pause").catch(() => {});
      return;
    }
    emitTo("main", "player:load", { ...t, raise }).catch((e) => (error = String(e)));
  }

  // The row that is playing toggles instead of restarting.
  function toggle() {
    emitTo("main", "player:toggle").catch(() => {});
  }

  // ---- the play order (#115, #116, D97) ----
  //
  // The rules are in lib/playorder.ts, under test; these only hold the state
  // and turn an id back into a row.

  /** The sequence the transport walks right now. */
  function order(): number[] {
    return shuffle ? shuffleOrder : queue.map((t) => t.id);
  }

  function playId(id: number | null) {
    if (id == null) return;
    const t = queue.find((x) => x.id === id);
    if (t) play(t);
  }

  /** A fresh shuffle of the showing list, `first` leading when it is in it. */
  function reshuffle(first: number | null) {
    shuffleOrder = shuffled(
      queue.map((t) => t.id),
      first,
    );
  }

  /** Next and Previous, from Main, the strip, or the control pipe. */
  function step(delta: number) {
    const o = order();
    const at = current?.id ?? null;
    // Shuffle with repeat all, walking off the end of a lap: a new lap in a
    // new order, not the same order again, and never the song just heard
    // first when there is any other.
    if (shuffle && repeat === "all" && delta > 0 && at != null && o.indexOf(at) === o.length - 1) {
      reshuffle(null);
      if (shuffleOrder.length > 1 && shuffleOrder[0] === at) shuffleOrder.push(shuffleOrder.shift()!);
      playId(shuffleOrder[0] ?? null);
      return;
    }
    playId(stepId(o, at, delta, repeat === "all"));
  }

  /** A track finished on its own: repeat one plays it again (#115). */
  function ended() {
    // Shuffle with repeat all walks on through step(), which starts a fresh
    // lap when this one runs out.
    if (shuffle && repeat === "all") return step(1);
    playId(endedId(order(), current?.id ?? null, repeat));
  }

  /**
   * Play from a standing start (#116, D97): nothing loaded, or stopped on
   * `stoppedOn`. The row picked in the playlist window since the last track
   * began; else the stopped track, from the top; else the top of the list.
   * Main is the one transport (D81), so its button, the strip's and the
   * pipe's `play` all land here.
   */
  function start(stoppedOn: number | null) {
    // The first thing played, from anywhere, fixes the queue (D120); until then
    // it followed the list showing, and browsing would have swapped it.
    if (queueFrom === undefined) adoptShowingAsQueue();
    const pick = picked !== null && queue.some((t) => t.id === picked) ? picked : null;
    // From cold, a shuffle is a fresh lap led by the pick. Stopped, the lap
    // already running stands, as it would for a double-click: Previous still
    // walks back through what played.
    if (shuffle && stoppedOn === null) reshuffle(pick);
    const id = startId(order(), pick, stoppedOn);
    if (id === null) {
      notice = "Nothing to play: the playlist is empty.";
      return;
    }
    // The stopped track can be from a list no longer showing; it is still in
    // the library.
    const t = queue.find((x) => x.id === id) ?? tracks.find((x) => x.id === id);
    if (t) play(t);
  }

  function setMode(s: boolean, r: Repeat) {
    const turnedOn = s && !shuffle;
    shuffle = s;
    repeat = r;
    // Turning shuffle on mid-song keeps the song and shuffles what follows.
    if (turnedOn) reshuffle(current?.id ?? null);
    invoke("set_play_mode", { shuffle, repeat }).catch((e) => (error = String(e)));
    announceMode();
  }

  /** Tell every window the switches, so the playlist window's buttons follow. */
  function announceMode() {
    emit("play:mode", { shuffle, repeat }).catch(() => {});
  }

  // A different list, or rows in and out: a shuffle of the old list would walk
  // ids that are no longer there. Reshuffle around whatever is playing.
  let shownKey = $derived(queue.map((t) => t.id).join(","));
  $effect(() => {
    void shownKey;
    // Only the list is a dependency. Reading `shuffle` or `current` tracked
    // would reshuffle on every song change, and Previous would walk back
    // through an order that did not exist when those songs played.
    untrack(() => {
      if (shuffle) reshuffle(current?.id ?? null);
    });
  });

  /** A notice and the offers riding on it go together. */
  function clearNotice() {
    notice = null;
    error = null;
    pendingDelete = null;
    pendingPrune = null;
    pendingAudio = null;
    swapOffer = null;
  }

  /**
   * Take the row out of the library (#78). The file stays; the notice says
   * where, and offers the separate step. Playlist memberships go with the
   * row in Rust. Every window holding the track lets go of it.
   */
  let removing: number[] = [];
  async function removeTracks(asked: number[]) {
    // A press on Remove while the drive is still being asked about the last
    // one: those rows are going already.
    const ids = asked.filter((id) => !removing.includes(id));
    if (!ids.length) return;
    removing = [...removing, ...ids];
    clearNotice();
    // A track Download again… left without a file has none to say the place
    // of or to delete (D220). Its mark knows, and the mark goes with the row.
    const fileless = new Set(failures.filter((f) => f.gone).map((f) => f.id));
    try {
      const gone = await invoke<Removed[]>("remove_tracks", { ids });
      for (const id of ids) {
        emitTo("main", "player:removed", id).catch(() => {});
        emitTo("video", "hp://removed", id).catch(() => {});
        if (current?.id === id) current = null;
        if (missing?.id === id) missing = null;
      }
      selected = selected.filter((id) => !ids.includes(id));
      const kept = gone.filter((r) => !fileless.has(r.id));
      notice = removedLine(gone, kept.length);
      // Made with the line that says the files are still there (D211).
      pendingDelete = kept.length ? { files: kept, notice } : null;
      // A mark went with each row that had one.
      await refreshFailures();
      await refreshLibrary();
    } catch (e) {
      error = String(e);
    } finally {
      removing = removing.filter((id) => !ids.includes(id));
    }
  }

  /** The single-row form, for the "moved or deleted" message's button. */
  const removeTrack = (id: number) => removeTracks([id]);

  function toggleSelected(id: number) {
    selected = selected.includes(id) ? selected.filter((x) => x !== id) : [...selected, id];
  }

  // ---- adding a checked selection to a playlist (#114) ----
  //
  // The same checks that drive Remove (D84) drive this, and the same menu a
  // row's + opens: every playlist made by hand, then a new one named on the
  // spot. The tracks go in the order the list shows them, so a sort or a
  // search the person chose is the order they land in.
  let selMenu = $state(false);

  /** The checked ids in the order the list shows them; a check out of sight comes after, in library order. */
  function selectionInOrder(): number[] {
    const shownIds = visible.map((t) => t.id).filter((id) => selected.includes(id));
    const rest = tracks.map((t) => t.id).filter((id) => selected.includes(id) && !shownIds.includes(id));
    return [...shownIds, ...rest];
  }

  async function addSelectionTo(listId: number, name: string, ids = selectionInOrder()) {
    selMenu = false;
    if (!ids.length) return;
    clearNotice();
    try {
      const n = await invoke<number>("add_tracks_to_playlist", { playlistId: listId, mediaIds: ids });
      selected = [];
      notice = n === 1 ? `Added 1 track to “${name}”.` : `Added ${n} tracks to “${name}”.`;
      await refreshLibrary();
    } catch (e) {
      error = String(e);
    }
  }

  /** New playlist… from the bar: named, then filled, in one step. */
  const newListWithSelection = onPress(async () => {
    selMenu = false;
    // What is checked now. The library goes on while the box is open, and a
    // track loses its check when its drive goes out, but not its place in a
    // playlist (D143). One that has left the library would have them all
    // refused.
    const checked = selectionInOrder();
    const name = await nameBox.ask("Playlist name");
    if (!name) return;
    error = null;
    const ids = checked.filter((id) => tracks.some((t) => t.id === id));
    if (!ids.length) {
      notice = "No playlist was made: the checked tracks have left the library.";
      return;
    }
    try {
      const id = await invoke<number>("create_playlist", { name });
      await addSelectionTo(id, name, ids);
    } catch (e) {
      error = String(e);
    }
  });

  /**
   * The one destructive action in the app, and it reads like one: a warning
   * dialog that prints the path, with Keep as the safe answer. Rust refuses
   * anything outside a library root regardless. It deletes only for an offer
   * that is on its own line (D211), the one that says these files are still
   * on disk.
   */
  async function deleteFiles() {
    const offer = pendingDelete;
    if (!offer || !offerShowing(notice, [offer.notice])) return;
    const rs = offer.files;
    if (!rs.length) return;
    // Every path, in the dialog, up to a screenful; past that the list under
    // the notice has them all, and has had since the button was offered.
    const yes = await ask(deleteAsk(rs.map((r) => r.path)), {
      title: rs.length === 1 ? "Delete the file" : `Delete ${rs.length} files`,
      kind: "warning",
      okLabel: "Delete",
      cancelLabel: "Keep",
    });
    if (!yes) return;
    const failed: string[] = [];
    for (const r of rs) {
      try {
        await invoke("delete_media_file", { path: r.path });
      } catch (e) {
        failed.push(String(e));
      }
    }
    pendingDelete = null;
    const done = rs.length - failed.length;
    notice = rs.length === 1 && !failed.length ? `Deleted ${rs[0].path}` : `Deleted ${done} of ${rs.length} files.`;
    if (failed.length) error = failed.join("\n");
  }

  /**
   * After a rescan found rows whose files are gone: drop them. Only for an
   * offer that is on its own line (D211), the one that counted them.
   */
  async function pruneMissing() {
    const p = pendingPrune;
    if (!p || !offerShowing(notice, [p.notice])) return;
    try {
      const n = await invoke<number>("prune_root", { rootId: p.rootId });
      pendingPrune = null;
      notice = `Removed ${n} row${n === 1 ? "" : "s"} whose file${n === 1 ? " is" : "s are"} gone. The playlists closed up around ${n === 1 ? "it" : "them"}.`;
      // A mark went with each row that had one.
      await refreshFailures();
      await refreshLibrary();
    } catch (e) {
      error = String(e);
    }
  }

  async function addFolder() {
    // Clear first. Leaving the previous run's notice on screen while a new one
    // is in flight is how a no-op reads as a success.
    clearNotice();

    const picked = await openDialog({ directory: true, multiple: false, title: "Add a music folder" });

    // A cancel and a dialog that failed to return a path both arrive here, and
    // returning silently made them indistinguishable — from each other and from
    // a scan that ran and found nothing. That is exactly how a folder that
    // imports perfectly well when handed straight to the scanner can look like
    // it "silently does nothing" in the UI.
    if (picked === null || picked === undefined) {
      notice = "No folder chosen.";
      return;
    }
    if (typeof picked !== "string") {
      error = `The folder picker returned something unexpected: ${JSON.stringify(picked)}`;
      return;
    }

    scanning = true;
    try {
      reportScan(await invoke<ScanReport>("add_local_folder", { path: picked }), picked);
      await refreshLibrary();
    } catch (e) {
      error = String(e);
    } finally {
      scanning = false;
    }
  }

  /**
   * Look at a known root again: files dropped into the folder by hand since
   * it was last scanned come in, files taken out are counted. The roots are
   * watched while the app runs (#111), so this is for what changed while it
   * was closed, or on a drive that was unplugged, and for a file retagged in
   * place, which the watcher leaves alone.
   *
   * An unplugged drive is not offered: it is a missing root, not an empty
   * one (D28), and the scan could only fail to read it.
   */
  async function rescan(r: Root) {
    if (scanning || !r.present) return;
    clearNotice();
    scanning = true;
    try {
      reportScan(await invoke<ScanReport>("add_local_folder", { path: r.path, label: r.label }), r.path);
      await refreshLibrary();
    } catch (e) {
      error = String(e);
      // Most often the drive went out after the roots were last listed, and
      // the root should say so rather than still offering a rescan (D143).
      refreshLibrary();
    } finally {
      scanning = false;
    }
  }

  /** The one wording for what a scan found, however it was started. */
  function reportScan(r: ScanReport, where: string) {
    notice =
      r.found === 0
        ? `${where} — no audio or video files found in that folder or below it.`
        : `Scanned ${r.found} file${r.found === 1 ? "" : "s"} — ${r.added} added, ${r.updated} updated.`;
    // A known root, rescanned: rows whose files have left are counted, not
    // dropped. Dropping them is the offer beside the notice (#78).
    if (r.missing > 0) {
      notice += ` ${r.missing} row${r.missing === 1 ? "" : "s"} in the library point${r.missing === 1 ? "s" : ""} at a file that is gone.`;
      // Made with the whole line, so only once the count is on it (D211).
      pendingPrune = { rootId: r.root_id, count: r.missing, notice };
    }
  }

  /**
   * A root's watch counted rows whose files have gone (#111). The same words
   * and the same offer a rescan gives. A file to delete that is offered on
   * the line now is not pushed aside for it: the rows stay counted, and a
   * click on the root offers them again. It is asked of what is on screen
   * (D211): an offer to delete whose line has gone is still held, and while
   * the question was whether one was held, the watch said nothing until
   * something cleared it.
   */
  function watchedGone(g: { root_id: number; root: string; missing: number }) {
    if (offerShowing(notice, [pendingDelete?.notice])) return;
    notice = `${g.missing} row${g.missing === 1 ? "" : "s"} in ${g.root} point${g.missing === 1 ? "s" : ""} at a file that is gone.`;
    pendingPrune = { rootId: g.root_id, count: g.missing, notice };
  }

  // Cone (#85, D135): what the radar says, on the line under the paste box.
  // What it is centred on is picked in the settings window (#161, #233).
  let radar = $state<RadarStatus | null>(null);
  let radarNow = $state(Date.now());
  let radarSaid = $derived(theme === "cone" ? readout(radar, radarNow) : null);
  let alertsOld = $derived(alertsStale(radar, radarNow));

  $effect(() => {
    if (theme !== "cone") return;
    // Each status is read against the clock as it is when it arrives: the
    // tick below only runs under Cone, so `radarNow` may be hours old here,
    // and frames newer than it would read as a clock gone wrong (D208).
    const take = (s: RadarStatus) => {
      radarNow = Date.now();
      radar = s;
    };
    invoke<RadarStatus>("get_radar").then(take).catch(() => {});
    const sub = listen<RadarStatus>("radar:updated", (e) => take(e.payload), {
      target: { kind: "WebviewWindow", label: "library" },
    });
    const tick = setInterval(() => (radarNow = Date.now()), 20000);
    return () => {
      sub.then((off) => off());
      clearInterval(tick);
    };
  });

  /** Who a row is by, for the library list (#156): the artist, or for a
   * download without music metadata the channel. Left off when the title
   * already starts with it ("Artist - Song"), where it would only say it
   * twice. */
  function byline(t: { title: string; uploader: string | null }): string {
    const by = t.uploader?.trim();
    if (!by) return "";
    return t.title.toLowerCase().startsWith(by.toLowerCase()) ? "" : by;
  }

  /**
   * Where downloads go (#154, D136), shown in the footer. It is changed in the
   * settings window (#233); a chosen folder that is missing (a drive
   * unplugged) holds its downloads, and the footer says so.
   */
  let downloadDir = $state<{ path: string; chosen: boolean; present: boolean }>({
    path: "",
    chosen: false,
    present: true,
  });
  function refreshDownloadDir() {
    invoke<{ path: string; chosen: boolean; present: boolean }>("get_download_dir")
      .then((d) => {
        downloadDir = d;
        libraryPath = d.path;
      })
      .catch(() => {});
  }

  /** Open the library folder in Explorer (#155). Rust picks the folder. */
  async function openLibraryFolder() {
    try {
      await invoke("open_library_folder");
    } catch (e) {
      notice = `Could not open the library folder: ${e instanceof Error ? e.message : String(e)}`;
    }
  }

  /** The settings window (#233, D173): where everything the header used to
   * hold is now, brought forward if it is open. */
  function openSettings() {
    invoke("open_settings").catch((e) => (error = String(e)));
  }
</script>

<svelte:window
  onpointerdown={() => {
    addMenuFor = null;
    listMenuFor = null;
    selMenu = false;
  }}
  onkeydown={(e) => {
    // One press does one thing. It closes an open menu, or clears the search
    // or drops the edit it was pressed in, which says so by preventDefault;
    // only else does it clear the checks (D84). They outlast a search, and
    // clearing the search took them with it.
    if (e.key === "Escape") {
      const menu = addMenuFor != null || listMenuFor != null || selMenu;
      addMenuFor = null;
      listMenuFor = null;
      selMenu = false;
      if (!menu && !e.defaultPrevented) selected = [];
    }
    // Ctrl+F is where anyone looks for find (D121).
    if (findKey(e)) {
      e.preventDefault();
      searchEl?.focus();
      searchEl?.select();
    }
  }}
/>

<main>
  <header>
    <h1>hurricane-party</h1>
    <span class="ver">v{version} — now on Linux too, companions and all</span>
    <span class="spacer"></span>
    <!-- Prep mode (#163, D140): its own window, from here or the tray. -->
    <button class="prepbtn" onclick={() => invoke("open_prep").catch((e) => (error = String(e)))} title="Paste every link you want before a storm, see whether it fits, and save it all with one press">
      Hurricane Party Planning
    </button>
    <!-- Everything set once lives in the settings window (#233, D173). -->
    <button class="settings" onclick={openSettings} title="Theme, skin, glow, radar, companion and downloads">⚙ Settings</button>
  </header>

  <form onsubmit={(e) => { e.preventDefault(); add(); }}>
    <input bind:value={url} placeholder="Paste a URL — it queues, and survives a restart" />
    <label class="vid"><input type="checkbox" bind:checked={wantVideo} /> video</label>
    <button type="submit" disabled={!url.trim()}>Queue</button>
    <button type="button" onclick={addFolder} disabled={scanning}>
      {scanning ? "Scanning…" : "Add folder"}
    </button>
  </form>

<!-- A pasted list, before anything downloads (#137). Everything new is kept;
     what the library already has is offered but unchecked. -->
{#if list}
  <section class="listpick">
    <header>
      <strong>{list.title}</strong>
      <span class="dim">
        {list.items.length} {list.items.length === 1 ? "video" : "videos"}
        {#if listHave}· {listHave} already in the library{/if}
        {#if list.uploader}· {list.uploader}{/if}
      </span>
      <span class="spacer"></span>
      <span class="picks">
        <button class="mini" onclick={() => pickAll("all")}>All</button>
        <button class="mini" onclick={() => pickAll("new")}>New only</button>
        <button class="mini" onclick={() => pickAll("none")}>None</button>
      </span>
    </header>
    <ul>
      {#each list.items as item, i (item.id)}
        <li class:have={held(item)} class:gone={!!item.missing}>
          <input
            class="tick"
            type="checkbox"
            checked={listPick.has(item.id)}
            onchange={(e) => {
              listPickTouched = true;
              if (e.currentTarget.checked) listPick.add(item.id);
              else listPick.delete(item.id);
            }}
          />
          <span class="num">{String(i + 1).padStart(2, "0")}</span>
          <span class="what">{item.title}</span>
          {#if item.missing}
            <span
              class="tag gonetag"
              title={item.missing === "no details"
                ? `YouTube gave no title for ${item.id}. It is usually deleted or private, and sometimes age-restricted — check it to try anyway.`
                : `${item.id} is ${item.missing} on YouTube.`}
            >{item.missing}</span>
          {/if}
          {#if held(item)}
            <span class="tag">in the library</span>
          {:else if wantVideo ? item.have_audio : item.have_video}
            <!-- The other kind is here: why a familiar row is still checked (D139). -->
            <span class="tag other">{wantVideo ? "MP3" : "video"} in the library</span>
          {/if}
          <span class="dur">{dur(item.duration_s)}</span>
        </li>
      {/each}
    </ul>
    <footer>
      <button onclick={queueList} disabled={listBusy || listPick.size === 0}>
        {listBusy ? "Queueing\u2026" : `Queue ${listPick.size}`}
      </button>
      <span class="dim">
        {runtime(listTotal)} of {wantVideo ? "video" : "audio"}{listEstimate
          ? `, about ${size(listEstimate.bytes)}${listEstimate.unknown ? `, plus ${listEstimate.unknown} with no length` : ""}`
          : ""}
      </span>
      {#if listPressure && storage && listEstimate}
        <span class="budget warn">{sayPressure(listPressure, storage, listEstimate.bytes)}</span>
      {/if}
      <span class="spacer"></span>
      <button class="mini ghost" onclick={() => (list = null)}>Cancel</button>
    </footer>
  </section>
{/if}

  {#if radarSaid}
    <!-- Cone's readout and the Weather Service's alerts for the radar's state,
         or for the ZIP code's point (#85, #161). Each alert carries its issue
         time, and all of them are struck
         through once the fetch behind them is old: never a current-conditions
         claim (theme.md). -->
    <div class="radarline" class:warn={radarSaid.warn}>
      <span class="said">{radarSaid.text}</span>
      {#each (radar?.alerts ?? []).slice(0, 3) as a, i (i)}
        <span class="alert" class:old={alertsOld} title={a.headline ?? a.event}>
          NWS · {a.event.toUpperCase()}{#if issued(a)} · {issued(a)}{/if}
        </span>
      {/each}
      {#if (radar?.alerts.length ?? 0) > 3}<span class="more">+{(radar?.alerts.length ?? 0) - 3} more</span>{/if}
    </div>
  {/if}
  {#if failures.length}
    <!-- One line, where the library already speaks (#164). What to do about
         each row is on the row itself. -->
    <p class="checkline warn">
      <span>
        {failures.length} file{failures.length === 1 ? "" : "s"} failed the integrity check:
        {[
          failures.filter((f) => f.state === "changed").length && `${failures.filter((f) => f.state === "changed").length} changed`,
          failures.filter((f) => f.state === "unreadable").length && `${failures.filter((f) => f.state === "unreadable").length} unreadable`,
        ].filter(Boolean).join(" \u00b7 ")}.
      </span>
      <button class="mini" onclick={() => (checkOnly = !checkOnly)}>{checkOnly ? "Show everything" : "Show them"}</button>
    </p>
  {/if}
  {#if notice}
    <p class="notice" class:warn={notice === warnNotice}>
      <span>{notice}</span>
      <!-- Every offer by the one rule (D211): its button only beside the line
           it was made with, which `offerShowing` decides. -->
      {#if swapOffer && offerShowing(notice, [swapOffer.notice])}
        <button class="mini" onclick={() => removeTracks([swapOffer!.mediaId])} title="Takes the video's row out of the library; deleting its file is the step after, and asks first">
          Remove the video…
        </button>
      {/if}
      {#if pendingAudio && offerShowing(notice, [pendingAudio.notice])}
        <button class="mini" onclick={(e) => makeAudio(e, pendingAudio!.ids)} title="Switch to audio only, even one already downloading">
          {pendingAudio.ids.length === 1 ? "Make it audio only" : "Make them audio only"}
        </button>
      {/if}
      {#if pendingDelete && offerShowing(notice, [pendingDelete.notice])}
        <button class="mini danger" onclick={deleteFiles} title={deleteTip(pendingDelete.files.length)}>
          {pendingDelete.files.length === 1 ? "Delete the file…" : `Delete the ${pendingDelete.files.length} files…`}
        </button>
      {/if}
      {#if pendingPrune && offerShowing(notice, [pendingPrune.notice])}
        <button class="mini" onclick={pruneMissing}>Remove {pendingPrune.count === 1 ? "it" : `those ${pendingPrune.count}`} from the library</button>
      {/if}
    </p>
    <!-- More files than the delete's dialog can print, so every path is here,
         for as long as the button is (D84, D220). -->
    {#if pendingDelete && listedBelow(pendingDelete.files.length) && offerShowing(notice, [pendingDelete.notice])}
      <section class="listpick" aria-label="The files on disk">
        <ul>
          {#each pendingDelete.files as f (f.id)}
            <li><span class="at">{f.path}</span></li>
          {/each}
        </ul>
      </section>
    {/if}
  {/if}

  {#if error}<p class="error">{error}</p>{/if}

  <!-- Main could not open the file (#43). What became of it, here where the
       row is, with the way out if it has gone (#78): then there is nothing to
       offer to delete. Away with its drive (D143), or there and not to be
       played here (D259), there is nothing to remove. -->
  {#if missing}
    {@const m = rowSays(missing.title, missing.file)}
    <p class={m.remove ? "error" : "notice"}>
      <span>{m.said}</span>
      {#if m.remove}
        <button class="mini" onclick={() => removeTrack(missing!.id)}>Remove from library</button>
      {/if}
    </p>
  {/if}

  {#if jobs.length}
    <section class="queue">
      <div class="queuehead">
        <h2>Downloads</h2>
        {#if finished.length > 1}
          <button class="mini ghost" onclick={() => dismissJobs(finished.map((j) => j.id))} title="Clear every finished download from this list">Clear finished</button>
        {/if}
      </div>
      <!-- One line per playlist import that is still going (D117). -->
      {#each imports as g (g.id)}
        <div class="import">
          <span class="what">Importing <strong>{g.name}</strong></span>
          <span class="tally">
            {[
              g.running && `${g.running} running`,
              g.queued && `${g.queued} queued`,
              g.paused && `${g.paused} paused`,
              g.failed && `${g.failed} failed`,
              // Finished jobs leave this list after five minutes, so a count
              // of them here is only ever the recent ones; zero says nothing.
              g.done && `${g.done} just finished`,
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>
          {#if g.running || g.queued}
            <button class="mini" onclick={(e) => importAction(e, g, "pause")}>Pause all</button>
          {/if}
          {#if g.paused}
            <button class="mini" onclick={(e) => importAction(e, g, "resume")}>Resume all</button>
          {/if}
          <button class="mini ghost" onclick={(e) => importAction(e, g, "cancel")}>Cancel the rest</button>
        </div>
      {/each}
      {#each jobs as j (j.id)}
        <div class="job" class:failed={j.status === "failed"}>
          <div class="line">
            <span class="status {j.status}">{j.status}</span>
            <span class="stage">{j.stage}</span>
            <span class="what">{j.title ?? j.url}</span>
            {#if j.status === "running" && j.bytes_total}
              <span class="bytes">{mb(j.bytes_done)} / {mb(j.bytes_total)}</span>
              {#if storage && tipsOver(storage, j.bytes_total - j.bytes_done)}
                <!-- Bigger than the budget has room for: reported, not stopped (#162). -->
                <span class="budget warn" title={sayPressure(pressure(storage, j.bytes_total - j.bytes_done)!, storage, j.bytes_total - j.bytes_done)}>over budget</span>
              {/if}
            {/if}
            {#if j.want_video && j.status !== "done"}
              <button class="mini" onclick={(e) => makeAudio(e, [j.id])} title="Download it as audio only instead: a fraction of the space">Audio only</button>
            {/if}
            {#if j.status === "failed"}
              <button class="mini" onclick={(e) => jobAction(e, "retry_job", j.id)}>Retry</button>
              <button class="mini ghost" onclick={(e) => jobAction(e, "cancel_job", j.id)} title="Take it off the list">Dismiss</button>
            {/if}
            {#if j.status === "queued" || j.status === "running"}
              <button class="mini" onclick={(e) => jobAction(e, "pause_job", j.id)} title="Stop, and keep what has downloaded">Pause</button>
              <button class="mini ghost" onclick={(e) => jobAction(e, "cancel_job", j.id)} title="Stop, and take it off the list">Cancel</button>
            {/if}
            {#if j.status === "done"}
              <button class="mini ghost" onclick={() => dismissJobs([j.id])} title="Clear it from this list; the track stays in the library">Dismiss</button>
            {/if}
            {#if j.status === "paused"}
              <button class="mini" onclick={(e) => jobAction(e, "resume_job", j.id)} title="Carry on from where it stopped">Resume</button>
              <button class="mini ghost" onclick={(e) => jobAction(e, "cancel_job", j.id)} title="Take it off the list">Cancel</button>
            {/if}
          </div>
          {#if j.status === "running"}
            <div class="bar">
              <div class="fill" class:indeterminate={!j.bytes_total}
                   style:width={j.bytes_total ? j.progress * 100 + "%" : "100%"}></div>
            </div>
          {/if}
          {#if j.error}<p class="joberr">{j.error}</p>{/if}
        </div>
      {/each}
    </section>
  {/if}

  <section class="body">
    <nav bind:this={navEl}>
      <button class="lib" class:sel={selectedList == null} onclick={() => openList(null)}>
        Library <span class="n">{showOut ? tracks.length : tracks.filter(here).length}</span>
      </button>
      {#each playlists as p, i (p.id)}
        <!-- A playlist a person can rename, delete and put in order (D116). -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div
          class="plrow"
          data-idx={i}
          class:lifted={listDragId === p.id}
          class:dropabove={listDropAt === i && listDragId !== null && listDragId !== p.id}
          class:dropbelow={listDropAt === playlists.length && i === playlists.length - 1 && listDragId !== null}
          onpointerdown={(e) => e.stopPropagation()}
        >
          <span class="plgrip" title="Drag to reorder" onpointerdown={(e) => listGripDown(e, i)}>⋮⋮</span>
          {#if renaming === p.id}
            <!-- svelte-ignore a11y_autofocus -->
            <input
              class="rename"
              bind:value={renameTo}
              autofocus
              onkeydown={(e) => {
                if (e.key === "Enter") finishRename(true);
                else if (e.key === "Escape") {
                  e.preventDefault();
                  finishRename(false);
                }
              }}
              onblur={() => finishRename(true)}
            />
          {:else}
            <button
              class="plname"
              class:sel={selectedList === p.id}
              onclick={() => openList(p.id)}
              ondblclick={() => startRename(p)}
              title={p.smart
                ? `${p.name} — a smart playlist: it fills itself from its rule. Double-click to rename`
                : `${p.name} — double-click to rename`}
            >
              {#if p.smart}<span class="smartmark" aria-label="Smart playlist">✦</span>{/if}
              <span class="plt">{p.name}</span> <span class="n">{showOut ? p.count : p.count - p.offline}</span>
            </button>
            <button
              class="plmore"
              class:open={listMenuFor === p.id}
              onclick={() => (listMenuFor = listMenuFor === p.id ? null : p.id)}
              title={p.smart ? "Its rule, rename or delete" : "Rename or delete"}
            >⋯</button>
            {#if listMenuFor === p.id}
              <div class="menu plmenu" role="menu">
                {#if p.smart}
                  <button role="menuitem" onclick={() => editRule(p)}>Edit rule…</button>
                {/if}
                <button role="menuitem" onclick={() => startRename(p)}>Rename</button>
                <button role="menuitem" class="danger" onclick={() => deleteList(p)}>Delete playlist…</button>
              </div>
            {/if}
          {/if}
        </div>
      {/each}
      <button class="new" onclick={newList}>+ New playlist</button>
      <!-- Every root, even a lone one: a click rescans it, and the one folder
           most people have (where downloads land) is the one they are most
           likely to fill by hand. -->
      {#if roots.length}
        <div class="roots">
          <span class="rootlabel">Folders</span>
          {#each roots as r (r.id)}
            <!-- A missing root is an unplugged drive, not a broken library (D28) -->
            <button
              class="root"
              class:gone={!r.present}
              disabled={scanning || !r.present}
              title={r.present ? `Rescan ${r.path}` : `${r.path} is not connected`}
              onclick={() => rescan(r)}
            >
              <span class="rl">{r.label}</span> <span class="n">{r.count}</span>
              <span class="n size">{r.bytes ? size(r.bytes) : ""}</span>
            </button>
          {/each}
        </div>
      {/if}
    </nav>

    <div class="listcol">
      <!-- Search, type and sort (D121). -->
      <div class="findbar">
        <input
          class="find"
          type="search"
          placeholder="Search titles and artists"
          bind:value={search}
          bind:this={searchEl}
          onkeydown={(e) => {
            // An empty box has no use for it, and leaves it to the checks.
            if (e.key === "Escape" && search) {
              e.preventDefault();
              search = "";
            }
          }}
        />
        {#if saveable}
          <!-- The common way to make a smart playlist (#165): keep this search.
               It comes and goes, so it stands where the search box gives way
               for it: after the buttons, it moved them from under the mouse. -->
          <button class="mini" onclick={saveSmart} title="A playlist that stays this search as the library changes">
            Save as smart playlist…
          </button>
        {/if}
        <div class="kinds" role="group" aria-label="Type">
          {#each [["all", "All"], ["audio", "Audio"], ["video", "Video"]] as [k, label] (k)}
            <button
              class="mini"
              class:sel={kind === k}
              aria-pressed={kind === k}
              onclick={() => (kind = k as Kind)}
            >{label} <span class="n">{kindCounts[k as Kind]}</span></button>
          {/each}
        </div>
        {#if selectedList == null}
          <Dropdown class="sort" choices={SORTS} value={sort} onpick={(v) => (sort = v)} label="Sort the library" title="Sort the library" />
        {/if}
      </div>
      <!-- The selection bar (D84): only while something is checked, so the
           list is quiet until it is asked for something. Removal here keeps
           the files; the delete offer follows on the notice, as before. It is
           the library's alone: a playlist view has no checks and no bar, the
           owner's call on #114 (2026-09-26), so copying between lists is not
           a feature waiting to be wired up. -->

      {#if selectedList == null && selected.length}
        <div class="selbar">
          <span class="count">{selected.length} selected</span>
          <!-- The row's + menu, for the whole selection (#114). Pointerdowns
               inside stay inside, as they do for the row's. -->
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <span class="addwrap" onpointerdown={(e) => e.stopPropagation()}>
            <button
              class="mini"
              class:open={selMenu}
              onclick={() => (selMenu = !selMenu)}
              title="Add the checked tracks to a playlist">Add to playlist ▸</button
            >
            {#if selMenu}
              <div class="menu" role="menu">
                {#each handLists as p (p.id)}
                  <button role="menuitem" onclick={() => addSelectionTo(p.id, p.name)}>{p.name}</button>
                {:else}
                  <div class="none">No playlists yet</div>
                {/each}
                <button role="menuitem" class="new" onclick={newListWithSelection}>+ New playlist…</button>
              </div>
            {/if}
          </span>
          <button class="mini" onclick={() => removeTracks(selected)} title="The files stay on disk">Remove from library</button>
          <button class="mini ghost" onclick={() => (selected = [])} title="Esc">Clear</button>
        </div>
      {/if}
      <!-- Tracks on a drive that is out (D143): one quiet line, and the way
           to see them. Unplugging a stick is ordinary, so it is not a warning. -->
      <!-- A smart playlist says what it fills itself with, and its rule is
           edited here, above the rows it decides (#165). -->
      {#if selectedSmart && ruleFor === selectedList && draft}
        <form
          class="ruleedit"
          onsubmit={(e) => {
            e.preventDefault();
            saveRule();
          }}
        >
          <label class="wide">Words <input type="search" bind:value={draft.words} placeholder="in the title or artist" /></label>
          <label
            >Type
            <Dropdown choices={KINDS} value={draft.kind} onpick={(v) => (draft!.kind = v)} label="Type" />
          </label>
          <label>Added in the last <input class="num" inputmode="numeric" bind:value={draft.days} /> days</label>
          <label>Longer than <input class="num" inputmode="decimal" bind:value={draft.longerMin} /> min</label>
          <label>Shorter than <input class="num" inputmode="decimal" bind:value={draft.shorterMin} /> min</label>
          <label
            >On
            <Dropdown
              choices={[{ value: "", label: "any root" }, ...roots.map((r) => ({ value: String(r.id), label: r.label }))]}
              value={draft.root}
              onpick={(v) => (draft!.root = v)}
              label="On"
            />
          </label>
          <label
            >Order
            <Dropdown choices={SORTS} value={draft.sort} onpick={(v) => (draft!.sort = v)} label="Order" />
          </label>
          <label>Only the first <input class="num" inputmode="numeric" bind:value={draft.limit} /></label>
          <span class="ruleacts">
            <button class="mini" type="submit">Save rule</button>
            <button class="mini ghost" type="button" onclick={cancelRule}>Cancel</button>
          </span>
          {#if draftWrong}<span class="rulewrong">{draftWrong}</span>{/if}
        </form>
      {:else if selectedSmart}
        {@const p = playlists.find((x) => x.id === selectedList)}
        <p class="outline">
          <span>{p?.rule ? sayRule(p.rule, roots) : "Its rule cannot be read."}</span>
          {#if p}<button class="mini" onclick={() => editRule(p)}>Edit rule…</button>{/if}
        </p>
      {/if}
      {#if outSaid}
        <p class="outline">
          <span>{outSaid}</span>
          <button class="mini" onclick={() => setShowOut(!showOut)}>{showOut ? "Hide them" : "Show them"}</button>
        </p>
      {/if}
    <ul class="tracks" bind:this={rowsEl}>
      {#each visible as t, i (t.id + ":" + (t.position ?? "l"))}
        <li
          class:current={current?.id === t.id}
          class:away={!here(t)}
          class:lifted={dragItem != null && dragItem === t.item}
          class:drop-before={dragItem != null && dropAt === i}
          class:drop-after={dragItem != null && dropAt === visible.length && i === visible.length - 1}
          data-idx={i}
          data-item={t.item}
        >
          {#if selectedSmart}
            <!-- Nobody arranged a smart playlist: its rule orders it (#165). -->
          {:else if selectedList != null}
            <!-- A grip reorders the whole list, so it waits for the search to
                 clear rather than dropping a row between two it cannot see. -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <span
              class="grip"
              class:off={narrowed}
              onpointerdown={(e) => {
                if (!narrowed) gripDown(e, i);
              }}
              title={narrowed ? "Clear the search to reorder" : "Drag to reorder"}
            >⋮⋮</span>
          {:else}
            <!-- Check to select; the bar above does the removing (D84). -->
            <input
              class="tick"
              type="checkbox"
              checked={selected.includes(t.id)}
              onchange={() => toggleSelected(t.id)}
              title="Select"
            />
          {/if}
          {#if !here(t)}
            <button class="play" disabled title="{roots.find((r) => r.id === t.root_id)?.label ?? 'Its drive'} isn't plugged in"
              >{t.kind === "video" ? "▣" : "▶"}</button
            >
          {:else if t.kind === "video"}
            <button class="play" onclick={() => playFromView(t)}>▣</button>
          {:else if nowId === t.id}
            <button class="play" onclick={toggle} aria-label={isPlaying ? "Pause" : "Play"}
              >{#if isPlaying}<i class="bars"></i>{:else}▶{/if}</button
            >
          {:else}
            <button class="play" onclick={() => playFromView(t)}>▶</button>
          {/if}
          <span class="title"
            >{t.title}{#if byline(t)}<span class="by">{byline(t)}</span>{/if}</span
          >
          {#if t.integrity && onItsWay(jobs, t.id)}
            <!-- Its old file has gone and the new one is not here yet (D220):
                 nothing to accept, and asked for already. -->
            <span class="tag bad" title="Its new file is in Downloads, and lands in this row">downloading again</span>
          {:else if t.integrity}
            {@const mark = failureOf(t.id)}
            <span class="tag bad" title={mark?.note ?? ""}>{t.integrity}</span>
            {#if !mark?.gone}
              <button class="mini" onclick={() => acceptFile(t.id)} title="Take it as it is now and fingerprint it again">Accept</button>
            {/if}
            {#if mark?.url}
              <button
                class="mini"
                class:danger={!mark.gone}
                onclick={(e) => downloadAgain(e, mark)}
                title={mark.gone ? "Its file is not there. Download it again, for this row" : "Delete this file and download it again"}
              >{mark.gone ? "Download again" : "Download again…"}</button>
            {/if}
          {/if}
          <span class="meta">{duration(t.duration_s)} · {mb(t.filesize)}</span>
          {#if selectedList == null}
            <!-- Pointerdowns inside stay inside, so the window-level
                 "click anywhere else closes the menu" does not close it
                 under a click on one of its own items. -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <span class="addwrap" onpointerdown={(e) => e.stopPropagation()}>
              <button
                class="add"
                class:open={addMenuFor === t.id}
                onclick={() => (addMenuFor = addMenuFor === t.id ? null : t.id)}
                title="Add to a playlist">+</button
              >
              {#if addMenuFor === t.id}
                <div class="menu" role="menu">
                  {#each handLists as p (p.id)}
                    <button role="menuitem" onclick={() => { addTo(p.id, t.id); addMenuFor = null; }}>{p.name}</button>
                  {:else}
                    <div class="none">No playlists yet</div>
                  {/each}
                  <button role="menuitem" class="new" onclick={(e) => { addMenuFor = null; newListWith(e, t.id); }}>+ New playlist…</button>
                  {#if t.kind === "video"}
                    <!-- The storage budget's way out for a video already downloaded (#162). -->
                    <button role="menuitem" class="new" onclick={() => { addMenuFor = null; audioFromVideo(t); }}>Make it audio only…</button>
                  {/if}
                </div>
              {/if}
            </span>
          {:else if !selectedSmart}
            <button
              class="mini"
              onclick={() => t.item != null && removeRow(selectedList, t.item, t.id)}
              title="Remove from this playlist">×</button
            >
          {/if}
        </li>
      {:else}
        {#if narrowed && shown.length}
          <li class="empty">
            Nothing here matches{terms.length ? ` "${search.trim()}"` : ""}{kind !== "all" ? ` in ${kind}` : ""}.
            <button class="mini" onclick={clearFind}>Clear</button>
          </li>
        {:else if whole.length}
          <!-- Everything here is on a drive that is out (D143): the line above
               says which, and this is not a first run. -->
          <li class="empty">Everything here is on a drive that isn't plugged in.</li>
        {:else if selectedList == null}
          <!-- First run. An invitation, not an apology (design brief), and
               the surfer's home (#62). -->
          <li class="empty hangten">
            <img src={surfer} alt="A capybara surfing a red board with the hurricane warning's black square, boombox on his shoulder" width="220" height="220">
            <div class="say">
              <div class="big">Hang ten. Nothing but surf ahead.</div>
              <div>Paste a link above to keep it on disk, or add a folder of MP3s you already own.</div>
            </div>
          </li>
        {:else}
          <li class="empty">
            {selectedSmart ? "Nothing in the library matches its rule yet." : "Empty playlist. Add tracks from the library."}
          </li>
        {/if}
      {/each}
    </ul>
    </div>
  </section>

  <!-- The folder downloads go to, and a click opens it in Explorer (#155). -->
  <footer>
    <span>{downloadDir.chosen ? "Downloads go to" : "Library"}</span>
    <button class="path" onclick={openLibraryFolder} title="Open this folder">
      <code>{libraryPath}</code>
    </button>
    {#if !downloadDir.present}
      <span class="missing">is not there: downloads for it wait until it is back</span>
    {/if}
    <span class="spacer"></span>
    <!-- The storage budget (#162, D138): the whole library, and the room on
         the drive downloads go to. -->
    {#if storageMeter}
      <span class="meter" class:warn={storageMeter.warn} title={storageMeter.title}>{storageMeter.text}</span>
    {/if}
    {#if ceilingEditing}
      <input
        class="ceil"
        type="number"
        min="1"
        step="1"
        placeholder="GB"
        bind:value={ceilingGb}
        onkeydown={(e) => {
          if (e.key === "Enter") saveCeiling();
          if (e.key === "Escape") {
            e.preventDefault();
            ceilingEditing = false;
          }
        }}
      />
      <span>GB</span>
      <button class="mini" onclick={saveCeiling}>Set</button>
      <button class="mini ghost" onclick={() => (ceilingEditing = false)}>Cancel</button>
    {:else}
      <button class="mini" onclick={checkNow} disabled={checking} title="Read every file back and check it against its fingerprint. For the day before a storm; it runs quietly by itself after launch.">
        {checking ? "Checking…" : "Check files"}
      </button>
      <button class="mini" onclick={editCeiling} title="A limit on the whole library. Going past it warns, and never stops a download">
        {storage?.ceiling ? "Ceiling…" : "Set a ceiling…"}
      </button>
      {#if storage?.ceiling}
        <button class="mini" onclick={() => { ceilingGb = null; saveCeiling(); }} title="No ceiling: the drive's room is the limit">&times;</button>
      {/if}
    {/if}
  </footer>

  <!-- In here for the library's own type. -->
  <NameBox bind:this={nameBox} {onPress} />
</main>

<style>
  /* No max-width and a small gutter: the list is the point of this window, and
     a centred 900px box just put a margin on both sides of it (#48). */
  /* Iosevka Aile, the modern windows' register (theme.md, D174): the same
     family as the player's Iosevka, proportional, so a list of titles reads
     as a list and not a readout. Named outright, as D130 has the library
     name its face. Numbers stay in Iosevka below, where columns line up. */
  main { margin: 0; padding: 12px 14px; display: flex; flex-direction: column; gap: 14px;
         font-family: "Iosevka Aile", "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif; font-size: 13px; }
  .n, .meta, .bytes, .root .size, footer .meter, footer code, .radarline, h1 {
    font-family: Iosevka, "Iosevka Web", ui-monospace, "Cascadia Mono", Consolas, monospace;
    font-variant-numeric: tabular-nums;
  }
  header { display: flex; align-items: baseline; gap: 12px; flex-wrap: wrap; }
  header .spacer { flex: 1 1 auto; }
  /* Quiet beside Planning: one click away, never louder than the music. */
  .settings { padding: 3px 10px; font-size: 12px; border-color: transparent;
              color: color-mix(in srgb, var(--text) 60%, transparent); }
  .settings:hover:not(:disabled) { color: var(--text); }
  h1 { margin: 0; font-size: 19px; font-weight: 400; letter-spacing: 2px; text-transform: uppercase;
       color: var(--accent); text-shadow: 0 0 10px color-mix(in srgb, var(--accent) 45%, transparent); }
  .queuehead { display: flex; align-items: baseline; gap: 10px; }
  h2 { margin: 0 0 6px; font-size: 12px; font-weight: 600; color: color-mix(in srgb, var(--text) 60%, transparent); }
  .prepbtn { padding: 3px 10px; font-size: 12px; }
  .ver { font-size: 12px; color: color-mix(in srgb, var(--text) 45%, transparent); }
  .vid { font-size: 11px; display: flex; align-items: center; gap: 4px;
         color: color-mix(in srgb, var(--text) 55%, transparent); white-space: nowrap; }
  .checkline { margin: 0; font-size: 12px; display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .checkline.warn { color: var(--warn); }
  /* Tracks on a drive that is out (D143): said quietly, above the rows it is about. */
  .outline { margin: 0 0 6px; font-size: 12px; display: flex; align-items: center; gap: 10px; flex-wrap: wrap;
    color: color-mix(in srgb, var(--text) 60%, transparent); }
  .tag.bad { color: var(--warn); border: 1px solid color-mix(in srgb, var(--warn) 45%, transparent);
             font-size: 10px; padding: 0 4px; text-transform: uppercase; letter-spacing: 0.5px; flex: 0 0 auto; }
  .notice { margin: 0; font-size: 12px; color: var(--accent); display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .radarline { display: flex; flex-wrap: wrap; gap: 4px 14px; align-items: baseline; font-size: 11px; letter-spacing: 0.06em;
               color: var(--accent); }
  .radarline.warn .said { color: var(--warn); }
  .radarline .alert { color: var(--alert); }
  .radarline .alert.old { text-decoration: line-through; color: color-mix(in srgb, var(--alert) 55%, transparent); }
  .radarline .more { color: color-mix(in srgb, var(--text) 45%, transparent); }
  .notice span, .error span { overflow-wrap: anywhere; }
  .error { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  /* The one destructive control reads as one: ember, not arc. */
  .mini.danger { color: var(--warn); border-color: color-mix(in srgb, var(--warn) 50%, transparent); }
  .mini.danger:hover { background: color-mix(in srgb, var(--warn) 14%, transparent); border-color: var(--warn); }
  .roots { display: flex; flex-direction: column; gap: 2px; margin-top: 10px;
           padding-top: 8px; border-top: 1px solid color-mix(in srgb, var(--accent) 12%, transparent); }
  .rootlabel { font-size: 12px; padding: 0 8px 2px; color: color-mix(in srgb, var(--text) 40%, transparent); }
  .root { font-size: 11px; padding: 2px 8px; display: grid; grid-template-columns: minmax(0, 1fr) auto auto;
          gap: 8px; text-align: left; color: color-mix(in srgb, var(--text) 70%, transparent); }
  .root .rl { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .root .size { min-width: 44px; text-align: right; }
  .root:hover:not(:disabled) { color: var(--accent); }
  .root.gone { color: var(--warn); text-decoration: line-through; }
  /* Not offered, but still read at full strength: the global disabled dim
     would wash an unplugged drive's strike-through out to nearly nothing. */
  .root.gone:disabled { opacity: 1; }
  main :global(.dropdown) { font-size: 11px; }

  form { display: flex; gap: 8px; }
  form input { flex: 1 1 auto; min-width: 0; }

  .queue { display: flex; flex-direction: column; gap: 8px; }
  .job { display: flex; flex-direction: column; gap: 4px; padding: 7px 9px; background: var(--surface);
         border: 1px solid color-mix(in srgb, var(--accent) 16%, transparent); }
  .job.failed { border-color: color-mix(in srgb, var(--warn) 45%, transparent); }
  .line { display: flex; align-items: baseline; gap: 8px; font-size: 12px; }
  .status { font-size: 9px; letter-spacing: 1px; text-transform: uppercase; }
  .status.running { color: var(--accent); }
  .status.queued  { color: color-mix(in srgb, var(--text) 45%, transparent); }
  .status.failed  { color: var(--warn); }
  .status.done    { color: var(--alert); }
  .status.paused  { color: color-mix(in srgb, var(--text) 35%, transparent); }
  /* A playlist import's own line above its rows (D117). */
  .import { display: flex; align-items: center; gap: 8px; padding: 6px 9px; font-size: 12px;
            border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
            background: color-mix(in srgb, var(--accent) 7%, var(--surface)); }
  .import .what { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .import .what strong { color: var(--accent); font-weight: 400; }
  .import .tally { flex: 1 1 auto; font-size: 11px; white-space: nowrap;
                   color: color-mix(in srgb, var(--text) 50%, transparent); }
  .stage { font-size: 9px; letter-spacing: 1px; text-transform: uppercase;
           color: color-mix(in srgb, var(--text) 35%, transparent); }
  .what { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bytes { font-size: 11px; color: color-mix(in srgb, var(--text) 50%, transparent); }
  .joberr { margin: 0; font-size: 11px; color: var(--warn); white-space: pre-wrap; }

  .bar { height: 2px; background: color-mix(in srgb, var(--ground) 80%, black); overflow: hidden; }
  .fill { height: 100%; background: var(--accent); box-shadow: 0 0 6px var(--accent); transition: width 200ms linear; }
  .fill.indeterminate { animation: pulse 1.1s ease-in-out infinite; }
  @keyframes pulse { 0%,100% { opacity: .25 } 50% { opacity: .9 } }
  @media (prefers-reduced-motion: reduce) { .fill.indeterminate { animation: none; opacity: .6 } }

  .error { margin: 0; padding: 9px 11px; font-size: 13px; color: var(--warn);
           border: 1px solid color-mix(in srgb, var(--warn) 45%, transparent);
           background: color-mix(in srgb, var(--warn) 8%, transparent); white-space: pre-wrap; }

  /* minmax(0, 1fr), not 1fr: a bare 1fr is minmax(auto, 1fr), and the track
     rows' nowrap titles make the list's minimum width the longest title, so the
     column grew past the window and the page scrolled sideways (#48). */
  .body { display: grid; grid-template-columns: 196px minmax(0, 1fr); gap: 12px; align-items: start; }
  nav { display: flex; flex-direction: column; gap: 3px; }
  nav button { text-align: left; border-color: transparent; color: var(--text);
               padding: 5px 8px; font-size: 12px; display: flex; justify-content: space-between; gap: 6px; }
  nav button.sel { border-color: transparent; color: var(--accent);
                   background: color-mix(in srgb, var(--accent) 12%, transparent); }
  nav button.new { color: color-mix(in srgb, var(--text) 45%, transparent); font-size: 11px; margin-top: 4px; }
  .n { font-size: 10px; color: color-mix(in srgb, var(--text) 35%, transparent); }

  .tracks { list-style: none; margin: 0; padding: 0; }
  .tracks li { display: flex; align-items: center; gap: 10px; padding: 6px 9px;
               border-bottom: 1px solid color-mix(in srgb, var(--accent) 8%, transparent); }
  .tracks li:hover { background: color-mix(in srgb, var(--accent) 5%, transparent); }
  .tracks li:last-child { border-bottom: none; }
  .tracks li.current { background: color-mix(in srgb, var(--alert) 8%, transparent); }
  .tracks li.current .title { color: var(--alert); text-shadow: 0 0 8px color-mix(in srgb, var(--alert) 45%, transparent); }
  .tracks li.current .play { color: var(--alert); }
  .tracks li.empty { color: color-mix(in srgb, var(--text) 45%, transparent); font-size: 13px; }
  /* The surfer's home. The image sits on the well; the words beside it. */
  .tracks li.hangten { gap: 22px; padding: 28px 24px; align-items: center; }
  .tracks li.hangten img { flex: 0 0 auto; width: 220px; height: 220px;
                           filter: drop-shadow(0 0 18px color-mix(in srgb, var(--accent) 22%, transparent)); }
  .tracks li.hangten .say { display: flex; flex-direction: column; gap: 8px; max-width: 420px; line-height: 1.5; }
  .tracks li.hangten .big { font-size: 17px; color: var(--text); }
  /* Play and + are glyphs, faint until the row is pointed at: a box on every
     row was most of what made the list look like a control panel. */
  .play { padding: 1px 5px; font-size: 11px; border-color: transparent;
          color: color-mix(in srgb, var(--text) 40%, transparent); }
  /* Pause, drawn as the mini-player's is (#264), in the eleven pixels the play
     glyph takes, so the title beside it stays put when the row starts. */
  .play .bars { display: inline-block; box-sizing: border-box; width: 7px; height: 8px; margin: 0 2px;
                border: solid currentColor; border-width: 0 2px; pointer-events: none; }
  .tracks li:hover .play:not(:disabled) { color: var(--accent); }
  .mini { padding: 1px 7px; font-size: 11px; border-color: color-mix(in srgb, var(--accent) 30%, transparent); }
  .mini.ghost { border-color: transparent; color: color-mix(in srgb, var(--text) 55%, transparent); }
  .mini.open { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 14%, transparent); }
  /* The list a person pasted, waiting to be picked from (#137). It sits where
     the eye already is, under the URL field that produced it. */
  .listpick { margin: 10px 0 0; border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
              background: color-mix(in srgb, var(--accent) 6%, var(--surface)); }
  /* `header` wraps app-wide, which put these buttons on a second row — and a
     different row per playlist, since it depended on the title's length. Here
     the row holds and the title is what gives way. */
  .listpick header, .listpick footer { display: flex; flex-wrap: nowrap; align-items: center;
                                       gap: 8px; padding: 6px 9px; }
  .listpick header strong, .listpick header .dim { min-width: 0; overflow: hidden;
                                                   text-overflow: ellipsis; white-space: nowrap; }
  .listpick header strong { flex: 0 1 auto; }
  .listpick header .dim { flex: 0 4 auto; }
  .listpick .picks { flex: 0 0 auto; display: inline-flex; gap: 6px; }
  .listpick header { border-bottom: 1px solid color-mix(in srgb, var(--accent) 20%, transparent); }
  .listpick footer { border-top: 1px solid color-mix(in srgb, var(--accent) 20%, transparent); }
  .listpick footer button { flex: 0 0 auto; }
  .listpick footer .budget { min-width: 0; }
  .listpick .spacer { flex: 1 1 auto; }
  .listpick .dim { font-size: 11px; color: color-mix(in srgb, var(--text) 50%, transparent); }
  .listpick ul { list-style: none; margin: 0; padding: 0; max-height: 320px; overflow-y: auto; }
  .listpick li { display: flex; align-items: center; gap: 8px; padding: 3px 9px; font-size: 12px; }
  .listpick li.have { color: color-mix(in srgb, var(--text) 45%, transparent); }
  .listpick .tag.other { opacity: 0.6; }
  .listpick li.gone { color: color-mix(in srgb, var(--text) 35%, transparent); font-style: italic; }
  .listpick .gonetag { color: color-mix(in srgb, var(--text) 45%, transparent); font-style: normal; }
  .listpick .num { font-size: 10px; color: color-mix(in srgb, var(--text) 40%, transparent); }
  .listpick .what { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .listpick .tag { flex: 0 0 auto; font-size: 9px; letter-spacing: 0.06em; text-transform: uppercase;
                   color: var(--warn); }
  .listpick .dur { flex: 0 0 auto; font-size: 11px; color: color-mix(in srgb, var(--text) 55%, transparent); }
  /* A path about to be deleted wraps; cut short, it would not be shown. */
  .listpick .at { min-width: 0; overflow-wrap: anywhere; }
  /* Search, type and sort above the list (D121). */
  .findbar { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
  .findbar .find { flex: 1 1 auto; min-width: 0; font: inherit; font-size: 12px; padding: 4px 8px;
                   background: var(--surface); color: var(--text);
                   border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .findbar .find:focus { outline: none; border-color: var(--accent); }
  .findbar .kinds { display: inline-flex; gap: 0; flex: 0 0 auto; }
  /* The Save button, which comes and goes: cut short rather than wrapped, or
     the row grows and moves the buttons under the mouse. */
  .findbar > .mini { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .findbar .kinds .mini { border-radius: 0; }
  .findbar .kinds .mini + .mini { border-left-color: transparent; }
  .findbar .kinds .sel { border-color: var(--accent); color: var(--accent); }
  .findbar :global(.sort) { flex: 0 0 auto; }
  /* A smart playlist's rule, edited above its rows (#165). */
  .ruleedit { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 14px; margin: 0 0 8px; padding: 8px 9px;
              font-size: 12px; background: var(--surface);
              border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .ruleedit label { display: inline-flex; align-items: center; gap: 6px; white-space: nowrap; }
  .ruleedit label.wide { flex: 1 1 100%; }
  .ruleedit input { font: inherit; font-size: 12px; padding: 2px 6px; background: var(--ground); color: var(--text);
                    border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); }
  .ruleedit input:focus { outline: none; border-color: var(--accent); }
  .ruleedit label.wide input { flex: 1 1 auto; }
  .ruleedit input.num { width: 4.5em; }
  .ruleedit .ruleacts { display: inline-flex; gap: 6px; margin-left: auto; }
  .ruleedit .rulewrong { flex: 1 1 100%; color: var(--warn); }
  .grip.off { opacity: 0.25; cursor: not-allowed; }
  /* The right column: the selection bar, when there is one, sits on the list. */
  .listcol { display: flex; flex-direction: column; min-width: 0; }
  .selbar { display: flex; align-items: center; gap: 10px; padding: 5px 9px; font-size: 12px;
            color: var(--accent); background: color-mix(in srgb, var(--accent) 10%, var(--surface));
            border: 1px solid color-mix(in srgb, var(--accent) 45%, transparent); border-bottom: none; }
  .selbar .count { flex: 1 1 auto; }
  .tick { flex: 0 0 auto; margin: 0; }
  /* Drag-to-reorder: the grip, the lifted row, and the insertion line. */
  .grip { flex: 0 0 auto; padding: 0 2px; font-size: 12px; letter-spacing: -3px; line-height: 1;
          color: color-mix(in srgb, var(--text) 30%, transparent); cursor: grab; user-select: none; touch-action: none; }
  .grip:hover { color: var(--accent); }
  .tracks li.lifted { opacity: 0.4; }
  .tracks li.away .title, .tracks li.away .meta { opacity: 0.45; }
  .tracks li.lifted .grip { cursor: grabbing; }
  .tracks li.drop-before { box-shadow: inset 0 2px 0 var(--accent); }
  .tracks li.drop-after { box-shadow: inset 0 -2px 0 var(--accent); }

  /* "+" opens a menu of playlists, anchored to the row. */
  .addwrap { position: relative; flex: 0 0 auto; }
  .add { width: 22px; height: 22px; padding: 0; display: grid; place-items: center;
         font-size: 16px; line-height: 1; color: color-mix(in srgb, var(--text) 35%, transparent);
         border: 1px solid transparent; background: transparent; }
  .tracks li:hover .add { color: var(--accent); }
  .add:hover, .add.open { background: color-mix(in srgb, var(--accent) 14%, transparent); border-color: var(--accent);
                          box-shadow: 0 0 8px color-mix(in srgb, var(--accent) 35%, transparent); }
  .menu { position: absolute; right: 0; top: 26px; z-index: 5; min-width: 160px; padding: 4px 0;
          display: flex; flex-direction: column; background: var(--ground); border: 1px solid var(--accent);
          box-shadow: 0 0 0 1px color-mix(in srgb, var(--accent) 40%, transparent), 0 0 12px color-mix(in srgb, var(--accent) 25%, transparent); }
  .menu button { text-align: left; border: 0; color: var(--text); padding: 6px 10px; font-size: 12px;
                 white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .menu button:hover { background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent); }
  .menu .new { color: color-mix(in srgb, var(--text) 55%, transparent); margin-top: 2px;
               border-top: 1px solid color-mix(in srgb, var(--accent) 15%, transparent); }
  .menu .none { padding: 6px 10px; font-size: 11px; color: color-mix(in srgb, var(--text) 40%, transparent); }
  /* A playlist in the sidebar: grip, name, and a menu, the grip and menu
     quiet until the row is under the pointer (D116). */
  .plrow { position: relative; display: flex; align-items: stretch; gap: 2px; }
  /* The name gives way, the count does not: a long imported title used to
     push the number out of sight. */
  .plrow .plname { flex: 1 1 auto; min-width: 0; display: flex; align-items: baseline; gap: 6px; }
  .plrow .plt { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .plrow .plname .n { flex: 0 0 auto; }
  .plrow .smartmark { flex: 0 0 auto; color: var(--accent); font-size: 10px; }
  .plgrip { flex: 0 0 auto; display: flex; align-items: center; padding: 0 2px; font-size: 11px;
            letter-spacing: -3px; cursor: grab; touch-action: none; user-select: none;
            color: color-mix(in srgb, var(--text) 30%, transparent); opacity: 0; }
  .plmore { flex: 0 0 auto; padding: 0 6px; border-color: transparent;
            color: color-mix(in srgb, var(--text) 45%, transparent); opacity: 0; }
  .plrow:hover .plgrip, .plrow:hover .plmore, .plmore.open { opacity: 1; }
  .plmore:hover, .plmore.open { color: var(--accent); }
  .plrow.lifted { opacity: 0.45; }
  .plrow.dropabove { box-shadow: inset 0 2px 0 var(--accent); }
  .plrow.dropbelow { box-shadow: inset 0 -2px 0 var(--accent); }
  .plrow .rename { flex: 1 1 auto; min-width: 0; font: inherit; font-size: 12px; padding: 3px 6px;
                   background: var(--surface); color: var(--text); border: 1px solid var(--accent); }
  .plmenu { right: 0; top: 24px; min-width: 150px; }
  .menu .danger { color: var(--warn); }
  .title { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title .by { margin-left: 10px; color: color-mix(in srgb, var(--text) 50%, transparent); }
  .meta { font-size: 11px; color: color-mix(in srgb, var(--text) 45%, transparent); flex: 0 0 auto; }

  footer { display: flex; gap: 8px; align-items: baseline; font-size: 11px;
           color: color-mix(in srgb, var(--text) 35%, transparent); }
  footer code { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  footer .path { min-width: 0; display: flex; padding: 0; border: 0; background: none; font: inherit;
                 color: inherit; cursor: pointer; text-align: left; }
  footer .path:hover:not(:disabled) { background: none; color: var(--accent); text-decoration: underline; }
  footer .missing { color: var(--warn); flex: 0 0 auto; }
  footer .spacer { flex: 1 1 auto; }
  /* The meter keeps its words; the folder's path is what gives way. */
  footer .meter { flex: 0 0 auto; white-space: nowrap; }
  footer .ceil { width: 72px; font-size: 11px; padding: 1px 4px; }
  /* Storage pressure is ember, the role the design brief gives it (#162). */
  .warn.meter, .budget.warn, .notice.warn { color: var(--warn); }
  .budget { font-size: 11px; flex: 0 1 auto; }
  footer .mini { flex: 0 0 auto; }
</style>
