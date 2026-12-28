// What a player window does with the media element it holds: Main with its
// <audio>, the video window with its <video>. An element says less than it
// seems to. On one that failed to open, `play()` is refused with no event; a
// `play()` that a newer load or a pause overtook rejects just as a real
// refusal does; its `play` event says it was asked to play, before it has
// opened anything; and one built anew starts at full volume. The windows read
// and drive their element through these, so the rules can be tested without
// one. A track that failed to open is handed to the library (`playAsks`), and
// what the library does with it is here beside that (`handedBack`), the one
// rule in this file that the library keeps rather than a player window.

export type PlayState = "playing" | "paused" | "stopped";

/** What Play means for the track Main holds. */
export type PlayStep = "start" | "reopen" | "resume";

/**
 * What Play does. With nothing held, or stopped, it is a standing start, the
 * library's call (D97). Otherwise the element plays on from where it is
 * (D68), unless it holds an error: then nothing is loaded in it and `play()`
 * is refused without a word, so the file is opened again, which is the
 * library's to do (`playAsks`). It may be back, on a drive that came back
 * (D143).
 */
export function playStep(held: boolean, stopped: boolean, failed: boolean): PlayStep {
  if (!held || stopped) return "start";
  return failed ? "reopen" : "resume";
}

/**
 * What Main asks the library for a Play it does not answer itself, or null
 * when the element it holds plays on. A standing start is the library's
 * (D97), and so is opening a track again. Main holds the path it was handed
 * before the open failed, and a drive that comes back under another letter
 * takes its files to another path (D143): read again from the element, the
 * old path fails again, for a file that is there. The library holds the row
 * as it is now.
 */
export function playAsks(step: PlayStep): "player:start" | "player:reopen" | null {
  if (step === "start") return "player:start";
  if (step === "reopen") return "player:reopen";
  return null;
}

/**
 * What the video window does when it is asked for a video. The one it holds
 * plays on from where it is (D68), and any other is opened from its row. So
 * is the one it holds while a message stands in its place, as Main's failed
 * track is (`playAsks`, D209): the address the window has is the one that
 * failed, and a drive that came back under another letter has taken the file
 * to a new one (D143). Tried again there, the video was said to be one this
 * computer can't play, and it was not.
 */
export function videoStep(held: number | null, asked: number, failed: boolean): "resume" | "open" {
  return held === asked && !failed ? "resume" : "open";
}

/**
 * What the library does with a track Main handed back: open the row again
 * and leave the pick at `pick`, or have Main let go of the track.
 */
export type HandedBack<T> = { open: T; pick: number | null } | { letGo: number };

/**
 * The library's answer to `player:reopen` (D209). The row is looked for as
 * the library holds it now: in the queue, then in the whole library, since
 * the queue may be another list by now, and never holds a row whose drive is
 * out (D143).
 *
 * There, it is opened again from that row, and the row picked in the
 * playlist window stays picked. This is Play on the track Main already
 * holds, as a resume is, not a track beginning (D97), so it uses up no pick
 * whether the file opens this time or not: a retry that failed again would
 * otherwise have cost the row the person pointed at, and Stop then Play
 * would try the dead track once more.
 *
 * Gone, Main is told to let go of it, as it is for a removal. A row can
 * leave the library without Main hearing of it (the library's offer to drop
 * the rows whose files have gone), and with no answer Play on a track nobody
 * has a row for does nothing and says nothing. With the track let go, the
 * next Play is a standing start (D97).
 */
export function handedBack<T extends { id: number }>(
  id: number,
  queue: readonly T[],
  tracks: readonly T[],
  picked: number | null,
): HandedBack<T> {
  const row = queue.find((t) => t.id === id) ?? tracks.find((t) => t.id === id);
  return row ? { open: row, pick: picked } : { letGo: id };
}

/**
 * What to say about a `play()` the element refused, or null for nothing.
 *
 * An `AbortError` is no refusal: it is how the element says a newer load or a
 * pause overtook this `play()` before it began, and whatever overtook it has
 * its own say. And when the element holds an error, its own verdict ("can't
 * open this file") is the specific one. The words are for what is left.
 */
export function playRefusal(e: unknown, failed: boolean): string | null {
  if (failed) return null;
  const said = typeof e === "object" && e !== null ? (e as { name?: unknown; message?: unknown }) : null;
  if (said?.name === "AbortError") return null;
  return `Couldn't play: ${said?.message ?? String(e)}`;
}

/**
 * `HTMLMediaElement.HAVE_FUTURE_DATA`: the element has opened its source and
 * has the data to play on from where it is. It is where an engine fires
 * `canplay`, and `playing` for an element that was asked to play.
 */
