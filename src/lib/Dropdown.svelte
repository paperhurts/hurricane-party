<script lang="ts" generics="T extends string | number">
  import { untrack } from "svelte";
  import { across, dropdownKeys, upright, widest, type Choice } from "./dropdown";

  // A dropdown drawn from the tokens (#250, D240), in place of the system's
  // <select>. WebKitGTK shows a <select>'s open list as a menu of the
  // desktop's, in the desktop's colours, and no style of the page reaches it.
  // The rules are in dropdown.ts; this has the elements and the mouse.

  let {
    choices,
    value,
    onpick,
    label,
    title,
    disabled = false,
    class: extra = "",
  }: {
    choices: readonly Choice<T>[];
    /** The one that is picked, or a value that is none of them for no pick. */
    value: T | null | undefined;
    /** A line was picked, and not the one that was picked already. The pick
     * shows at once; when this has settled, `value` shows again, whatever it
     * is by then, so one that is refused does not stay on the control. */
    onpick: (value: T) => unknown;
    /** What a screen reader calls it. */
    label: string;
    title?: string;
    disabled?: boolean;
    class?: string;
  } = $props();

  const id = $props.id();
  let root: HTMLElement;
  let control: HTMLButtonElement;
  let list = $state<HTMLElement>();

  let open = $state(false);
  /** The line the keyboard or the pointer is on, -1 for none. */
  let at = $state(-1);
  let asked = $state.raw<{ value: T } | null>(null);
  let shown = $derived(asked ? asked.value : value);
  let picked = $derived(choices.findIndex((c) => c.value === shown));
  /** The lines by heading, each with its place in `choices`. */
  let parts = $derived.by(() => {
    const parts: { group?: string; lines: { c: Choice<T>; i: number }[] }[] = [];
    choices.forEach((c, i) => {
      if (!parts.length || parts[parts.length - 1].group !== c.group) parts.push({ group: c.group, lines: [] });
      parts[parts.length - 1].lines.push({ c, i });
    });
    return parts;
  });

  const keys = dropdownKeys();

  function show(line = picked) {
    if (disabled) return;
    at = choices[line]?.disabled ? -1 : line;
    from = "";
    open = true;
  }

  async function pick(line: number) {
    open = false;
    const c = choices[line];
    if (!c || c.disabled || c.value === shown) return;
    const mine = { value: c.value };
    asked = mine;
    try {
      await onpick(c.value);
    } finally {
      // Unless it has been asked for another one since.
      if (asked === mine) asked = null;
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    const said = keys(e, { choices, open, at: open ? at : picked });
    if (!said) return;
    // The key is used up, so the window's own Escape and a form's Enter do
    // not hear it too. Tab goes on to the next control.
    if (said.does !== "leave") e.preventDefault();
    if (said.does === "open") {
      // It may have been scrolled away since it was given the focus.
      control.scrollIntoView({ block: "nearest" });
      show(said.at);
    } else if (said.does === "pick") pick(said.at);
    else if (said.does === "move") {
      at = said.at;
      bringIntoView(at);
    } else if (said.does !== "nothing") open = false;
  }

  // ---- the mouse -------------------------------------------------------------

  /** Whether the button that is down went down on the control or on a line, so
   * that letting go over a line picks it: press, drag and let go is one way to
   * use a list. Not when it went down on the list's scrollbar. */
  let pressed = false;
  /** Whether the click that is coming is of a press `onmousedown` has had. */
  let heard = false;

  function onmousedown(e: MouseEvent) {
    // The second press of a double-click on a download's button opens
    // nothing: press.ts says so by preventDefault (D215).
    if (e.button !== 0 || e.defaultPrevented) return;
    heard = true;
    window.addEventListener("mouseup", () => setTimeout(() => (heard = false)), { once: true, capture: true });
    control.focus({ preventScroll: true });
    // And it stays here. WebKit on a Mac gives a pressed button no focus and
    // takes it from what has it, which closed the list as it opened.
    e.preventDefault();
    if (open) open = false;
    else show();
    pressed = open;
  }

  // A click with no press of the mouse in it is a screen reader's. WebKitGTK
  // sends a press before one, and counts no click in either.
  function onclick(e: MouseEvent) {
    if (e.detail !== 0 || heard) return;
    if (open) open = false;
    else show();
  }

  /** The line under the pointer, or -1: over a heading, or one that cannot be picked. */
  function lineOf(e: Event): number {
    const line = Number((e.target as Element).closest<HTMLElement>("[data-line]")?.dataset.line ?? -1);
    return choices[line]?.disabled ? -1 : line;
  }

  /** Where the pointer was last over the open list, or "" when it has not been. */
  let from = "";
  function onpointermove(e: PointerEvent) {
    // WebKitGTK says the pointer moved when the list came up or scrolled under
    // it, which would take the line from the keyboard, and Enter would pick
    // another. So the first word of it only says where the pointer is.
    const here = `${e.screenX} ${e.screenY}`;
    const moved = from !== "" && here !== from;
    from = here;
    if (!moved) return;
    const line = lineOf(e);
    if (line >= 0) at = line;
  }

  function onlistdown(e: MouseEvent) {
    // The focus stays on the control, which is what has the keys.
    e.preventDefault();
    pressed = e.button === 0 && lineOf(e) >= 0;
  }

  function onlistup(e: MouseEvent) {
    const line = lineOf(e);
    if (pressed && e.button === 0 && line >= 0) pick(line);
  }

  // ---- the open list ---------------------------------------------------------

  function bringIntoView(line: number, middle = false) {
    const el = list?.querySelector<HTMLElement>(`[data-line="${line}"]`);
    if (!list || !el) return;
    const top = el.offsetTop;
    const high = el.offsetHeight;
    const room = list.clientHeight;
    if (middle) list.scrollTop = top - (room - high) / 2;
    // The first line brings what is over it, its heading.
    else if (top < list.scrollTop) list.scrollTop = line === 0 ? 0 : top;
    else if (top + high > list.scrollTop + room) list.scrollTop = top + high - room;
  }

  /** Put the open list where it can be seen, and keep it at its control. */
  function stand(el: HTMLElement) {
    // The top layer: over everything in the window, and cut off by nothing.
    el.showPopover();
    let was = "";
    let frame = 0;
    let stood: DOMRect;
    const follow = () => {
      frame = requestAnimationFrame(follow);
      const c = (stood = control.getBoundingClientRect());
      // The window without its own scrollbar, which the list would go under.
      const { clientWidth: wide, clientHeight: high } = document.documentElement;
      const now = [c.left, c.top, c.width, c.height, wide, high, el.scrollHeight].join();
      if (now === was) return;
      was = now;
      // How wide first: a long name that has to wrap makes the list taller.
      el.style.maxWidth = `${widest(wide)}px`;
      el.style.minWidth = `${Math.min(c.width, widest(wide))}px`;
      const edges = el.offsetHeight - el.clientHeight;
      const up = upright(c, el.scrollHeight + edges, high);
      el.style.maxHeight = `${up.height}px`;
      el.style.top = `${up.top}px`;
      el.style.left = `${across(c.left, el.offsetWidth, wide)}px`;
    };
    follow();
    untrack(() => bringIntoView(at, true));

    const inside = (e: Event) => e.target instanceof Node && root.contains(e.target);
    const elsewhere = (e: Event) => {
      if (!inside(e)) open = false;
    };
    // What the control is in scrolled away with it. A list scrolls by itself,
    // and the word of a scroll that was over before it opened comes late.
    const scrolled = () => {
      const c = control.getBoundingClientRect();
      if (c.left !== stood.left || c.top !== stood.top) open = false;
    };
    const released = () => (pressed = false);
    // Heard on the way down: some of what a press can land on keeps it.
    window.addEventListener("pointerdown", elsewhere, true);
    window.addEventListener("scroll", scrolled, true);
    window.addEventListener("mouseup", released);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("pointerdown", elsewhere, true);
      window.removeEventListener("scroll", scrolled, true);
      window.removeEventListener("mouseup", released);
    };
  }

  $effect(() => {
    if (disabled) open = false;
  });

  // A click on the words of a <label> gives a native list the focus and does
  // not open it. For a button it is a press, and so is a click on a line of
  // the list, which stands in the same label.
  $effect(() => {
    const words = root.closest("label");
    if (!words) return;
    const focusOnly = (e: MouseEvent) => {
      if (e.target instanceof Node && control.contains(e.target)) return;
      e.preventDefault();
      control.focus({ preventScroll: true });
    };
    words.addEventListener("click", focusOnly);
    return () => words.removeEventListener("click", focusOnly);
  });
