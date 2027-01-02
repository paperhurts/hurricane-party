<p align="center">
  <img src="design/icon/capybara-boombox-1254.png" width="340" alt="A capybara in a yellow rain jacket holding a boombox over his head">
</p>

# hurricane-party

Offline-first media library and player. Save YouTube playlists, videos, and MP3s to disk
so they're watchable when the internet is down during a hurricane. Classic Winamp-style
skinnable windows that magnetize to each other.

Windows, Mac and Linux. Tauri v2 + Svelte 5 + Vite. SQLite. yt-dlp, ffmpeg, and deno as sidecars.

**Personal tool, not a product.** Built for one engineer riding out hurricane season.

---

## Read this first

`docs/decisions.md` is the decision log and it is **authoritative**. When anything
contradicts it, the other thing is wrong or stale. Start there, then `CLAUDE.md` for
working conventions and the workflow.

## Getting set up

Windows PowerShell 5.1, the one every Windows install has, is enough. `pwsh` is not
required anywhere in this repo.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\check-prereqs.ps1    # what is missing, and installs the git hooks
powershell -NoProfile -ExecutionPolicy Bypass -File tools\fetch-sidecars.ps1   # ~230 MB, pinned versions, gitignored
pnpm install
pnpm tauri dev
```

`check-prereqs.ps1` reports every tool the build needs and where to get it. It also sets
`core.hooksPath` to `tools/git-hooks`, which refuses a direct push to `main`: main moves
only by merging a pull request on GitHub.

`fetch-sidecars.ps1` populates `src-tauri/binaries/` with the three bundled helpers.
Versions are **pinned deliberately** (O11) — a surprise yt-dlp bump the day before a
storm is the wrong failure. Bump them on purpose, test, then commit the new pin. The
pinned files come from this repo's own `sidecars-*` release, each checked by SHA-256,
because upstream prunes its dated builds (D184).

On Linux (#187), the same with a shell script, and the app run under XWayland (D181):

```sh
tools/fetch-sidecars.sh
pnpm install && pnpm build
cd src-tauri && cargo build --features tauri/custom-protocol
GDK_BACKEND=x11 ./target/debug/hurricane-party
```

For its icon in the dock and a place in the app grid, `tools/desktop-entry.sh` writes a
`.desktop` file for this user that starts that build (`--remove` takes it away; #268).
While it is there, the app grid starts that build and not an installed one.

On a Mac with Apple silicon `tools/fetch-sidecars.sh` fetches that Mac's own three (D262).

| Sidecar | Why | Decision |
|---|---|---|
| `yt-dlp` | The only extractor, ever | D2, D47 |
| `deno` | JS runtime for yt-dlp's EJS challenges | D46 |
| `ffmpeg` | MP3 extraction and cover art. yt-dlp's own build (on a Mac, Jellyfin's), pinned by checksum; a person can point the app at their own | D3, D133, D262 |

### Getting a build without the toolchain

**To use it:** the download page, [hurricane-party.paperhurts.dev](https://hurricane-party.paperhurts.dev/),
or straight to the [latest release](https://github.com/paperhurts/hurricane-party/releases/latest).
The zip is the exe and its three sidecars, with no folder of its own inside: unzip it into
a folder made for it, anywhere, and run `hurricane-party.exe`. To update, close the player
and unzip into that same folder, over the old files. Your library, skins and companions
are kept elsewhere and stay as they are. The `companions` folder beside the exe holds only
the three that ship; the ones you import are in
`%APPDATA%\dev.paperhurts.hurricane-party\companions`.
Windows 11 already has the WebView2 runtime. The first run trips SmartScreen because the
exe is not signed: *More info*, then *Run anyway*.

**On a Mac:** `hurricane-party-mac.dmg`, for Apple silicon (M1 or newer) and macOS 15 or
newer. Take it from the download page: it comes out a while after the other two, so the
latest release may not have it yet (D285, D287). Open it, drag the player onto
Applications, and start it from there. macOS says it came from the internet: click *Open*.
To update, quit the player and do the same with the new file, choosing *Replace*. Your
library, skins and companions are in
`~/Library/Application Support/dev.paperhurts.hurricane-party` and stay as they are.

**On Linux:** the
[latest release](https://github.com/paperhurts/hurricane-party/releases/latest) also has
`hurricane-party-linux.deb`, for Ubuntu 24.04 or newer on an Intel or AMD PC (D239). Close
the player if it is running, open a terminal in the folder the file is in, and:

```sh
sudo apt install ./hurricane-party-linux.deb
```

apt fetches the system libraries it needs, so be online for that. Then start it from the
app grid. A newer file installs over an older one the same way; delete the old file before
you download it, or the browser gives the new one another name. `sudo apt remove
hurricane-party` takes the program away. Neither touches your library, skins or companions,
which are in `~/.local/share/dev.paperhurts.hurricane-party`.

**To test a branch:** the `release-exe` workflow (Actions tab → *Run workflow* on the
branch) builds the same zip and `.deb` and uploads them as artifacts, which need a GitHub
login and expire after 14 days. It also installs the `.deb` on two versions of Ubuntu,
plays downloads with it and removes it again. Pushing a `v*` tag runs it too and publishes
the result as a Release with the stable asset names the download page links to (#66). The
`mac-dmg` workflow packs the Mac's `.dmg` and uses it on two versions of macOS (D286). That
one is for trying, and macOS stops it at its first start; the one people get is signed on
the owner's Mac (D285), and the first lines of `tools/build-dmg.sh` say how.

## Commands

```sh
pnpm tauri dev                                              # run it
powershell -NoProfile -ExecutionPolicy Bypass -File tools\dev.ps1   # the same, after freeing port 1420 and a stray exe (#11)
pnpm check                                                  # svelte-check + tsc
pnpm test                                                   # vitest: the frontend's pure logic (skins, importer, palette, play order, analyser)
pnpm build                                                  # the frontend's production bundle, as the release build makes it
powershell -NoProfile -ExecutionPolicy Bypass -File tools\shot.ps1 -Match main   # screenshot a running window into .sid/
powershell -NoProfile -ExecutionPolicy Bypass -File tools\keyout.ps1 -In art.jpg -Out icon.png   # flat background -> transparent square PNG, then: pnpm tauri icon icon.png
powershell -NoProfile -ExecutionPolicy Bypass -File tools\sheet.ps1 -In frames -Out pack -Frame 64   # pose PNGs -> companion sprite sheet + manifest (docs/companion-art.md)
powershell -NoProfile -ExecutionPolicy Bypass -File tools\captain-sheet.ps1   # make skins/companions/captain from Cap'n Capy's strips (D289)
powershell -NoProfile -ExecutionPolicy Bypass -File tools\chrome-sheet.ps1   # redraw skins/eyewall/*.png from its manifest (docs/skin-manifest.md)
powershell -NoProfile -ExecutionPolicy Bypass -File tools\purricane-sheet.ps1   # redraw skins/purricane/*.png the same way (D132)
powershell -NoProfile -ExecutionPolicy Bypass -File tools\make-test-wsz.ps1  # a synthetic classic .wsz with every sprite labelled, for testing the importer
powershell -NoProfile -ExecutionPolicy Bypass -File tools\make-odd-imports.ps1  # the odd skins and companions an importer must refuse or take, into .sid/, and what each should do (D207)
pnpm tauri build --no-bundle                                # release binary, no installer
tools/build-deb.sh                                          # Linux: pack a release build into the .deb (its first lines have the steps)
python3 tools/test-deb.py                                   # Linux: use the installed .deb on a hidden screen, as release-exe does
tools/build-dmg.sh                                          # Mac: build and pack the .dmg for trying, or with --sign the one people get (its first lines have the steps)
python3 tools/test-dmg.py                                   # Mac: use that .dmg with a home folder of its own, as mac-dmg does; its windows do show