const HAVE_FUTURE_DATA = 3;

/** Whether an element says it can play what it holds. */
export function canPlay(readyState: number): boolean {
  return readyState >= HAVE_FUTURE_DATA;
}

/**
 * The track whose file Main's element was last handed, and whether the
 * element has begun to play it.
 */
export type Handed = { id: number; begun: boolean };

/**
 * `handed`, after a look at the element. A track has begun once the element
 * says it can play it, and stays begun for as long as the element holds that
 * file: a seek or a stall drops `readyState` in the middle of a song, and the
 * song is not paused by it. Only the element's own word begins it, read here
 * from `readyState` whatever event prompted the look, so nothing rests on the
 * order an engine fires `play`, `canplay`, `playing` and `error` in.
 */
export function looked(handed: Handed | null, readyState: number): Handed | null {
  if (!handed || handed.begun || !canPlay(readyState)) return handed;
  return { id: handed.id, begun: true };
}

/** Whether the element has begun to play the track Main holds. */
export function hasBegun(held: number | null, handed: Handed | null): boolean {
  return held !== null && handed?.id === held && handed.begun;
}

/**
 * What Main says of the track it holds, to the channel, to the other windows
 * and on its own display; or null, for nothing yet (D214).
 *
 * A track is playing once the element has begun to play it, never because it
 * was asked to. The element's `play` event is the asking: it comes before the
 * file is opened, so said then, a file that had moved was playing for an
 * instant, to every client of the channel, until the element's error took it
 * back. While the element is still opening the track it was asked to play,
 * the answer is null: the track has nothing new to say. Not playing, which it
 * may never be, and not paused either, which would put a pause into every
 * change from a playing track to another that opens. What the track said
 * last stands until the element says which it is, on the channel while the
 * track has it and on Main's display (`trackShows`). The one thing said at
 * the ask is to a channel a video has, which the track takes there
 * (`askSays`). The other windows are told which track Main holds at once,
 * and that it is playing only on "playing".
 *
 * `held` is the id of the track Main holds, `paused` and `failed` are the
 * element's own, and `handed` is what the element was handed (`looked`).
 */
export function trackSays(
  held: number | null,
  stopped: boolean,
  paused: boolean,
  failed: boolean,
  handed: Handed | null,
): PlayState | null {
  if (held === null || stopped) return "stopped";
  if (paused || failed) return "paused";
  return hasBegun(held, handed) ? "playing" : null;
}

/**
 * What Main says as it asks its element to play the track it holds, with the
 * word that takes the channel from a video (`started`, D214); or null, for
 * nothing.
 *
 * A track that has begun is playing the moment it is asked, and takes the
 * channel by that (D69). One that has not is still to be opened. It is not
 * playing, and may never be, but it has been started: a video was paused for
 * it (D69), and Play is its to answer from here (D209). So the channel is
 * its from the ask, not from the element's verdict, which is seconds away on
 * a drive that has to wake; left with the video until then, Main showed the
 * paused video, and its Play resumed it over the track just asked for. The
 * track reads paused there until it plays.
 *
 * The mirror takes the word in only while a video has the channel
 * (`Mirror::absorb`): a track that has it already says nothing new while it
 * opens (`trackSays`).
 */
export function askSays(held: number | null, handed: Handed | null): PlayState | null {
  if (held === null || hasBegun(held, handed)) return null;
  return "paused";
}

/** What Main's own display reads of its track: a state, or none with no track. */
export type Shown = PlayState | "none";

/**
 * What Main's display reads of its track after a look at the element (D214):
 * what the track says (`trackSays`), and while it says nothing, what the
 * display read last. A track that is opening lights nothing new, so PLAY
 * stays lit from one playing track to the next, and from a standing start
 * the display goes from stopped, or from nothing, straight to playing.
 * Derived from the element alone it read paused for as long as the open
 * took, and PAUSE lit on the way in to every track started from stopped.
 */
export function trackShows(held: number | null, says: PlayState | null, last: Shown): Shown {
  if (held === null) return "none";
  return says ?? last;
}

