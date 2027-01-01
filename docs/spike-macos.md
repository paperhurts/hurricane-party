# The macOS spike (#187)

**Status:** done. Every window-engine stage passes on GitHub's Macs (macOS 15, 26 and 27) and by hand on the owner's, and the verdict is **go** (D248): the same app, not a reduced one, with five rules for the port and what the hand test added to them (below). A real second display is still to be tried, and does not hold up the port.

**What it answers:** whether the player on a Mac is the same app, with three classic windows that bond, or a reduced one. That is the question v0.0 answered for Windows (D45) and `spike-linux.md` for Linux (D182).

**What it produces:** the findings at the end of this file, with a measured number or a plain yes or no for each stage, and decision rows from them. Code is a means of measuring; anything worth keeping is ported in its own PR after the verdict.

---

## Where it runs

1. **A first read on GitHub's Macs**: the `macos-15`, `macos-26` and `xcode-27` runners (macOS 15.8.3, 26.7.3 and 27.0.1), all Apple silicon, each with one 1024×768 display at scale 1 and 60 Hz. They are virtual machines with no speakers and no real mouse, so **a pass there is provisional**. The second display is one the harness makes (`CGVirtualDisplay`), 1280×800 at 2x, to the left of the first. While it is attached the first is 1920×1080, so unplugging it shrinks the first too.
2. **The verdict on the owner's Mac**: an M1 MacBook Air (2020) on macOS 26, with a real trackpad, a Retina panel and a second display (D43).

## How it differs from v0.0

As the Linux spike did, it builds **the real app** and adds to `platform/` only what a stage needs in order to be measured, on a branch `spike/macos` that is not merged. The app is a debug build, packaged and signed ad hoc by tauri, with the page from `dist/`.

The scripts are in `tools/spike-macos/` there: Swift for the input (`CGEvent`) and for reading where windows are (`CGWindowList`), Python for the control pipe and the test sounds, Objective-C for the second display. `.github/workflows/spike-macos.yml` there builds the app and runs every stage on each push to the branch. The logs and screenshots it uploads are kept for 14 days.

It looks further than Linux's did. The web view is the other thing that could say no to a music player, so what WebKit does with sound, with files, and with a page nobody can see is measured here too. Not in the spike: the sidecars, the companion, and a signed download.

## The stages

v0.0's stages 0 to 6, in v0.0's order and with v0.0's criteria, and the Linux spike's stage 7. The mark for the drag is D39's: at most 1 px over the floor at 200 and 800 px/s, and at most 1.1 frames of latency, which is 18 ms at 60 Hz. What is new on a Mac:

**0. Which unit.** macOS places windows in points, and a point is one or two pixels depending on the display. The engine counts in physical pixels. On a Mac with two displays at different scales, no single count of pixels runs across both; only points do.

**1. The drag loop.** Whether AppKit, macOS's own window code, lets an app place its windows on every move, and what WebKit's pointer events cost.

**2. Grouped z-order.** There are no owned windows (D41). A click raises one window, and the engine has to raise the rest.

**3 to 5. Bonding, the splitter, breaking bonds**, as on Linux.

**6. Two displays**, one at 1x and one at 2x, and one of them unplugged with the player on it (D57).

**7. Topmost, minimising and restoring as a group**, and the cursor.

---

## Findings: the first read (2026-12-26)

- **It builds nearly as it is.** The app compiles for a Mac on the stub, and its 768 tests and hp-control's 29 pass there. The companion's 95 pass too, but it does not get past clippy. WebKit draws the classic chrome correctly on 15 and 26.

- **On GitHub's macOS 27 no page is drawn at all, and that is the machine's fault and not the app's.** Every screenshot of the player there has blank pages in windows that are otherwise right. Four plain web views with none of our code in them come out just as blank, and so does Safari, and WebKit's log says why: `IOSurface creation failed`, which is the memory a picture of a page is put in. The page itself is there: WebKit's own snapshot of it is right, and the buttons answer. So what is said of 27 below is where windows are, what they do and what is heard. **How the player looks on 27 has not been seen.**