cargo test --manifest-path src-tauri/Cargo.toml --lib               # app tests
cargo test --manifest-path crates/hp-control/Cargo.toml             # protocol tests
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets     # lint; warnings are errors
cargo clippy --manifest-path crates/hp-control/Cargo.toml --all-targets
cargo fmt --manifest-path src-tauri/Cargo.toml --check              # format check; CI runs this
```

## Driving it from outside

The app listens on a named pipe, `\\.\pipe\hurricane-party`, while it runs; on Linux it is
a Unix socket, `$XDG_RUNTIME_DIR/hurricane-party.sock` (D195), and on a Mac
`~/Library/Caches/hurricane-party.sock` (D274). Anything that
can open a pipe can drive the transport and read what is playing, and a second pipe
streams the spectrum analyser as binary frames for things like an LED wall. There is no
plugin loader and never will be (D8): this is the whole external surface, and it runs in
your process, not the app's.

The protocol is frozen at version 1 since v1.0 (D151). `docs/control-api.md` is the
reference, and `examples/viz_bars.py` a small program to start from.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\control-client.ps1            # handshake, then status
powershell -NoProfile -ExecutionPolicy Bypass -File tools\control-client.ps1 toggle     # play/pause whatever is playing
powershell -NoProfile -ExecutionPolicy Bypass -File tools\control-client.ps1 listen     # watch now_playing_changed and friends
powershell -NoProfile -ExecutionPolicy Bypass -File tools\viz-client.ps1 -Show          # live spectrum bars, 30 Hz, and a latency summary
```

