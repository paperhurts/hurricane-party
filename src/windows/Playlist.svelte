<script lang="ts">
  // The classic playlist window: the play queue, as rows. The queue itself is
  // owned by the library window, which knows which list is showing and
  // broadcasts it as `queue:set`; this window mirrors it, and every action
  // here goes back to the library so the audio/video branch stays in one
  // place. Main says what is playing over `player:now`.
  import { untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { emit, emitTo, listen } from "@tauri-apps/api/event";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import Classic from "./Classic.svelte";
  import { addPlan, between, placeFor, rowKey } from "../lib/rows";

  /** `item`: the row's own id in a hand list (#252, D197), which may hold a track twice. */
  type Item = {
    id: number;
    title: string;
    uploader: string | null;
    duration_s: number | null;
    kind: string;
    item: number | null;
  };
  /** `smart`: a list that fills itself from a rule, played and never edited by hand (#165). */
  type Queue = { name: string; listId: number | null; smart?: boolean; items: Item[] };

  let queue = $state<Queue>({ name: "", listId: null, items: [] });
  let nowId = $state<number | null>(null);
  // The row picked: its key, so of a track in the list twice the copy clicked
  // is the one REM and Delete take, and its track, so a row id SQLite hands
  // out again to another track is not it (#252, D197).
  let picked = $state<{ key: string; id: number } | null>(null);
  const isPicked = (t: Item) => picked != null && rowKey(t) === picked.key && t.id === picked.id;

  // The play order's switches as the library holds them (#115). The library
  // owns the order (D74); these buttons only ask it to change, and show what
  // it says back.
  type Repeat = "off" | "one" | "all";
  let shuffle = $state(false);
  let repeat = $state<Repeat>("off");

  // A standing Play starts on the row picked here (#116, D97), so the library
  // hears of every pick: every press and every arrow key, not only a change
  // of selection. A click on the row already selected, after Stop, is still
  // the person pointing at it, and a change-only report never said so. The
  // library hears the track, which is what the play order walks (D97).
  function pick(t: Item) {
    picked = { key: rowKey(t), id: t.id };
    emitTo("library", "queue:select", t.id).catch(() => {});
  }

  // A list drawn anew. The pick stays its row while that row is there; when
  // the queue has become another list it follows its track into it, as the
  // library's pick does (D97); otherwise it is let go, and the library told,
  // so Play never starts on a row nobody can see is chosen (#252).
  function drawn(next: Queue) {
    const switched = next.listId !== queue.listId;
    queue = next;
    const p = picked;
    if (!p || next.items.some(isPicked)) return;
    const same = switched ? next.items.find((t) => t.id === p.id) : undefined;
    if (same) {
      picked = { key: rowKey(same), id: same.id };
    } else {
      picked = null;
      emitTo("library", "queue:select", null).catch(() => {});
    }
  }
  // $state, so the effects below hear a new list when the rows are rebuilt.
  let rowsEl = $state<HTMLDivElement | undefined>();

  // The bottom bar doubles as a one-line URL field, and as a one-line notice
  // for a few seconds after something happened.
  let urlMode = $state(false);
  let url = $state("");
  let urlEl = $state<HTMLInputElement | undefined>();
  let flash = $state<string | null>(null);
  let flashTimer = 0;

  function say(msg: string) {
    flash = msg;
    clearTimeout(flashTimer);
    flashTimer = window.setTimeout(() => (flash = null), 4000);
  }

  function clock(s: number | null): string {
    if (s == null) return "";
    const t = Math.floor(s);
    const h = Math.floor(t / 3600);
    const m = Math.floor((t % 3600) / 60);
    const sec = String(t % 60).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
  }

  let total = $derived(queue.items.reduce((a, t) => a + (t.duration_s ?? 0), 0));
  let title = $derived(queue.name ? `PLAYLIST — ${queue.name}` : "PLAYLIST");
  // The shade's one line: the playing row, or the list's name when nothing is.
  let now = $derived(queue.items.find((t) => t.id === nowId) ?? null);
  let nowLine = $derived(
    now ? (now.uploader ? `${now.uploader} — ${now.title}` : now.title) : queue.name || "Library",
  );
  let selectedItem = $derived(queue.items.find(isPicked) ?? null);
  // Only a playlist made by hand has rows to remove; the library is not a
  // list, and a smart playlist's rule decides its rows (#165).
  let handList = $derived(queue.listId != null && !queue.smart);
  let canRemove = $derived(handList && selectedItem?.item != null);

  $effect(() => {
    const subs = [
      listen<Queue>("queue:set", (e) => drawn(e.payload)),
      listen<{ id: number | null; playing: boolean }>("player:now", (e) => {
        nowId = e.payload.id;
      }),
      listen<{ shuffle: boolean; repeat: Repeat }>("play:mode", (e) => {
        shuffle = e.payload.shuffle;
        repeat = e.payload.repeat;
      }),
    ];
    // Pull once: the library's first broadcast may have gone out before this
    // window had a listener (D67), and a push it missed is a push it never
    // gets. Both the list and the switches.
    emit("queue:hello").catch(() => {});
    emit("play:hello").catch(() => {});
    // A reloaded window has nothing selected; a pick the library still held
    // from before would start a row nobody can see is chosen.
    emitTo("library", "queue:select", null).catch(() => {});
    return () => {
      for (const s of subs) s.then((off) => off());
    };
  });

  // Where the rows were scrolled to. The rows live in the skin's list, and
  // the shade strip has none, so shading unmounts them and expanding builds
  // them afresh at the top; this puts them back where they were. Plain, not
  // $state: nothing renders from it.
  let rowsTop = 0;
  $effect(() => {
    if (rowsEl) rowsEl.scrollTop = rowsTop;
  });

  // Keep the playing row in view as the queue advances: when the track or
  // the list changes, and only then. Not when the rows come back after a
  // shade, which is why the rows are read untracked: tracking them made an
  // expand jump to the paused or last-played row, over the restore above,
  // when the person had scrolled somewhere else to look (the hand test of
  // #123). Nor when a row is moved or taken out, or a download lands: the
  // library sends the whole queue again for each, so what is asked is which
  // list it is, and whether the playing track is in it, never `queue`.
  let listId = $derived(queue.listId);
  let nowListed = $derived(now != null);
  $effect(() => {
    void nowId;
    void listId;
    void nowListed;
    untrack(() => rowsEl)?.querySelector<HTMLElement>(".row.now")?.scrollIntoView({ block: "nearest" });
  });

  function play(t: Item) {
    emitTo("library", "queue:play", t.id).catch(() => {});
  }

  // By the list drawn, the row and its track, never a position: until the
  // library's answer is drawn the positions here are the old ones, and a
  // second edit by position hit whichever row had slid into the place (#252).
  function remove() {
    const t = selectedItem;
    if (!canRemove || !t || t.item == null || queue.listId == null) return;
    emitTo("library", "queue:remove", { listId: queue.listId, item: t.item, id: t.id }).catch(() => {});
  }

  // ADD: a folder, scanned into the library; and when a real playlist is
  // showing, the folder's tracks are appended to it, which is what ADD means
  // on a playlist window. Every track the scan touched, not only the new
  // ones: a folder the library already knows is still a folder the user
  // wants in this list. Tracks already in the list are left alone. The
  // library hears library-changed and re-broadcasts the queue.
  async function addFolder() {
    // The list ADD was pressed on, held from the press. The dialog and the
    // scan can be long, and the queue is another list by the end of them if
    // a row of one was played meanwhile (D120): read after, the folder went
    // into whichever list that was. Named like REM's and a drag's (D197).
    const pressed = $state.snapshot(queue);
    const picked = await openDialog({ directory: true, multiple: false, title: "Add a music folder" });
    if (typeof picked !== "string") return;
    try {
      const r = await invoke<{ found: number; added: number; updated: number; ids: number[] }>(
        "add_local_folder",
        { path: picked },
      );
      // A smart playlist takes in whatever its rule matches, so the folder
      // goes to the library and the list fills itself (#165).
      const plan = addPlan(pressed, queue, r.ids);
      let put = 0;
      if (plan) {
        try {
          for (const mediaId of plan.put) {
            await invoke("add_to_playlist", { playlistId: plan.listId, mediaId });
            put++;
          }
        } finally {
          // Said even when one of them failed: the rows before it are in.
          if (put) await emit("library-changed");
        }
      }
      say(
        r.found === 0
          ? "No audio or video files in that folder."
          : plan
            ? `${put} put in ${plan.name}` +
              (plan.already > 0 ? `, ${plan.already} already there` : "") +
              (r.added ? `, ${r.added} new to the library` : "")
            : `${r.added} added to the library, ${r.updated} already known`,
      );
    } catch (e) {
      say(String(e));
    }
  }

  // URL: queued for download into the library. Where it lands in a playlist
  // is decided when it finishes, and that is not wired yet.
  function openUrl() {
    urlMode = true;
    url = "";
    setTimeout(() => urlEl?.focus(), 0);
  }

  async function queueUrl() {
    const u = url.trim();
    urlMode = false;
    if (!u) return;
    try {
      const { already } = await invoke<{ already: boolean }>("enqueue_url", { url: u, wantVideo: false });
      say(
        already
          ? "That link is already in the library's Downloads."
          : "Queued. It shows up in the library when the download finishes.",
      );
    } catch (e) {
      say(String(e));
    }
  }

  function urlKey(e: KeyboardEvent) {
    if (e.key === "Enter") queueUrl();
    else if (e.key === "Escape") urlMode = false;
  }

  // Double-click by pointerdown timing, not the DOM's dblclick: raising the
  // group on the first click reorders windows through Win32, and WebView2
  // does not produce a dblclick across that (see Classic.svelte).
  let lastTapAt = 0;
  let lastTapKey = "";

  // Drag-to-reorder, on a real playlist: the lifted row and the insertion
  // index (0..n) it would land at. A press that moves a few pixels becomes
  // a drag; one that does not stays a click, so double-click still works.
  let dragKey = $state<string | null>(null);
  let dropAt = $state<number | null>(null);

  function rowDown(e: PointerEvent, t: Item) {
    if (e.button !== 0) return;
    const now = Date.now();
    const key = rowKey(t);
    const dbl = key === lastTapKey && now - lastTapAt < 400;
    lastTapAt = dbl ? 0 : now;
    lastTapKey = dbl ? "" : key;
    pick(t);
    rowsEl?.focus();
    if (dbl) {
      play(t);
      return;
    }
    if (!handList || t.item == null || queue.listId == null) return;

    const row = e.currentTarget as HTMLElement;
    const startY = e.clientY;
    // The list and the row as drawn now, and the rows either side of where
    // it would land: names, not places, so a redraw mid-drag cannot move
    // another row (#252).
    const listId = queue.listId;
    const item = t.item;
    let above: number | null = null;
    let below: number | null = item;
    let dragging = false;
    // Capture at the press, not at the threshold: the rows are ten pixels
    // tall, so the pointer has usually left the pressed row before it has
    // moved the four pixels that make this a drag, and an uncaptured row
    // never sees the move that would have started it. Capturing here does
    // not break double-click, which is read from press timing above.
    row.setPointerCapture(e.pointerId);

    // The listeners are on <html>, the capture on the row: a captured move
    // still bubbles there, and one that is not (the capture lost with a
    // release, to Alt+Tab) reaches it wherever the pointer is (D193).
    const root = document.documentElement;
    const onMove = (ev: PointerEvent) => {
      // D192: only this pointer, and only with its button down. A release
      // lost to Alt+Tab is no drop: the drag is dropped, the order unchanged.
      if (ev.pointerId !== e.pointerId) return;
      if ((ev.buttons & 1) === 0) {
        cancel();
        return;
      }
      if (!dragging) {
        if (Math.abs(ev.clientY - startY) < 4) return;
        dragging = true;
        dragKey = rowKey(t);
      }
      const rows = Array.from(rowsEl?.querySelectorAll<HTMLElement>(".row[data-idx]") ?? []);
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
    const detach = () => {
      root.removeEventListener("pointermove", onMove);
      root.removeEventListener("pointerup", onUp);
      root.removeEventListener("pointercancel", onCancel);
      row.removeEventListener("lostpointercapture", onLost);
    };
    // A drag that ends without its release, cancelled or lost, moves nothing.
    const cancel = () => {
      detach();
      try {
        row.releasePointerCapture(e.pointerId);
      } catch {
        // The capture is gone already; nothing to release.
      }
      dragKey = null;
      dropAt = null;
    };
    const onCancel = (ev: PointerEvent) => {
      if (ev.pointerId === e.pointerId) cancel();
    };
    // After a release the capture goes too, but onUp has detached this by
    // then; before one, the capture taken away is the release lost.
    const onLost = (ev: PointerEvent) => {
      if (ev.target === row && ev.pointerId === e.pointerId) cancel();
    };
    const onUp = (ev: PointerEvent) => {
      if (ev.pointerId !== e.pointerId) return;
      detach();
      if (!dragging) return;
      dragKey = null;
      dropAt = null;
      const place = placeFor(item, above, below);
      if (place) emitTo("library", "queue:move", { listId, item, id: t.id, place }).catch(() => {});
    };
    root.addEventListener("pointermove", onMove);
    root.addEventListener("pointerup", onUp);
    root.addEventListener("pointercancel", onCancel);
    row.addEventListener("lostpointercapture", onLost);
  }

  // ---- what the skin draws (#3, D99) ----
  //
  // The manifest says where the rows, the six buttons, the count and the
  // link field go, and how the buttons look; this window says what they
  // read, and draws the rows and the count itself.
  let binds = $derived({
    shuffle: shuffle ? "on" : "off",
    repeatOn: repeat === "off" ? "off" : "on",
    // The same three words the bar always said, in its three-letter voice.
    repeatLabel: repeat === "one" ? "1x" : repeat === "all" ? "ALL" : "REP",
    plCanRemove: canRemove ? "yes" : "no",
  });

  function action(name: string) {
    if (name === "add") addFolder();
    else if (name === "addUrl") openUrl();
    else if (name === "remove") remove();
    // A toggle (D123): puts away a library that was in front, brings back any other.
    else if (name === "library") invoke("toggle_library");
    // SEL (D124): the library owns which list is the queue (D120), so this
    // asks it to make the list it is showing the one this window plays.
    else if (name === "loadSelected") emitTo("library", "queue:load-selected").catch(() => {});
    // The library owns the order (D74); these only ask it to change, and the
    // buttons light from what it says back over `play:mode`.
    else if (name === "shuffle") emitTo("library", "play:shuffle").catch(() => {});
    else if (name === "repeat") emitTo("library", "play:repeat").catch(() => {});
  }

  function onKey(e: KeyboardEvent) {
    // With one of these held it is a shortcut, and the menu's or the system's.
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const items = queue.items;
    if (items.length === 0) return;
    const i = items.findIndex(isPicked);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const j = i < 0 ? 0 : Math.min(items.length - 1, Math.max(0, i + (e.key === "ArrowDown" ? 1 : -1)));
      pick(items[j]);
      rowsEl?.querySelector<HTMLElement>(".row.sel")?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter" && selectedItem) {
      e.preventDefault();
      play(selectedItem);
    } else if (e.key === "Delete" || e.key === "Backspace") {
      // A Mac's delete key says Backspace (D279). Held down it is one press.
      e.preventDefault();
      if (!e.repeat) remove();
    }
  }
</script>

<!-- The playlist's shade: what is playing, and how much list there is (D79). -->
{#snippet shade()}
  <div class="shade">
    <span class="stag">PL</span>
    <span class="stext" class:now={!!now}>{nowLine}</span>
    <span class="stag">{queue.items.length} · {clock(total)}</span>
  </div>
{/snippet}

<!-- The rows, in the box the skin gave the list, in its face and colours
     (the --list-* properties). The drag, the keys and the double-click are
     this window's, as they always were. -->
{#snippet rows()}
  <div
    class="rows"
    bind:this={rowsEl}
    role="listbox"
    aria-label="Play queue"
    tabindex="0"
    onkeydown={onKey}
    onscroll={(e) => (rowsTop = e.currentTarget.scrollTop)}
  >
    {#each queue.items as t, i (rowKey(t))}
      <div
        class="row"
        class:now={t.id === nowId}
        class:sel={isPicked(t)}
        class:lifted={dragKey === rowKey(t)}
        class:drop-before={dragKey != null && dropAt === i}
        class:drop-after={dragKey != null && dropAt === queue.items.length && i === queue.items.length - 1}
        data-idx={i}
        data-item={t.item}
        role="option"
        aria-selected={isPicked(t)}
        tabindex="-1"
        onpointerdown={(e) => rowDown(e, t)}
        title={t.title}
      >
        <span class="n">{String(i + 1).padStart(2, "0")}</span>
        <span class="t">{t.kind === "video" ? "▣ " : ""}{t.uploader ? `${t.uploader} — ` : ""}{t.title}</span>
        <span class="d">{clock(t.duration_s)}</span>
      </div>
    {:else}
      <div class="empty">Nothing here yet. ADD a folder, paste a URL, or pick tracks in the library.</div>
    {/each}
  </div>
{/snippet}

<!-- The count and the running time, or a notice for a few seconds after
     something happened. Right-aligned in the skin's box. -->
{#snippet status()}
  {#if flash}
    <div class="flash" title={flash}>{flash}</div>
  {:else}
    <div class="stat">
      <span>{queue.items.length} {queue.items.length === 1 ? "ITEM" : "ITEMS"}</span>
      <span class="tot">{clock(total)}</span>
    </div>
  {/if}
{/snippet}

<!-- The link field, over the whole bar while it is open. -->
{#snippet urlField()}
  {#if urlMode}
    <input
      class="url"
      bind:this={urlEl}
      bind:value={url}
      placeholder="Paste a link, Enter to queue, Esc to cancel"
      onkeydown={urlKey}
      onblur={() => (urlMode = false)}
    />
  {/if}
{/snippet}

<Classic
  label="playlist"
  {title}
  resizable
  {shade}
  {binds}
  slots={{ list: rows, listStatus: status, urlField }}
  onaction={action}
/>

<style>
  /* ---- rows ----
   *
   * The well and its edge are the skin's (`listWell`, `listFrame`); so are
   * the row height, the face and the three colours, which arrive as
   * --list-fg (a row), --list-hi (the same token at full strength), --list-sel
   * and --list-now. Everything below is how a row is laid out, not how it
   * looks. */
  .rows {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    overflow-x: hidden;
    outline: none;
  }
  .rows::-webkit-scrollbar {
    width: 5px;
  }
  .rows::-webkit-scrollbar-track {
    background: transparent;
  }
  .rows::-webkit-scrollbar-thumb {
    background: color-mix(in srgb, var(--list-sel) 35%, transparent);
  }
  .rows::-webkit-scrollbar-thumb:hover {
    background: var(--list-sel);
  }
  .row {
    height: var(--list-row);
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 3px;
    white-space: nowrap;
    touch-action: none;
  }
  .row.sel {
    background: color-mix(in srgb, var(--list-sel) 13%, transparent);
    color: var(--list-hi);
  }
  .row.lifted {
    opacity: 0.4;
  }
  .row.drop-before {
    box-shadow: inset 0 1px 0 var(--list-sel);
  }
  .row.drop-after {
    box-shadow: inset 0 -1px 0 var(--list-sel);
  }
  /* The playing row, with a static halo: not the viz (theme.md). */
  .row.now {
    color: var(--list-now);
    text-shadow: 0 0 6px color-mix(in srgb, var(--list-now) 55%, transparent);
  }
  /* The glow toggle off (D100): the colour says which row is playing. */
  :global(.chrome[data-glow="off"]) .row.now {
    text-shadow: none;
  }
  .n {
    flex: 0 0 auto;
    color: color-mix(in srgb, var(--list-hi) 35%, transparent);
  }
  .row.now .n {
    color: inherit;
  }
  .t {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .d {
    flex: 0 0 auto;
    color: color-mix(in srgb, var(--list-hi) 45%, transparent);
  }
  .row.now .d {
    color: inherit;
  }
  .empty {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 8px;
    text-align: center;
    white-space: normal;
    color: color-mix(in srgb, var(--list-hi) 45%, transparent);
  }

  /* ---- the count, the notice, the link field ---- */
  .stat {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    white-space: nowrap;
    font-size: 6px;
    letter-spacing: 0.1em;
    color: color-mix(in srgb, var(--text) 40%, transparent);
  }
  .tot {
    color: var(--accent);
  }
  .flash {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    overflow: hidden;
    white-space: nowrap;
    font-size: 7px;
    letter-spacing: 0.02em;
    color: var(--accent);
    /* The whole notice is in its tooltip; the slot lets the pointer through
       and this takes it back. */
    pointer-events: auto;
  }
  .url {
    /* Block, or it sits on a text baseline a pixel and a half low. */
    display: block;
    box-sizing: border-box;
    width: 100%;
    height: 100%;
    padding: 0 4px;
    font: inherit;
    font-size: 8px;
    letter-spacing: 0;
    color: var(--text);
    background: var(--surface);
    border: 0;
    box-shadow: inset 0 0 0 1px var(--accent);
    outline: none;
    pointer-events: auto;
  }
  .url::placeholder {
    color: color-mix(in srgb, var(--text) 40%, transparent);
  }
</style>
