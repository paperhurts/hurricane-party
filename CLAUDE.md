# hurricane-party

Offline-first media library and player. Save YouTube playlists, videos, and MP3s to disk so they're watchable when the internet is down during a hurricane. Classic Winamp-style skinnable windows that magnetize to each other.

Windows, Mac and Linux. Tauri v2 + Svelte 5 + Vite. SQLite. yt-dlp, ffmpeg, and deno as sidecars.

---

## Precedence — when sources disagree

1. **`docs/decisions.md`** — the decision log. If something contradicts it, the other thing is wrong or stale
2. **`docs/*.md`** — the specs
3. **`design/`** — visual reference **only**

The prototype is not the spec. Design exports show intent, not contract. If the prototype has a control the specs don't mention, say so rather than building it unasked. If a measurement conflicts, the spec wins.

If no decision covers a choice, make the obvious call, write it down (a row in `decisions.md`, in the same PR), and say so in the PR. Ask only when the options lead to materially different work, or when it's a taste call that's the owner's: what it looks like, what it's called, what it's for. A decision that turns out wrong gets superseded by a new row in the PR that changes course. That's the whole procedure.

---

## Where things are

| Path | Read it when |
|---|---|
| `docs/decisions.md` | **Always.** Short. Start here |
| `docs/v0.4-brief.md` | History, v0.4 is built. What ported from the spike, which findings became requirements, and why stage 6 ran first |
| `docs/spike-v0.0.md` | History, the spike returned go (D45). Its stage order and pass/fail criteria, when a window-engine question goes back to first principles |
| `docs/spike-linux.md` | The port's first step (#187, D181): v0.0's stages asked of Linux under XWayland, in WSL first and on the owner's Linux laptop for the verdict, which was go (D182): the same app, with four Linux rules for the port |
| `docs/spike-macos.md` | The Mac's turn (#187, D246): the same stages on GitHub's Macs and by hand on the owner's, whose verdict was go (D248): the same app, with five rules for the port, and what WebKit does with the player's sound and pages |
| `docs/architecture.md` | Data model, import pipeline, yt-dlp/ffmpeg invocation, EQ audio graph |
| `docs/windows.md` | Window bonding, snapping, splitter resize, skin formats. Read before touching anything window-related |
| `docs/skin-manifest.md` | The `hp-skin/1` native format. Read before touching the skin renderer, the `.wsz` importer or the skin maker — all of them write *into* it |
| `docs/control-api.md` | The public IPC protocol and viz stream. Read before changing anything in `crates/hp-control/` |
| `docs/theme.md` | Eyewall and Cone themes, palette rationale, glow rendering |
| `docs/purricane.md` | Kaleidoscope theme + desktop companions. Read before building the kaleidoscope, or the companion process and its packs (v1.1: Cap'n Capy first, kittens after, D147, D153) |
| `docs/companion-art.md` | How a companion's poses become a sprite sheet. Cap'n Capy's strips are in `design/sprites/captain/smooth/`, and `tools\captain-sheet.ps1` makes his pack from them (D289); the pixel art he had before is in the folder above |
| `design/tokens.json` | Machine-readable palette. **Import this; never hardcode a hex value** |
| `.claude/skills/*/SKILL.md` | `/land` runs the gates and opens the PR; `/decide` appends a decision row. Those are the only workflow commands |
| `skins/eyewall/` | The skin that ships, and the template a person copies to make their own (D90). `tools\chrome-sheet.ps1` redraws its sheets from the manifest |
| `skins/purricane/` | The skin the Purricane theme wears (D132). `tools\purricane-sheet.ps1` redraws its sheets from the manifest |
| `crates/hp-companion/`, `skins/companions/` | Cap'n Capy (#192, D154 to D161): his own program on the public pipe, and the packs that ship with it, his, Wee Man's and Señor Bones' (`packs::SHIPPED`, D164, D176; `tools\captain-sheet.ps1` makes his (D289), and `tools\cut-sheet.ps1` then `sheet.ps1` made Wee Man's and Bones' each from one sheet). A person's own companions are imported into the app's `companions/` folder and picked beside the box (#208, D162); one painted on the template Paint a companion… writes is finished into a pack at import (`src-tauri/src/painted.rs`, D163), and a folder of frames or an Aseprite export is packed at import (`src-tauri/src/frames.rs`, D165). The library's Cap'n Capy box starts him (a debug player finds the crate's debug build); `cargo run` in the crate puts him on the running player's windows by hand. On a Mac `tests/mac_window.rs` opens his window for real, so it needs an unlocked screen (D273) |