Both scripts are harnesses, not the example client; they show the shape of a session
in a few dozen lines each. The contract (handshake, commands, events, the viz frame
layout, and the measured latency) is `docs/control-api.md`.

## Workflow

Say what you want. The session branches off `main`, builds it, and opens a pull request;
the owner hand-tests anything that shows on a screen and merges on GitHub. Issues are the
list of work that isn't happening yet. CI runs the gates above on every PR. Details, and
the two remaining Claude Code commands, are in `CLAUDE.md`.

## Layout

| Path | What |
|---|---|
| `src/` | Svelte frontend. One HTML entry point per OS window — `index.html` (the library), `main.html`, `eq.html`, `playlist.html`, `video.html`, and `root.html`, the hidden window that owns the classic three (D41) |
| `src-tauri/` | Rust core: window engine, pipeline, job queue, SQLite, control server |
| `crates/hp-control/` | The public control protocol, frozen at version 1 since v1.0 (D151) |
| `skins/eyewall/` | The skin that ships, in `hp-skin/1`, and the template to copy for your own (D90) |
| `skins/purricane/` | The skin the Purricane theme wears, laid out from the designer's screens (D132) |
| `docs/` | Specs. `decisions.md` wins over everything |
| `design/screens/` | Claude Design prototypes. **Visual reference only** — the prototype is not the spec |
| `tools/` | Prerequisite check, sidecar fetch, dev launcher, git hooks, control-pipe and viz harnesses, screenshot and real-input helpers, the Eyewall sheet generator, a test `.wsz` maker, icon background remover, companion sheet packers, the Linux and Mac packages and their tests |
| `design/icon/` | The capybara. Icon source and README art |
| `.github/` | CI, the on-demand release build, issue and PR templates |
| `.claude/` | Claude Code skills, hooks, and agents for the workflow in `CLAUDE.md` |
| `.sid/` | Scratch screenshots, gitignored |

