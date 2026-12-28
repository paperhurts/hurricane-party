<script lang="ts">
  import { tick } from "svelte";
  import type { firstPresses } from "./press";

  // Asks for a name, in place of the web view's own prompt box, which a Mac's
  // web view does not have: there it answered nothing, and no playlist could
  // be made (#187, D271). One box for a window, asked with `ask`.

  let { onPress }: {
    /** The window's own rule that a double-click is one press (D215). The
     * box goes at the first click of one, and the second would reach whatever
     * is under it. What asks for a name is behind the same rule, or its
     * second click would land in the box. */
    onPress: ReturnType<typeof firstPresses>;
  } = $props();

  const id = $props.id();
  let box: HTMLDialogElement;
  let field: HTMLInputElement;

  let label = $state("");
  let name = $state("");
  let good = $derived(name.trim() !== "");
  let answer: ((name: string | null) => void) | null = null;

  /** The name a person gave, trimmed, or null if they gave none. */
  export async function ask(what: string, suggested = ""): Promise<string | null> {
    done(null);
    label = what;
    name = suggested;
    const answered = new Promise<string | null>((resolve) => (answer = resolve));
    await tick();
    box.showModal();
    field.focus();
    field.select();
    return answered;
  }

  function done(named: string | null) {
    const say = answer;
    answer = null;
    if (box.open) {
      box.close();
      // WebKit can leave the focus in here, and the next Escape with it.
      field.blur();
    }
    say?.(named);
  }

  const create = (e: MouseEvent) => onPress(() => good && done(name.trim()))(e);
  const cancel = (e: MouseEvent) => onPress(() => done(null))(e);

  /** Whether the box was open when the key that is down went down. */
  let inside = false;

  /** Every key is the box's while it is open, wherever the focus is: Tab goes
   * past its last button to the page. The window's own Escape would clear the
   * checks the new playlist is to be made of (D84), and its Ctrl+F go to the
   * search box. So this is heard on the way down, before anything else. */
  function onkeydown(e: KeyboardEvent) {
    // A key held down is one press, and does no more once the box has come or
    // gone under it. Enter would make the playlist the moment it was asked
    // for, or ask for another.
    const spent = e.repeat && inside !== box.open;
    if (!e.repeat) inside = box.open;
    if (!box.open && !spent) return;
    e.stopPropagation();
    const escape = e.key === "Escape";
    const find = (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f";
    if (spent || escape || find) e.preventDefault();
    // An Escape that drops the letters an input method is at closes nothing:
    // WebKit on a Mac says so by the 229 alone, since the composing has ended
    // by the time the key is heard.
    if (escape && !spent && !e.isComposing && e.keyCode !== 229) done(null);
  }

  /** A press beside the field leaves the typing in it. */
  function onmousedown(e: MouseEvent) {
    if (e.target !== field) e.preventDefault();
  }
</script>

<svelte:window onkeydowncapture={onkeydown} />

<!-- `close` is for an engine that closes it by a way of its own. It comes a
     moment late, when the box may be open again for another name. -->
<dialog bind:this={box} aria-labelledby={id} {onmousedown} onclose={() => box.open || done(null)}>
  <!-- Enter in the field presses the first submit button, which is Create. -->
  <form onsubmit={(e) => e.preventDefault()}>
    <label {id} for="{id}-field">{label}</label>
    <input id="{id}-field" type="text" bind:this={field} bind:value={name} autocomplete="off" spellcheck="false" />
    <div class="acts">
      <button type="submit" disabled={!good} onclick={create}>Create playlist</button>
      <button type="button" class="ghost" onclick={cancel}>Cancel</button>
    </div>
  </form>
</dialog>

<style>
  /* The app's own menus' look (the library's +), over a page held back. */
  dialog {
    width: min(340px, calc(100vw - 28px)); padding: 14px; color: var(--text); background: var(--ground);
    border: 1px solid var(--accent);
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--accent) 40%, transparent), 0 0 12px color-mix(in srgb, var(--accent) 25%, transparent);
  }
  dialog::backdrop { background: color-mix(in srgb, var(--ground) 60%, transparent); }
  form { display: flex; flex-direction: column; gap: 8px; }
  label { font-size: 12px; font-weight: 600; color: color-mix(in srgb, var(--text) 75%, transparent); }
  input { width: 100%; font-size: 13px; padding: 5px 8px; }
  .acts { display: flex; flex-direction: row-reverse; gap: 8px; margin-top: 4px; }
  .acts button { padding: 3px 10px; font-size: 12px; }
  .acts .ghost { border-color: transparent; color: color-mix(in srgb, var(--text) 75%, transparent); }
</style>