</script>

<span class="dropdown {extra}" bind:this={root}>
  <button
    type="button"
    role="combobox"
    bind:this={control}
    aria-label={label}
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-controls={open ? `${id}-list` : undefined}
    aria-activedescendant={open && choices[at] ? `${id}-${at}` : undefined}
    {title}
    {disabled}
    {onkeydown}
    {onmousedown}
    {onclick}
    onblur={() => (open = false)}
  >
    <span class="now">{choices[picked]?.label || "\u200b"}</span>
    <!-- As wide as its widest line, like a native one, so a pick moves nothing beside it. -->
    {#each choices as c (c.value)}<span class="room" aria-hidden="true">{c.label}</span>{/each}
  </button>
  {#if open}
    <!-- The empty title keeps a row's own tooltip off the lines. -->
    <div
      class="list"
      id="{id}-list"
      role="listbox"
      tabindex="-1"
      popover="manual"
      aria-label={label}
      title=""
      bind:this={list}
      {@attach stand}
      onmousedown={onlistdown}
      onmouseup={onlistup}
      {onpointermove}
    >
      {#snippet line(c: Choice<T>, i: number)}
        <div
          class="line"
          class:on={i === at}
          id="{id}-{i}"
          data-line={i}
          role="option"
          aria-selected={i === picked}
          aria-disabled={c.disabled || undefined}
        >
          {c.label}
        </div>
      {/snippet}
      {#each parts as part (part.lines[0].i)}
        {#if part.group}
          <div role="group" aria-label={part.group}>
            <div class="head" aria-hidden="true">{part.group}</div>
            {#each part.lines as { c, i } (c.value)}{@render line(c, i)}{/each}
          </div>
        {:else}
          {#each part.lines as { c, i } (c.value)}{@render line(c, i)}{/each}
        {/if}
      {/each}
    </div>
  {/if}
</span>

<style>
  /* The size, the padding and the corners are the window's to set, on
     `.dropdown`, as each did for its <select>. */
  .dropdown { display: inline-flex; min-width: 0; }
  button {
    flex: 1 1 auto; min-width: 0; display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center;
    column-gap: 8px; font: inherit; text-align: left; white-space: nowrap; cursor: default;
    padding: var(--dropdown-pad, 3px 4px 3px 8px); border-radius: var(--dropdown-round, 0);
    color: var(--text); background: var(--surface);
    border: 1px solid color-mix(in srgb, var(--accent) var(--dropdown-edge, 30%), transparent);
  }
  button:hover:not(:disabled) { background: var(--surface); }
  button[aria-expanded="true"] { border-color: var(--accent); }
  /* Not a button's 0.35: "Reading…" on one is there to be read. */
  button:disabled { opacity: 0.7; }
  /* The arrow, in borders and not a fill: high contrast keeps a border. */
  button::after {
    content: ""; grid-area: 1 / 2; width: 6px; height: 6px; margin: 0 1px 3px; transform: rotate(45deg);
    border: solid currentColor; border-width: 0 2px 2px 0;
  }
  .now, .room { grid-area: 1 / 1; overflow: hidden; text-overflow: ellipsis; }
  .room { height: 0; visibility: hidden; }

  /* The app's own menus' look (the library's +). */
  .list {
    position: fixed; inset: auto; margin: 0; padding: 4px 0; width: max-content; overflow: hidden auto;
    overscroll-behavior: contain; white-space: nowrap; text-align: left; cursor: default;
    user-select: none; -webkit-user-select: none;
    color: var(--text); background: var(--ground); border: 1px solid var(--accent); border-radius: var(--dropdown-round, 0);
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--accent) 40%, transparent), 0 0 12px color-mix(in srgb, var(--accent) 25%, transparent);
  }
  .list:focus { outline: none; }
  /* A name wider than the window goes on under itself: cut short, two long
     ones can look the same. */
  .line { position: relative; padding: 4px 12px 4px 24px; white-space: normal; overflow-wrap: anywhere; }
  /* Its words stay the text's colour: the accent on its own tint is hard to
     read on Purricane, and being read is what this is for. */
  .line.on { background: color-mix(in srgb, var(--accent) 14%, transparent); box-shadow: inset 2px 0 0 var(--accent); }
  .line[aria-disabled] { color: color-mix(in srgb, var(--text) 60%, transparent); }
  /* The checkbox's tick (D179), on the one that is picked. */
  .line[aria-selected="true"]:not([aria-disabled])::before {
    content: ""; position: absolute; left: 9px; top: calc(50% - 4px); width: 9px; height: 9px; background: var(--accent);
    clip-path: polygon(14% 44%, 0 65%, 50% 100%, 100% 16%, 80% 0%, 43% 62%);
  }
  .head { padding: 7px 12px 2px; font-weight: 600; color: color-mix(in srgb, var(--text) 75%, transparent); }
  /* High contrast takes the fills, which say where the keyboard is and which
     one is picked. The system's own colours for both keep them. */
  @media (forced-colors: active) {
    .line.on { forced-color-adjust: none; color: HighlightText; background: Highlight; box-shadow: none; }
    .line[aria-selected="true"]:not([aria-disabled])::before { forced-color-adjust: none; background: CanvasText; }
    .line.on[aria-selected="true"]::before { background: HighlightText; }
  }
</style>