Data lives in `%APPDATA%\dev.paperhurts.hurricane-party\` — `hurricane-party.db`,
the `.lock` beside it that keeps a second player off it (D217), `library/`,
`skins/` (every skin imported or made), and `cookies.txt` once you have
exported one from a browser (D113). On Linux it is
`~/.local/share/dev.paperhurts.hurricane-party/`, and on a Mac
`~/Library/Application Support/dev.paperhurts.hurricane-party/`. For a clean reset
delete that directory, and the one where the web view keeps the EQ and a few view
settings: `%LOCALAPPDATA%\dev.paperhurts.hurricane-party\` on Windows,
`~/Library/WebKit/dev.paperhurts.hurricane-party/` on a Mac. On Linux it is the same
directory.

## Where the project is

| | |
|---|---|
| v0.0 | Window engine spike. All six stages passed, bond model is **GO** (D45). `bond.rs` was ported byte-identical and now evolves under its own tests (D66); the spike repo is archived |
| v0.1 | URL → MP3 → list → plays |
| v0.2 | SQLite, persistent queue with byte-level resume, playlists |
| v0.3 | Video window, local folder import, control API handshake + transport |
| v0.4a | The window system: bonding, splitter, shade modes, grouped z-order, layout persistence, stranded-group rescue |
| v0.4b | **Done 2026-09-11.** Chrome from tokens (D72), Main plays with the analyser on the radar ramp, 10-band EQ, the playlist window, seams that glow and discharge, 2x chrome, the playlist's corner grip, an oscilloscope, the viz stream on its own pipe (`hello` advertises `viz`; measured in `docs/control-api.md`), the windowshade as a mini-player, Main as the one transport (D81), the download page and tagged Releases (D82), the capybaras in their homes (#62), removing a track from the library (D83, D84), minimise as a group and the library to the tray (D86, D87), the captain's frames (`design/sprites/captain/`, `docs/companion-art.md`), three bond-model rules from hand tests (D85, D88, D89), and then the sprite renderer: all three windows drawn from `skins/eyewall/` through `hp-skin/1`, the skin that ships and the template a person copies to make their own (D90–D99). Along the way: Play from a standing start plays the list, shuffle is a lap and repeat is off, one or all (D97), a click on a library root rescans it (D95), 2x lives on Main's title bar (D96), and the glow is yours to turn off (D100) |
| v0.5 | **Done 2026-09-13.** The `.wsz` loader, supported to a degree (D102–D111), and the headline: **Make a skin…** from any picture (D122, D124). Along the way: signing in for age-restricted videos with cookies from a file or a browser (D112, D113, D115, D118), importing a YouTube playlist with a picker (D114, D119), playlists renamed, deleted and ordered (D116), downloads paused and resumed (D117), the playing list kept apart from the list being browsed (D120), library search, filter and sort (D121), the role names every theme fills (D108), and the playlist bar's LIB and SEL (D123, D124). It closed with the other half of the headline, **Paint your own…** on a numbered template (D129), your own EQ presets saved or imported from `.eqf` (D128), and **Purricane**, as the designer drew it, with its own skin and the kaleidoscope (D130, D132) (`docs/decisions.md`, D27) |
| v0.6 | **Done 2026-09-17.** The week before the storm: the Cone radar behind the windows (D135), the roots watched while the app runs (D137), a chosen download folder (D136), the storage budget with its meter and ceiling (D138), **Hurricane Party Planning** — one paste box, one press, and downloads that wait out a lost connection (D140, D141) — integrity checking at import and quietly after launch (D142), a flash drive whose tracks hide while it is out and whose root follows it to a new letter (D143), and smart playlists that fill themselves from a rule (D144) |
| v1.0 | **Done 2026-09-27.** The control pipe is frozen at protocol 1 (D151), so other programs can build on it: they can see where the windows are (D148), list, search and play the library (D149), and follow the analyser's colours (D150). It comes with a reference (`docs/control-api.md`) and a Python example (`examples/viz_bars.py`). Also: a selection of tracks added to a list at once (#185), and a minimised player that stays minimised through song changes (D152) |
| v1.1 | **Done 2026-09-28.** **Cap'n Capy**, a desktop companion: a capybara who stands on the player's windows, walks along them, break-dances on the beat, naps when the music stops, jumps when his window is jolted, and can be petted and carried. He is his own small program on the control pipe (D147, D154 to D161). Tick **Cap'n Capy** in the library to meet him |
| v1.2 | **Done 2026-09-29.** Make your own companion and pick which one appears: **Paint a companion…** writes a template to draw on, and **Import companion…** takes that, a finished pack, a folder of frames, or an Aseprite sprite-sheet export with a tag per state, and packs it crisp at both sizes (D162 to D165). **Wee Man**, a tuxedo kitten, comes along as a second companion (D164). A companion stays on top, falls to the floor when another window covers the one he stands on, and goes down with his window when it is minimised (D166). **v1.2.1**: on the floor he stays out front when the player's windows all go down, until you carry him back onto one (D168) |
| v1.3 | **Done 2026-09-29.** A visuals window for the party: press **VIS** on Main and the music fills a window, or the whole screen on a double-click. Two styles to pick from: **Flow**, trails of light streaming out from a ring of the waveform, the way Geiss and MilkDrop drew them in Winamp, and **Fractal**, a Julia set that turns and changes shape with the music. Both wear the skin's colours (D169, D170) |
| v1.4 | **Done 2026-09-29.** The Cone radar over your own house: flip **Radar** to **My ZIP**, type your ZIP code, and the loop centres on you, with the rings as distance from you and only the alerts for your spot, not the whole state. For everyone who lives between two radars. The ZIP code table ships inside the app, so nothing new goes out on the network (D171) |
| v1.5 | **Done 2026-09-30.** **Señor Bones**, a mariachi skeleton with his guitar, joins Cap'n Capy and Wee Man as the third companion (D176), and every companion now dances through the whole song, not only its punchy bits (D175). **EQ AUTO**, as in Winamp: give a track its own EQ with **FOR THIS TRACK**, and with AUTO on it plays that way (D178). Settings have a window of their own, and the library reads like a music library (D173, D174). Along the way: search finds "Eivør" when you type "eivor" (D172), a skin that draws shuffle and repeat the same on and off says so at import (D177), an imported companion can be removed, and Purricane's checkboxes and scrollbars are no longer dark squares and bars (D179, D180). |
| v1.5.1 | **Done 2026-12-04.** On Windows, a window dragged onto a screen at another scale takes that screen's size and keeps it, across restarts too (D187 to D193); the Cone radar is crisp (D186); a companion can have up to 32 poses a state (D183); a shaded Main's windows float together after a re-dock or a relaunch (D196); a quick second edit in the playlist lands on the row you pointed at (D197); Main expanded at the bottom of the screen lifts its windows to keep them on it (D198); and a double-click on a shaded playlist no longer throws the windows above it off the top of the screen (D199). |
| v1.5.2 | **Done 2026-12-24.** Stability and security: a download never deletes or writes over what was in the folder before it; pausing, cancelling or quitting ends the download at once and leaves nothing running; the queue rests quietly while the internet is gone and picks up when it is back; **Check files** finishes and stops marking healthy `.mkv`, `.webm`, `.mov` and `.avi` files unreadable; **Download again…** keeps a track's playlists and its EQ; a big folder or a sleeping drive no longer freezes the windows while the library is read or changed; and yt-dlp and its helper, deno, are up to date (D203 to D230). |
| v1.5.3 | **Done 2026-12-25.** Smaller things: the Play/Pause key works however long the pause, and Next, Previous and Stop work too (D231); the player is **Hurricane Party** in Windows' volume list, with its own icon (D232); no dark outline round a button when you press a key (D233); a long download shows how far it is, where its bar only pulsed; a song that comes as an MP3 has its cover (D235); and clicking a folder keeps the titles and artists of videos you downloaded (D236) |
| v1.6 | **Done 2026-12-26.** **Linux.** `hurricane-party-linux.deb`, beside the Windows zip, puts the player on Ubuntu 24.04 or newer: the same windows that snap together, the same skins and library (D181, D182, D239), and the companions (D241). Where a stack of windows is too tall for the screen, the playlist gives up some height so they all fit (D242, D243). On both systems: dropdowns are drawn in the theme's own colours (D240); **Open your companions folder** in Settings; and the library's header shows the exact version (D237). On Windows, companions stay sharp at 2x on a scaled screen (D238), and one whose window was minimised and then closed comes back |
| v1.6.1 | **Done 2026-12-26.** Docked windows stay together. Rolling up a window brings up what it would have left hanging, such as Main docked low beside a long playlist, and unrolling puts everything back where it was (D245). On Linux, windows docked side by side fit the screen at 2x, all but three in a row on one under 1650 pixels across: the playlist gets shorter or narrower, the windows beside it move up if they have to, and 1x gives it back until you close the player (D244) |
| v1.6.2 | **Done 2026-12-29.** On Windows, Main, the equalizer and the playlist are whole at any **Text size** (Settings, Accessibility), where one over 100 % cut off their right and bottom edges, the close button among them (D275). On both systems: a video with no sound is not marked unreadable (D270); a video on a drive that came back under another letter plays when you ask for it again; a file that won't open is looked for first, and only one that has gone is offered for removal (D259); a new playlist is named in a box of the app's own (D271); the `._` files a Mac leaves on a flash drive are not taken for tracks (D265); and two drives that trade letters keep their own tracks, when the library has the same folder on each (D272) |
| v1.7 | **Done 2027-01-01.** **Mac.** `hurricane-party-mac.dmg`, signed, and checked by Apple for malware, puts the player on a Mac with Apple silicon and macOS 15 or newer: the same windows that snap together, the same skins and library, the downloads, and the companions (D246 to D286). It has a menu bar there, with Cmd+M and Cmd+W for the classic windows too (D276), takes the media keys (D260), and downloads the best video that Mac can show (D263). On all three systems: the EQ and PL buttons of Purricane and of classic skins are lit from the start (D281); words that only just miss fitting on a skin are squeezed and no longer cut off (D278); the rolled-up Main scrolls a title when it does not fit, whatever its length (D284); Backspace takes a track out of a list, as Delete does (D279); and Play / Pause in the menu by the clock works however often the library was hidden (D276) |
| v1.7.1 | **Done 2027-01-02.** **Cap'n Capy is redrawn**, smooth where he was pixel art, with a new break dance: the splits in the air, head spins and a dab (D289). He is a little bigger, so he needs more room above a window to stand on it. And a companion's dance can play whole moves between one beat and the next, with one line in its `companion.json` (D288) |

The canonical milestone table is in `docs/decisions.md` (D27).

## Things that are not negotiable

Short version; `CLAUDE.md` has the full list.

- **Zero network at playback time.** Enforced by CSP, not by policy (D29)
- **Dark only.** Bright themes exist; a light *mode* does not
- **The job queue survives hard power loss.** SQLite WAL (D10)
- **No in-process plugin loader.** The control API is the only external surface (D8)
- **Never hardcode a color.** Import `design/tokens.json`
- **yt-dlp is the only extractor.** No custom scrapers, ever

<p align="center">
  <img src="design/icon/capybara-lounging-1254.png" width="300" alt="The capybara lying on a hurricane warning flag in sunglasses, boombox beside him">
  <br>
  <sub>Hurricane warning. The music is already downloaded.</sub>
</p>