/**
 * What Play / Pause as one press does to the track Main holds (D214): the
 * mini-player's button, the track's own row in the library, the tray's and
 * the pipe's `toggle`. `shows` is what the display reads of the track after
 * a look at the element (`trackShows`).
 *
 * A track that reads playing is paused, and anything else is played, which
 * is Play's to work out (`playStep`): a resume, a standing start, a failed
 * track opened again. So the press does what the button it sits under says,
 * since the button is labelled from the same word. Read from the element's
 * `paused` it did not: an element is not paused from the moment it is asked
 * to play, so for as long as a track took to open under a display that read
 * stopped, paused or nothing, the button said Play and the press paused the
 * track just asked for, which then never sounded. That track is played
 * here, which is nothing to an element already asked. One that is opening
 * under a display still reading playing, from the track before it, is
 * paused, as its button says.
 */
export function toggleStep(shows: Shown): "play" | "pause" {
  return shows === "playing" ? "pause" : "play";
}

/**
 * The state the video window reports (D70). `stopped` is its word for having
 * nothing it can play: no element, or one on its way out because the track
 * was let go or a message has taken the picture's place. Rust hands the
 * channel back to the track on that word (D209), so it is never said of a
 * video that can play: one the person stopped is paused on its first frame
 * (D69).
 */
export function videoState(el: { paused: boolean } | null | undefined, showing: boolean): PlayState {
  if (!el || !showing) return "stopped";
  return el.paused ? "paused" : "playing";
}

/**
 * Asked for the track it already holds, a window plays it. That is nothing
 * to one that is playing, so a re-click never rewinds (D68); a resume for one
 * that is paused (D69); and from the top for one that has ended, which is how
 * repeat one plays a video again (#115, D97). A refusal is the element's to
 * report, in its own events.
 */
export function playHeld(el: { play(): Promise<void> } | null | undefined): void {
  el?.play().catch(() => {});
}

/** How loud an element is, and whether it is muted. */
export type Level = { volume: number; muted: boolean };

/** The level an element is at. */
export function levelOf(el: Level): Level {
  return { volume: el.volume, muted: el.muted };
}

/**
 * Give an element the level the last one was left at. The level is the
 * window's, not the element's: a `<video>` built anew starts at full volume
 * and unmuted, and without this every one the window builds would too.
 */
export function wearLevel(el: Level, level: Level | null): void {
  if (!level) return;
  el.volume = level.volume;
  el.muted = level.muted;
}

/**
 * Whether an element is playing what it holds, read from the element itself
 * at whatever event prompts the look: not paused, and able to play. A video
 * window's level is its own from the first time this is so (`firstLevel`).
 */
export function isPlaying(el: { paused: boolean; readyState: number }): boolean {
  return !el.paused && canPlay(el.readyState);
}

/**
 * The level a video window plays its next video at (D214). `worn` is what
 * its element wears, or null before it has built one, and `own` is whether a
 * video has played in the window yet (`isPlaying`).
 *
 * Once one has, the level is the window's own and it keeps it. Until then it
 * is the track's, as Main last set it, and unmuted: Main's volume shows and
 * drives whatever is playing (D81), so the first video to play in a window
 * starts where that slider is, and not at the full volume an element is
 * built with. An element that never played does not make the level the
 * window's: a first video that would not open was built at the level Main
 * had then, nobody heard it, and the next video takes Main's as it is now.
 * `track` is null when Main has not said yet, and the element is then left
 * as it is.
 */
export function firstLevel(worn: Level | null, own: boolean, track: number | null): Level | null {
  if (own || track === null || !Number.isFinite(track)) return worn;
  return { volume: Math.min(1, Math.max(0, track)), muted: false };
}

/**
 * What the video window's title bar reads: the title of the video it holds,
 * and the window's own name once it holds none, as before it held any.
 */
export function windowTitle(held: { title: string } | null, bare: string): string {
  return held ? held.title : bare;
}

/**
 * What Main's title strip says is wrong, or null when it has nothing to say
 * (D214).
 *
 * An error in Main is its own track's, or its own engine's: the file that
 * would not open, the element that refused. The strip is the one line the
 * window has, and while a video is the transport it is the video's, as the
 * clock and the buttons are (D81). So the message waits with its track. A
 * track that would not open, left for a video, used to keep the strip and
 * its remove over that video for as long as it played. When the channel
 * comes back to the track the message is there again, as true of the track
 * as when it was said.
 */
export function stripSays(error: string | null, video: boolean): string | null {
  return video ? null : error;
}

/**
 * Whether a file loaded anew at `at` seconds lands no further off than a
 * seek there would. A FLAC does not in WebKit: it lands seconds early, 2 at a
 * quarter of a minute and 9 at two thirds of one (D258). At its start any
 * file is right.
 */
export function landsLikeASeek(path: string, at: number): boolean {
  return at === 0 || !/\.flac$/i.test(path);
}

/** The longest MP3 that is loaded anew at a pause where old sound would follow, in seconds. */
const MP3_ANEW = 600;