- **Stage 0: the engine counts in points, and nothing in it changes.** macOS has one grid that runs across every display, in points from the top left of the first one. With that as the engine's unit and every display's scale reported as 1, a position set reads back exactly, and `bond.rs` and the magnet work as they are. The 2x chrome was tried on the 2x display and is sharp there (15 and 26). Counting in pixels does not work. tao, the library under Tauri that handles windows, turns points into pixels by the scale of the display the window is on, so one spot has two numbers and windows land in the wrong place (14 times in each run).

- **Stage 1: a pass, once Rust follows the pointer and not the page.** The page's pointer events are what drives a drag on Windows and Linux. On macOS 15 that passes here too. On 26 and 27 WebKit passes the pointer's moves on about half a frame late, and the drag misses the mark. A plain Mac window with no web page in it kept to it in every pass but one, so the delay is WebKit's. With Rust reading the same moves from AppKit itself (an `NSEvent` monitor, while the page still begins and ends the drag), the app does as well as the plain window. Excess in points, latency in frames; bold misses the mark:

  | | Page drives: excess at 200 / 800 | Latency | Rust follows: excess at 200 / 800 | Latency | A plain window's latency |
  |---|---|---|---|---|---|
  | macOS 15 | −1.2 to −0.7 / −5.8 to −2.8 | 0.61–0.80 | −1.3 to −0.8 / −4.9 to −3.5 | 0.61–0.75 | 0.70–0.87 |
  | macOS 26 | 0.1 to 1.0 / **1.3 to 4.6** | **1.11–1.35** | −1.2 to −0.9 / −7.2 to −3.6 | 0.53–0.74 | 0.67–0.79, once **1.14** |
  | macOS 27 | **0.7 to 1.2 / 3.9 to 5.2** | **1.20–1.36** | −1.4 to −0.8 / −6.1 to −3.3 | 0.58–0.78 | 0.65–0.83 |

  From three runs, with two or three passes at each speed in each, and without the one late press below. The three windows were never seen apart mid-drag: the app moves all three in one go, and macOS's window server has the three moves together. That is better than Linux, where they part for 2 to 3 ms.
  - **The press is taken from the press itself.** Rust used to read where the pointer was when the page's word of a press arrived. On a Mac that can be late: one first drag on 26 ended 61 points behind the pointer, because the player had measured from where the pointer had got to. With that word held back by 300 ms on purpose, every drag ended 18 to 261 points behind; with the place taken from AppKit's own event, none did, on all three systems.

- **Stage 2: a pass, by raising the group.** Clicking Main's title, the EQ's title, the playlist's title or inside the playlist brings all three in front of another app, and clicking the other app covers all three. The library stays where it was. A button takes the very click that brings the player forward, 20 times in 20 on each system, which is the app asking for it (`accept_first_mouse`): without that a window behind another app only comes to the front.

- **Stages 3 to 5: a pass, 0 wrong.** The playlist's grip resizes it in its steps (275×116 to 325×203 and back) and stops at its least; the seam under Main moves the group; a seam double-clicked breaks, Main goes alone, and the EQ takes the playlist with it; Main let go 5 and 6 points short of the EQ snaps back and the three move as one. After twenty more drags every window is where it should be to the point. That is with the page driving and with Rust following.