---

## Non-negotiables

These have burned into the design. Don't quietly relax them.

- **Zero network at playback time.** No CDN fonts, no remote art fetch, no update check on launch. The one exception is the Cone theme's radar fetch, which runs on a timer, never blocks startup, and always displays data age
- **Dark only.** There is no light mode. Bright themes exist; a light *mode* does not
- **The job queue survives hard power loss.** SQLite WAL. On launch, `running` → `queued`
- **No in-process plugin loader.** The control API is the only external surface, and it runs in the other program's process
- **Never hardcode a color.** Two themes ship and skins are user-loadable
- **yt-dlp is the only extractor.** No custom site scrapers, ever

---

## Milestones

**The canonical table lives in `docs/decisions.md` (D27).** It used to be duplicated here and in two other docs; all three drifted, so there is now exactly one.

Work one at a time. Don't build ahead.

**v0.0 through v0.4b are built.** The window-engine spike returned **go** on the bond model (D45); its `bond.rs` was ported byte-identical, the spike repo has been archived, and `bond.rs` now evolves under its own tests like any other module (D66). v0.4b: chrome drawn from tokens in CSS (D72), Main owns playback and shows the spectrum on the radar ramp (D74), the 10-band EQ (D75), the playlist window, seams that glow and discharge (#9), 2x chrome (D76), the playlist's corner grip, the viz stream on its own pipe, the windowshade as a mini-player, Main as the one transport (D81), the download page and tagged Releases (D82), removal from the library (D83, D84), the captain's frames and the recipe that made them (`docs/companion-art.md`, `design/sprites/captain/`), minimise as a group (D86), the library to the tray (D87), and three bond-model rules that hand tests forced: a click is not a drag (D85), a title bar stays within reach (D88), a window never bonds over another's body (D89). The sprite renderer (#3) drew the shell chrome of all three windows from `skins/eyewall/` through `hp-skin/1` (D90, D92) and put the shade button on every title bar (#8); then Main's interior and the close button (D93, D94), the EQ's (D98), and the playlist's, with shuffle and repeat in its bar (D97, D99); and the glow became a person's to turn off (D100). That is the whole of v0.4b, tracked as its milestone on GitHub. **v0.5 is built** (2026-09-13): the `.wsz` loader, supported to a degree (D110); the headline, the skin maker, from a picture or painted by hand (D122, D129); your own EQ presets and `.eqf` import (D128); and Purricane, with its own skin and the kaleidoscope (D130, D132). **v0.6 is built** (2026-09-17), the week before the storm: the shipping ffmpeg is yt-dlp's own build, pinned, with the sidecars' licences in the zip (D133); the Cone theme, the radar loop behind the classic windows (D135); a chosen download folder (D136); the library roots watched while the app runs, letting go of a drive when it is ejected (D137); the storage budget, a meter, an optional ceiling and audio only as the way out (D138, D139); prep mode, Hurricane Party Planning, with downloads that wait out a lost connection (D140, D141); integrity checking, a fingerprint at import and a quiet pass after launch (D142); a flash drive that comes and goes, its tracks hidden while it is out and its root following it to a new letter (D143); and smart playlists, lists that fill themselves from a rule (D144). **v1.0 is built** (2026-09-27): control protocol 1 is frozen (D151), with where the windows are (D148), the library (D149) and the analyser's colours (D150) on the pipe, a reference and a Python example; along the way, a selection of tracks added to a list at once (#185), and a minimised player that stays minimised (D152). **v1.1 is built** (2026-09-28): **Cap'n Capy**, the desktop companion, his own program on the public pipe (D154 to D161). He stands on the windows, walks their ledges, break-dances on the beat, naps, jumps when jolted, can be petted and carried, is crisp at 2x, and is started and sent off by a box in the library. It was numbered v0.7 until D153. **v1.2 is built** (2026-09-29): make your own companion, picked beside the box (D162), painted on a template (D163) or packed from a folder of frames or an Aseprite export (D165); **Wee Man**, the first kitten, ships as the second pack (D164); a companion stays on top of everything, falls to the floor when another window comes in front of the one he stands on, and is minimised with his window (#210, D166); and dancing and asleep he is shown as drawn, so words and z's read the right way round (D167); **v1.2.1** keeps a companion on the floor out front when every window goes (D168). **v1.3 is built** (2026-09-29): the visuals window, opened by Main's VIS button, full screen on demand, fed from Main's analyser through the viz hub (D169), with two styles picked by hand, the **Flow** (D169) and the **Fractal** (D170). **v1.4 is built** (2026-09-29): the Cone radar at your own spot, a *Radar* / *My ZIP* toggle that centres the loop on a ZIP code from a Census Bureau table inside the app, with the alerts for that point (#161, D171). **v1.5 is built** (2026-09-30), polish: EQ AUTO, a track's own EQ kept FOR THIS TRACK (#121, D178); search that folds ø, æ and ß (#194, D172); a skin that cannot show shuffle and repeat told so at import (#132, D177); a companion that dances the whole song (#222, D175) and an imported one removed (#223); the library's design pass, settings in a window of their own and a library that reads as one (#233, D173, D174); **Señor Bones**, the third companion (D176); and checkboxes and scrollbars drawn from the tokens (D179, D180); **v1.5.1** brings Windows a window that takes its display's scale across a mixed-DPI seam and keeps it (D187 to D193), the radar crisp (D186), 32 poses a companion state (D183), a shaded Main's group that floats together (D196), playlist edits named by row (D197), a group that unshades at the foot of the screen staying on it (D198), and a shaded playlist's seams that only move the group (D199); **v1.5.2** is stability and security, what a full audit of v1.5.1 found (D203 to D229), with a newer yt-dlp and deno (D230); **v1.5.3** gives the app the media keys itself (D231), its own name in Windows' volume list (D232) and a focus ring for Tab alone (D233), and takes in the last small things of that audit (D235, D236). **v1.6 is built** (2026-12-26): **the player on Linux** (#187), Ubuntu 24.04 and newer, under XWayland (D181). The window-engine spike returned **go** on a real GNOME desktop (D182, `docs/spike-linux.md`), so the port is four rules in `wm` and `platform/`, and `bond.rs` did not change. A `.deb` beside the zip, and a release has both or is not made (D239); the companions on X11 (D241); a stack too tall for the screen fitted to its display (D242, D243); and for both systems, dropdowns drawn from the tokens (D240), companions smoothed on a scaled screen (D238) and the build's own version in the library's header (D237). **v1.6.1** keeps docked windows together: one rolled up brings up what it would leave behind (D245), and on Linux windows docked side by side are fitted to the screen at 2x (D244); **v1.6.2** draws the classic windows whole at every Windows text size (D275), and brings Windows and Linux what the Mac's port changed for them too: a file that won't open looked for before it is called missing (D259), a name box of the app's own (D271), a Mac's `._` files passed over (D265), a root never folded into another drive's (D272); and a silent video is no longer called unreadable (D270). **v1.7 is built** (2027-01-01): **the player on a Mac** (#187), Apple silicon and macOS 15 or newer. Its window-engine spike returned **go** too (D248, `docs/spike-macos.md`), and `bond.rs` still did not change: the engine counts in points there (D247), and the port is rules in `wm` and `platform/`. WebKit is given the best video the Mac can show (D263) and its sound over the loopback server (D258); the media keys go through the pages (D260); the companions have a window of their own kind (D273); and there is a menu bar (D276). The `.dmg` is signed by hand on the owner's Mac and comes out apart from the other two (D285, D286). What is left of it is to try it by hand on what nobody here has yet: a second display, and a Mac on macOS 15 and on 27 (`docs/spike-macos.md`, Left for the real Mac). **v1.7.1** is **Cap'n Capy redrawn** from painted strips, with a new dance (D289), and a companion's dance can play whole moves between beats (D288).

---

## How we work

Say what you want. The session builds it and lands it.

1. **Branch off `main`.** `<type>/<n>-<slug>` when there's an issue, `<type>/<slug>` when there isn't. Never commit to `main`; `tools/git-hooks/pre-push` refuses it anyway
2. **Build it.** Make the routine calls yourself and note them in the PR. A call worth keeping past this PR gets a row in `docs/decisions.md` (`/decide` appends it; it ships in the same PR as the code)
3. **Land it.** `/land` runs the gates, pushes, and opens the PR. The body says what changed and, when there's something to see on a screen, how to hand-test it
4. **The owner hand-tests and merges** on GitHub. Nothing merges from a session. Squash and rebase are disabled, so the merge bubble is the record of what changed together

Any session, any model. There is no planning session and no execution session; a session is disposable and the branch and PR carry everything.

**Gates:** `cargo fmt --check`, `cargo clippy --all-targets`, and `cargo test` on each crate (the app, `hp-control`, `hp-companion`), then `pnpm check`, `pnpm test` and `pnpm build`. Warnings are errors in every crate (`[lints]` in each `Cargo.toml`) and the compiler is pinned by `rust-toolchain.toml`, so the local run and CI (`.github/workflows/ci.yml`) agree by construction. A shipping exe comes from the `release-exe` workflow on demand, and beside it the Linux `.deb`, which that run installs and uses on two versions of Ubuntu (D239). The Mac's `.dmg` is signed by hand on the owner's Mac with `tools/build-dmg.sh`; the `mac-dmg` workflow packs one for trying and uses it on two versions of macOS (D285, D286).

**Issues** are the list of work that isn't happening yet. An issue body is the spec; there is no brief format to fill in first. Work that's happening now doesn't need an issue; the PR is enough.

**Hooks** in `.claude/settings.json` refuse a hardcoded colour under `src/` (a `tokens-exempt: <why>` comment on the line is the escape hatch), a `#[cfg(windows)]` outside `platform/`, and a whole-file rewrite of `decisions.md`. They load at session start; restart after changing them.

**Reviewers on request, not on schedule.** For a large or decision-heavy change, ask for the `decision-auditor` agent on the PR. For anything under `skins/`, `design/`, or the skin renderer, `skin-reviewer`. Neither is a step; a bug fix doesn't need an audit.

### Things that have burned us

- **Test the interaction the way a user performs it** for anything on screen. The v0.0 spike's scripted sweeps passed at 0 px error while the real interaction was dead, because an invisible window was eating the clicks (D43). Scripted paths and real input are not the same test. `tools/shot.ps1` screenshots a running window and `tools/input.ps1` clicks, double-clicks and drags at physical coordinates; a real double-click is how the dead bottom seams were found after every scripted check passed
- **Leave the app running from the session, on the PR branch.** A background `pnpm tauri dev` on the branch means the owner tests the build the PR describes; hot reload carries frontend edits in and a Rust change rebuilds and relaunches. Never two dev servers: the second fails on the port but still starts a second exe on top of the first, sharing the database. `tools\dev.ps1` frees the port and a stray exe first, then starts one. `.claude/launch.json` hands that script and port 1420 to the desktop app's Browser pane, which otherwise guesses 5173, the Vite default
- **Verify against the real binary before believing a flag.** `--embed-thumbnail` looked right and hard-errors on webm; the fix only surfaced by running it
- **Leave the tree on the PR branch and say so** before a hand test. There's no worktree: `src-tauri/binaries/` and `node_modules/` aren't in git, and a hand test on the wrong branch tests nothing
- **Nothing lives only in a conversation.** A decision goes in `decisions.md`, a finding in a doc or on the issue. The next session starts cold
- **Nothing personal and no session links in git.** The repo is public. Commits end with the `Co-Authored-By` line only, never a `Claude-Session:` trailer; PR and issue text carries no session URL and no generated-with footer; paths are repo-relative, never a machine path; no emails or account details anywhere
- `.sid/` is a scratch folder for screenshots. Gitignored, never referenced by code

## Conventions

- Platform-specific calls (`windows-rs`, HWND owner tricks) go behind a trait. Don't scatter `#[cfg(windows)]`
- Scripts are Windows PowerShell 5.1, run as `powershell -NoProfile -ExecutionPolicy Bypass -File`. `pwsh` is not installed on the dev machine and nothing may assume it. A script Linux needs too gets a POSIX `sh` twin beside it, kept in step (D184: `fetch-sidecars.sh`); one that only Linux needs is `sh`, or Python with nothing but its standard library (D239)
- Snap and bond math is in **physical pixels** (on a Mac **points**, D247), converted at the boundaries. Mixing logical and physical here produces bugs that only appear on a second monitor
- Parse yt-dlp with `--progress-template`. Never scrape the human-readable progress bar
- Tauri events: a `listen()` with no target receives **every** emit, including an `emitTo` aimed at another window. Any event that more than one window listens to is listened to with `{ target: { kind: "WebviewWindow", label } }`. Main once wore the playlist's seam edges because of this
- Every sensitive path (library roots, sidecar dirs) is configurable, never assumed

## Anti-scope

Written down so it doesn't get relitigated at midnight.

- In-process plugins or an add-ons folder
- `.wal` script (MAKI bytecode) execution — layout and art import only
- Library sharing, sync, or multi-device anything
- Streaming. This plays local files
- Custom extractors
- Mobile, cloud, accounts
- Fractional chrome scaling
- A light mode