/**
 * Whether a pause does better to load a file of this kind anew than to leave
 * it. A place reached by playing is right, and one loaded anew is only as
 * right as the kind lets it be: exact in an M4A, a WAV and an AIFF, and in an
 * MP3 off by what its index rounds away, half a second in a song and seconds
 * in an hour's mix, and the clock is off with it from then on. Left alone, the
 * track skips a quarter to half a second and the clock is right; or, where a
 * seek is loaded anew too (`old`), it begins with up to a second and a half of
 * old sound, and then a song does better loaded anew (D258).
 */
export function betterAnew(path: string, secs: number, old: boolean): boolean {
  if (/\.(m4a|wav|aiff?)$/i.test(path)) return true;
  return old && /\.mp3$/i.test(path) && secs <= MP3_ANEW;
}

/**
 * Whether Main, having just paused its track, loads the file anew where it
 * stands, for an engine that needs it (`Engine.anew_on_pause`, D258). Only a
 * track that has begun and goes on from there: not one that has ended, or
 * that is on its way to another place, and never one that failed, which
 * would hide what is wrong.
 */
export function anewAtPause(el: { ended: boolean; seeking: boolean; error: unknown }, begun: boolean): boolean {
  return begun && !el.ended && !el.seeking && !el.error;
}

/** What became of a file that would not open (Rust's `library::TrackFile`, D259). */
export type TrackFile = { is: "away"; drive: string } | { is: "gone" } | { is: "there" } | { is: "unread" };

/** The words for it, and whether they offer to remove the row. */
export type Said = { said: string; remove: boolean };

/**
 * What a player window says of a file that would not open. The element says
 * the same of one that has gone as of one it cannot play, so until the disk
 * has been asked (`null`) no more is said than is known. Only one that has
 * gone is offered for removal (#78): said of a file that is there, "Moved or
 * deleted?" is untrue, and the remove beside it takes the row of a file
 * that plays on another computer.
 */
export function fileSays(file: TrackFile | null, what: "file" | "video"): Said {
  const words = (said: string, remove = false) => ({ said, remove });
  const video = what === "video";
  switch (file?.is) {
    case "gone":
      return words("Can't open this file. Moved or deleted?", true);
    case "away":
      return words(
        video
          ? `This video is on ${file.drive}, which isn't plugged in. Plug it in and it plays.`
          : `On ${file.drive}, which isn't plugged in`,
      );
    case "there":
      return words(
        video ? "This computer can't play this video. Its file is still there." : "This computer can't play this file",
      );
    case "unread":
      return words("This file could not be read");
    default:
      return words("Can't open this file");
  }
}

/** The same in the library, where the row is, by its title. */
export function rowSays(title: string, file: TrackFile | null): Said {
  switch (file?.is) {
    case "gone":
      return { said: `Can't open “${title}”. Moved or deleted?`, remove: true };
    case "away":
      return { said: `“${title}” is on ${file.drive}, which isn't plugged in. Plug it in and it plays.`, remove: false };
    case "there":
      return { said: `“${title}” is there, but this computer can't play it.`, remove: false };
    case "unread":
      return { said: `“${title}” is there, but it could not be read.`, remove: false };
    default:
      return { said: `Can't open “${title}”.`, remove: false };
  }
}

/** `HTMLMediaElement.HAVE_CURRENT_DATA` and `NETWORK_IDLE`. */
const HAVE_CURRENT_DATA = 2;
const NETWORK_IDLE = 1;

/** Whether a video that has told its size and length has its first picture. */
export function hasPicture(el: { readyState: number }): boolean {
  return el.readyState >= HAVE_CURRENT_DATA;
}

/**
 * Whether a video that has told its size and length will never play, looked
 * at some seconds later: the element is waiting for nothing more from the
 * file, and has no first picture. WebKit leaves an AV1 WebM so for good on a
 * Mac with no decoder for it, with no error (`Engine.blind_without_error`).
 */
export function neverPlays(el: { readyState: number; networkState: number }): boolean {
  return !hasPicture(el) && el.networkState === NETWORK_IDLE;
}

/**
 * Whether a video that is playing has a picture track and no picture. WebKit
 * plays the sound alone of an AV1 MP4 with chapters, as yt-dlp writes them,
 * on a Mac with no decoder for it, and says nothing. A file with no picture
 * in it has no picture track.
 */
export function soundAlone(el: { videoWidth: number; videoTracks?: { length: number } }): boolean {
  return el.videoWidth === 0 && (el.videoTracks?.length ?? 0) > 0;
}