- **Stage 6: a pass, after one guard.** While a window is dragged over the edge between two displays, AppKit puts it "right" for the display it has come to: `_setFrame:fromAdjustmentToScreen:`, which sends it back to where it was at launch. The engine's next move brings it back, so on a slow crossing the player jumped home and back several times, by up to 375 points. All but two of 35 drags still ended in the right place (those two 51 and 154 points short), which is why it takes a check of every step on the way to see it. Chromium refuses the same two AppKit calls while a tab is dragged. With them refused while the button is down the jumps home are gone. With Rust following the pointer as well, all 66 drags ended in the right place and no step was longer than 19 points, which is three of the pointer's own. (With the page still driving, the group once stood still for 212 points and caught up in one step.)
  - Bonded and flush at every rest, on both displays and across the seam between them. A window over the seam shows on one display at a time, as every window does on a Mac with *Displays have separate Spaces* on, its default.
  - Pushed up past the menu bar, the group stops under it, together (D88). **Not tried:** a group hung off a side or the foot of the screen with no display beyond it, and snapping on the second display, which v0.0's stage 6 asks for.
  - **The second display unplugged with the player on it:** the group comes to the display that is left, together and in reach.

- **Stage 7: a pass, after one fix.** Rolled up, Main floats with its group (window level 3) and stays in front of another app that is clicked; unrolled, it comes down. Minimised, Main takes the EQ and the playlist with it (they are hidden, as on Linux), and opening the app again brings all three back where they were. At first it came straight back up by itself: a minimised window gets a place in the Dock, the Dock grows by a tile, the work area shrinks, and the display watchdog (D57, D224) took that for a lost display.

- **Starting: on macOS 15 a window can stay blank, and there is a way round it.** Started again and again as it is now, the player came up short of a page in 11 of 60 starts there: Main, the EQ, the playlist or the library, with nothing in it for as long as it was watched. In 80 starts on 26 and 20 on 27 none of the three classic windows was ever blank (the library was not counted in those).
  - **The fault is in Apple's code.** Each web page has a process of its own, and the player's all keep their compiled shaders in one folder. When several open it at the same moment, one can wait for good on a lock that another holds until it ends (`flock`, in `libCoreFSCache`, under Metal). Every blank page that was looked into was waiting there, before it had begun to load. No report of it was found.
  - **Fewer pages, or one after another, does not cure it.** Without the three hidden root windows (D41), which a Mac has no use for, 7 of 60 starts were short; with the classic pages loaded in turn as well, 9 of 60, because the empty page a window starts with can get stuck too. Ending the stuck process is not enough by itself either: the page does not come back, having never begun.
  - **Ending the stuck process and asking for the page again does.** Two seconds after the windows are made, any page that has not begun gets that. In 120 starts 18 needed it, and all four pages came up in every one, the first time they were asked for again.

