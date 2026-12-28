// The media keys and the system's own controls, where the engine takes them
// for the page (`Engine.keys_to_page`, D260). By itself WebKit plays and
// pauses the element and does nothing with next and previous. Each key goes
// to Rust instead, which sends it to whatever is playing (D81), so it does
// not matter which of our pages the system gives it to. Nor whose title it
// shows: every page wears that of what the channel describes.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const KEYS = { play: "play", pause: "pause", stop: "stop", nexttrack: "next", previoustrack: "previous" } as const;

/** What the system is to show (Rust's `NowPlaying`), or null for nothing. */
export type Showing = { title: string; artist: string } | null;

type Session = Pick<MediaSession, "setActionHandler" | "metadata">;

/** Pass the keys on and wear what Rust says is on, until the function it returns is called. */
export function holdKeys(session: Session): () => void {
  for (const [action, key] of Object.entries(KEYS)) {
    try {
      session.setActionHandler(action as MediaSessionAction, () => {
        invoke("media_key", { key }).catch(() => {});
      });
    } catch {
      // An action this engine does not know. The others stand.
    }
  }
  const wear = (s: Showing) => {
    session.metadata = s ? new MediaMetadata({ title: s.title, artist: s.artist }) : null;
  };
  const off = listen<Showing>("media:shown", (e) => wear(e.payload));
  // What is on now, asked once this page listens.
  off.then(() => invoke<Showing>("media_shown")).then(wear).catch(() => {});
  return () => void off.then((f) => f()).catch(() => {});
}