- **Sound: a pass on 15 and 26. On 27 there is a bug of WebKit's to get around, and a way round it.** Six files, whose pitch says which second is playing, went through the app's own EQ and analyser (D5). MP3, M4A, WAV and FLAC all come through; every change of track began at the beginning, after about half a second of silence; and from a quarter of a second after a start, what the analyser sees is within a tenth of a second of the clock.
  - **After a pause, a seek or a stop, macOS 27 first plays old sound**: something from before, for anything from a tenth of a second to more than a second and a half, and only then the right place. In the first full run it happened every time, 30 of 30, with all four kinds of file. On 26 the same acts give up to 0.4 s of silence and then the right place. On 15 they give up to 0.2 s of silence, and after a seek or a stop about 0.15 s of old sound. It is [WebKit bug 328316](https://bugs.webkit.org/show_bug.cgi?id=328316), open, with a fix written and not merged.
  - **Loading the file anew at the new position gets round it.** In 18 tries on 27, three with each file, no old sound was heard. Loaded anew at the moment of the pause, play begins again within an eighth of a second, sooner than it does now. Loaded anew for a seek, there are 0.2 to 0.5 s of silence first. The sound then runs up to a quarter of a second ahead of the clock, on 27 alone.
  - **FLAC seeks land beside the mark** on all three: 0.9 to 2.6 s early after a seek ahead to 30 s, 0.6 to 1.3 s late after one back to 10. The clock does not know. A seek table in the file does not help. Loading anew at a position is worse for FLAC, by up to 7 s; loaded anew and then sought, it is no worse than a seek. Measured again for the port it was worse too, so a FLAC is not loaded anew (D258).
  - After a pause, up to half a second of the song is skipped on 26, and a fifth of a second on 15.

- **What plays.** MP3, M4A, AAC, FLAC, WAV, AIFF, Opus and Ogg Vorbis; H.264, HEVC and VP9 in MP4, H.264 in MOV, and VP9 in WebM, whose sound never reaches an EQ or analyser ([WebKit bug 276813](https://bugs.webkit.org/show_bug.cgi?id=276813)); the app plays WebM in the video window, which has neither. **What does not:** MKV, AVI and WMA on any Mac, and AV1 on one with no decoder in its chip, which is every Mac before the M3. YouTube's best picture is often AV1, so what the app downloads on a Mac is a decision.

- **A player nobody can see keeps playing.** Covered by another app's window, behind the video window, and minimised: a video was started over the pipe, the two tracks after it followed by themselves, and a video paused for 30 s played again. That is on all three systems. WebKit has since added a rule that a page hidden and silent for ten seconds may not start sound by itself, and macOS 27.3 has it, which no runner did.
  - **The stream of the music's levels (the visuals window, the companion, the pipe) falls to between one and two frames a second, of the 60 asked for**, because WebKit slows the timers of a page nobody can see. With the same timer in a Worker it holds 55 to 60 on all three, seen, covered or minimised.

---

## Findings: the verdict, on a real Mac (2026-12-27)

An M1 MacBook Air (2020) on macOS 26.6.2, its own 2x panel at 1680×1050 points and 60 Hz, a trackpad, no second display. The app of the first read (the last commit of `spike/macos`), a debug build made on that Mac and signed ad hoc, under a name and a data folder of its own. The owner did the steps by hand (D43), and the session read the app's log and where its windows were; the two said the same but for one thing (sleep, below). The playlist's title bar and the left edge were the session's, with the Mac's own pointer.

- **It builds on a Mac at home.** The pinned Rust, Node 22 and pnpm 9.0, with empty files standing in for the sidecars.
- **Stages 1 to 5: a pass.** The three windows are dragged by any of their title bars and stay together and under the pointer. Every press was taken within a point of where the pointer was. Main undocked at its seam, went alone, snapped back and was docked again. **The seam between the EQ and the playlist, which no script on GitHub's Macs had pulled, resizes the playlist** in its steps, and the windows are flush at the end of it. Clicking one brings up all three. How late a drag runs was not measured here, only judged by hand: a script needs macOS's leave to move the pointer.
- **Stage 7: a pass.** Minimised and brought back from the Dock, rolled up and floating, unrolled.
- **Quit and opened again**, the player is where it was, at 2x, with the playlist's height, and rolled up if it was.
- **The edges of the screen, Cmd+H and Stage Manager: a pass.** Pushed off a side or the foot of the screen, the three go together and stop with a title bar in reach: at 2x, 80 points of it at the left. In Stage Manager they are kept as one set. Minimising there was not tried, and the port's hand test found that it took only Main: a minimised window goes to Stage Manager's strip and not to the Dock, and AppKit still calls it open (D257).
- **Sound: a pass, by ear**, on the spike's own tones, with seeks, the EQ and the play key. What was playing goes on after sleep. Real music and video were not tried.
- **In Mission Control the player is hidden while it is rolled up**, and shows when it is not. That is macOS's rule for a window above the normal level, unless the window says otherwise (`NSWindowCollectionBehaviorTransient`). The owner is content with it (D249).
- **A minimised player comes back up by itself when the display goes to sleep.** Two times in two. The watchdog (D57, D62) took the sleeping display for a lost one and rescued the player. With the player up, the same mistake moved nothing. It is the fifth rule over again: neither a changed work area nor a display asleep is a changed display.
- **The chrome is sharp, but not in its own face.** No font ships with the app (`theme.md`), Iosevka is not on this Mac, and the face that stands in for it is wider: *STOP* on Main is cut short. Any computer without Iosevka has a stand-in, so this is not a Mac's alone. Since D278 it is squeezed to fit, as PLAY and PAUSE were.

**The verdict. Go: the bond model holds on a real Mac, and the port is the five rules, not a reduced app.**

---

## What the port needs

From the runs above and from reading: Apple's documentation, WebKit's source and bug list, and tauri's, tao's and wry's source at the versions in `Cargo.lock`. A second reader checked most of it. **(measured)** is from a run here; the rest is read and not yet seen.

### The windows: five rules

None of them touches `bond.rs`. The first three are a Mac's own, the fourth is Linux's (D182, D201: only the group that was touched is raised), and the fifth is a mistake the watchdog could make anywhere.

1. **Count in points (measured, D247).** The Mac's part of the code gives the engine its displays, windows and pointer in points, says every display is at scale 1, and puts windows where it is told. The control pipe's positions are then points on a Mac too, and `layout.rs` has to send them so.
2. **Rust follows the pointer (measured)**, for a drag of a title, a seam and the grip alike, from where the press itself says it was. The page begins the gesture and ends it.
3. **AppKit's two adjustments are refused while the button is down (measured)**: `_setFrame:fromAdjustmentToScreen:anchorIfNeeded:animate:` and `_setFrameAfterMove:`. They are Apple's private calls, which the Mac App Store does not allow and an update to macOS could change. Chromium overrides both.
4. **The group is raised together, and the satellites hidden while Main is minimised (measured)**: `orderFrontRegardless`, and topmost as window level 3.
5. **A changed work area is not a changed display (measured), and nor is a display asleep (measured on the owner's Mac).**

And with them:

- **Every call to macOS's window code goes through one helper that runs it on the app's main thread.** Nothing may wait for that helper while it holds the engine's lock, or the app can lock up (D54's rule, on a Mac).
- **Take the first click (measured)**: `accept_first_mouse` on every classic window.
- **Opening the app again, or its Dock icon**, has to do what a second start does elsewhere (D217): bring the player up, the library too.
- **A menu of our own.** Tauri's default one has Close and Minimise items that only beep on a window with no title bar. The Edit items have to stay, or paste stops working in the text boxes. Built (D276). macOS adds Fill, Center and Move & Resize to its Window menu unasked, and those are refused for the classic windows (D280).
- **`Playlist.svelte` takes Delete and not Backspace**, which is what a Mac's delete key sends. Built: it takes both, on every system (D279).

### Sound, video and the page

- **Media over the loopback server**, as on Linux (D185). Tauri's own scheme answers at most 1 MB at a time, and long videos fail on it.
- **On macOS 27 a pause, a seek and a stop load the file anew (measured)**, until WebKit's fix is out: at the moment of the pause or the stop, so that play is quick, and at the new position for a seek. Built, for the kinds of file that can be entered where they are asked to be (D258), and at a pause on every Mac, since on 26 the track skips a quarter to half a second there. At a pause that is M4A, WAV and AIFF, and on 27 a short MP3 as well. Measured by the pitch of a tone that rises with the clock, a FLAC lands 2 s early at 15 s and 9 s at 40, and an MP3 at a variable rate up to 0.8 s off in 4 minutes and 7 s in an hour.
- **Main's levels tick from a Worker (measured)**, or the visuals, the companion and the pipe stop dancing when the player is covered (D258).
- **A page that has not begun two seconds after its window is made is ended and asked for again (measured)**, or on macOS 15 the player sometimes starts with a blank window. Tauri says when a page begins (`on_page_load`); ending its process is a private call of Apple's (`_killWebContentProcessAndResetState`).
- **No hidden root windows on a Mac.** They exist to own the others (D41), and nothing owns a window there. Each costs a web page's process.
- **A page that has begun, and whose process then ends, comes back by itself (measured)**: WebKit loads it again, on all three systems, and Main asks for the state as it does after any reload. What was playing has stopped.
- **macOS 27.3 will not let a hidden, silent page start sound by itself.** A play sent from another window or the pipe should still work: it reaches Main as a Tauri event, which WebKit should count as a person's press. One that Main starts from its own timer, hidden and silent for ten seconds, may be refused. It needs a test on 27.3.
- **2x chrome may be soft on macOS 15.** WebKit before Safari 26.4 does not count the page's zoom in `devicePixelRatio`, so a 1x display gets the 1x art and the canvases draw at half size. Rust can tell the page its zoom.
- **Files it cannot play were called missing.** Main and the video window said the file was moved or deleted, and offered to take it out of the library. On a Mac that would be said of files that are fine. Now the disk is asked first (D259).
- **An AV1 video can fail without an error (measured on the owner's M1)**: a WebM opens and never starts, and an MP4 with chapters plays its sound with no picture (D259).
- **A track played and paused while Main is out of sight starts by itself when Main is back (measured)**, [WebKit bug 325646](https://bugs.webkit.org/show_bug.cgi?id=325646) (D261).
- **Every dropdown closed as it opened (measured).** WebKit on a Mac gives a pressed button no focus and takes it from what has it, and the list closes when its control loses it. The press now keeps the focus where the list put it (`src/lib/Dropdown.svelte`, D240). Anything else that waits for a clicked button to have the focus will wait in vain here.
- **`window.prompt()` does nothing in this web view**, so no playlist could be made by hand. A name is asked for in a box of the app's own now, on all three systems (D271).
- **The media keys:** WebKit answers play and pause by itself, and next and previous do nothing without us, so the pages pass them all to the router (D260). From macOS 27.3 a covered or minimised player may lose them ten seconds after a pause ([WebKit bug 336598](https://bugs.webkit.org/show_bug.cgi?id=336598), reported on iOS), so the app may have to take the keys itself, as on Windows (D231).
- **Nothing kept the Mac awake** through a night of downloads. macOS has an activity call for that, held now while one runs and for the first half hour of a wait for the connection (D264). While music plays, macOS's own audio service should do it.

### Files, downloads and the system

- **The library folders are watched, and a stick is followed (measured)**, with disk images of the four formats (D272). Ending a download's whole process tree, free space and opening a folder came before (D264).
- **FSEvents says nothing when a drive is ejected or pulled out**, unless the folder it watches is the top of it, and goes on hearing whatever is mounted at that place next. A descriptor on the folder itself hears it (D272).
- **A stick renamed ends no watch (measured)**: the descriptor hears nothing, and FSEvents tells only of the top of the stick itself. A watch made for its old name then hears nothing more, or whatever is mounted there next. A folder above the watched one, renamed by its capitals alone, leaves it deaf too, and FSEvents says so only when asked to (D272).
- **A FAT stick is not always mounted with its own UUID (measured).** macOS gives it a random one when it takes the stick's own for in use: a copy of the stick in beside it, or on macOS 15 the stick itself, taken out and put straight back. Disk Arbitration still has the right one (D272).
- **Asking what every program has open can wait for a server that has gone (measured)**, whoever has a file there open: macOS asks the file's own drive. So the asking has a second and no more (D272).
- **An app has room for 256 open files (measured)**, unless it asks for more, and one that hears of renamed folders keeps about nine for each library folder. It asks for more now (D272).
- **A slow copy is silent between its first moment and its last (measured)**, where Linux and Windows hear it grow. So the two seconds of quiet let it through, and what holds it back is asking who has it open (D272).
- **A stick lists an accented name in other letters than it was written in (measured)**, exFAT and FAT alike, and FSEvents gives the one it was written in (D272).
- **No permission was asked for a disk image under `/Volumes` (measured).** For a real stick macOS should ask once. A folder picked in the Add folder box should need no asking. To be seen with a real one.
- **Killing a parent before its children can end the player (measured).** A Mac counts such a child's end against the player's process group, and with anything in the group stopped at that moment tells all of it to hang up. So children go first (D264). It shows only in what launchd starts, an app opened from Finder or a step on GitHub's Macs, and never from a terminal: `kern_proc.c` in Apple's xnu source, `fixjobc` and `orphanpg`, and [the same fault in .NET](https://github.com/dotnet/runtime/pull/135624).
- **The pipe's socket** is at `~/Library/Caches/hurricane-party.sock`, where `docs/control-api.md` always said (D274). In the temp folder, whose own path is 49 bytes of the 103 a socket's may have, the companion's would not have fitted (measured).
- **SQLite needs `checkpoint_fullfsync`** for the job queue to survive a power cut as it does elsewhere. It is on (D264).
- **The browser list for cookies was empty**: its folders are elsewhere. Firefox needs no password and is in it; Chrome and its kin ask for the Keychain's, and are not (D266).
- **A stick gets a second file beside each one (measured)**, `._` and the name of the first, which a scan and the lookup of a download took for the real one (D265).
- **The companion** has a window of his own, an `NSPanel` (D273). **A click passes through where he is not drawn (measured on 26)**, down to the one pixel, but only with the layer AppKit makes for a view and only while nothing has ever called `setIgnoresMouseEvents`, not even with false. None of it is documented, so the checks ask every Mac they run on.
- **To another program a window that is minimised, hidden or closed is the same (measured)**, so the player says which on the pipe (D273). **One on another desktop is still answered for by its number (measured)**, without the mark `kCGWindowIsOnscreen`.
- **AppKit says nothing of a minimise or of Cmd+H that tao passes on, and stops the main thread for half a second while a window goes into the Dock (measured)**: the layout on the pipe went stale, or came late. The player listens for them itself (D273).

### The download

- **Apple silicon only.** macOS 27 is the last with Rosetta. By estimate 85 to 110 MB, by how hard the image is pressed (the helpers and packs alone were 74 to 98, measured), against 139 for Windows.
- **yt-dlp as its folder build (measured)**, cut to one architecture. The single file unpacks itself on every run, and some people report 5 to 45 seconds each time (D262).
- **deno** keeps its maker's own signature. **ffmpeg** has no Mac build from where ours comes from (D133), so it is Jellyfin's (D262).
- **A `.dmg`, signed, notarised and stapled**, by a script of this repo's own: tauri signs every sidecar with the app's own rights and does not notarise the `.dmg`. Stapled, it opens on a Mac with no internet, which is what this app is for.
- **The app has to be sealed whole.** The bundle tauri makes today is not: `codesign --verify --deep --strict` refuses it (measured), and macOS calls such an app *damaged* once it has been downloaded, with no way past. tauri's own ad hoc signing is no answer: it signs deno over without the right to make code as it runs, and deno then dies at its start (measured, on a copy).
- **yt-dlp's folder holds 104 programs and libraries**, signed ad hoc at most. Neither tauri nor `codesign --deep` signs what lies in `Contents/Resources`, or says so. The script finds each by its kind and signs from the inside out.
- **The oldest macOS it opens on is set to 15.0** (D285). It was not, and the bundle said 10.13, where deno and ffmpeg need 12: the player would have opened there and no download would have worked.
- **The companion's program goes in `Contents/Helpers`**, not beside the player in `Contents/MacOS`. There macOS takes him for the player, and opening the app starts nothing while he runs (measured on 26). His packs go in `Contents/Resources/companions`. Both programs look there on a Mac (D286).
- **Packed and used (measured, on the owner's Mac on 26)**, by `tools/build-dmg.sh` and `tools/test-dmg.py` (D286): 103 MB, with 108 programs and libraries in it, sealed in nobody's name. It starts, downloads an MP3, an H.264 and a VP9 video through its own yt-dlp and ffmpeg, plays each, and starts the companion, and the seal is whole afterwards. Started from the image itself, where nothing can be written, it does all of that too. **Signed and under the hardened runtime (measured, 2027-01-01)** it does the same, and `spctl` takes both the app and the image as *Notarized Developer ID*. Apple's check of an account's first three things took 14 minutes, 26 and about one. macOS does not let the stored sign-in be read while the screen is locked, so the Mac is kept unlocked while they are sent. **The first start of a downloaded one, by hand:** fetched with a browser, dragged to Applications and opened, and it ran.
- **The signing certificate stays on the owner's Mac**, and GitHub holds no copy of it (D285).

---

## Left for the real Mac

What GitHub's Macs cannot answer. By hand, with a real trackpad and mouse (D43). **Done on 2026-12-27:** 1, 3, 5 and 6, and 4 but for a tiled window and another app in full screen. **Still to do:** those two, and 2, which waits for an adapter. 7 and 8 need a Mac on macOS 27 and one on 15.

1. Stages 1 to 5 again, on a real display at 2x, where a frame is a frame.
2. A real second display at another scale, plugged in and pulled out with the player on it, and snapping on it.
3. A group hung off a side and the foot of the screen with nothing beyond.
4. macOS's own ways with windows: Mission Control, Stage Manager, a drag to the screen's edge (which tiles a window), another app in full screen, Cmd+H and Cmd+Q.
5. Sleep and waking, with music on.
6. How it sounds, and the media keys.
7. How the player looks on macOS 27, on some real Mac that has it.
8. Whether a real Mac on macOS 15 leaves windows blank as GitHub's does. The owner's is on 26.

## The owner's to decide, before the port is planned

1. ~~**Which Macs.**~~ Apple silicon only, and macOS 15 and newer (D285): the oldest GitHub still has to test on. From 26 on only, the blank windows at the start and the soft 2x chrome would not be ours to get round.
2. ~~**What it downloads.**~~ The best that is not AV1, or AV1 where the chip decodes it (D263). The choice in Settings was not built, and is still there to ask for. It was: H.264 up to 1080p, which every Mac plays; the best that is not AV1, which adds VP9 (it played in MP4 on all three, at 720p); or the best of any kind, as now, which is often AV1 and then plays only from the M3 on. (Recommended: the best that is not AV1, and a choice in Settings for the rest.)
3. ~~**Whose ffmpeg.**~~ Jellyfin's (D262). It was: yt-dlp's team makes none for a Mac (D133). Jellyfin's is ready-made and kept up (GPLv3); one built here is ours to keep up.
4. ~~**One release or two.**~~ The Mac's on its own (D285), since Apple can hold it for days. It was: whether a Mac build that fails holds back Windows and Linux too, as Linux's does now (D239).
5. ~~**The mini-player on other Spaces**, and over apps in full screen: whether it follows.~~ It does not (D249).
6. ~~**Whether to pay Apple for the signature.**~~ It is signed, by a company's membership that was there already (D285). What was found on 2027-01-01:
   - **Free.** Nothing is paid and nobody is named. macOS 15 and newer stop the app at its first start, in a box with no way on: the person goes to System Settings > Privacy & Security, where **Open Anyway** is offered for about an hour, and says yes with an administrator's password. Most likely again for each new version. On a Mac run by a school or a firm it may be closed. Homebrew's own list does not take such an app. Windows ships unsigned too (D82), but there the way on is in the box itself. What a person let the app read may be asked for again after an update; a certificate of our own making, which costs nothing and names nobody, may cure that. Not tried.
   - **Paid**, 99 USD a year, not given back. The first start asks one ordinary question, offline too. What is out goes on working if the payments stop. The signature shows a name to anyone who has the app, on the player and on the yt-dlp and ffmpeg in it: a person's legal name, or that of a registered company with a website of its own. The certificate is renewed every year. Some new members were refused the check for weeks, with *Team is not yet configured for notarization*. Apple may withdraw a certificate as it sees fit, and then the copies people have stop opening: it did so to a video downloader in 2020, by mistake, for about a day. The member answers for the app to Apple, its costs in a claim included.
