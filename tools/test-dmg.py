#!/usr/bin/env python3
"""test-dmg.py - does the Mac download work? (D286)

Opens the .dmg, takes the app out of it as a person would, and starts that
with a home folder of its own, so it touches no real library. It does show its
windows, and it plays three short tones, very quietly. Then, from outside:

  - every program and library in it is sealed, still is once it has been used,
    and runs on the oldest macOS the app says it takes; signed by a team, the
    app and the .dmg have Apple's word with them too;
  - its three sidecars run, and deno is the pinned one with its maker's
    signature on it;
  - it has every companion that ships, and starts the one that is switched on;
  - it downloads three files from a server in here and plays each, as
    tools/test-deb.py does on Linux, whose parts this uses.

    python3 tools/test-dmg.py [FILE.dmg] [--shots DIR]

With --shots it takes pictures of the screen and looks for each video's colour
on it. macOS asks a person before a program may do that; GitHub's Macs are
asked already. The mac-dmg workflow runs it on the two systems it has.

A .dmg that came through a browser is not for this: macOS asks a person about
the app in it first, and runs it from a place of its own until they say yes.

Standard library only. Exits 1 at the first thing that is wrong.
"""
import argparse
import contextlib
import functools
import hashlib
import http.server
import importlib.util
import json
import os
import pathlib
import plistlib
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

REPO = pathlib.Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("test_deb", REPO / "tools/test-deb.py")
deb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(deb)
check, until, said = deb.check, deb.until, deb.said

DMG = REPO / "src-tauri/target/release/dmg/hurricane-party-mac.dmg"
# No AV1: a Mac without a decoder for it in its chip has none (D263).
CLIPS = {name: how for name, how in deb.CLIPS.items() if name != "av1.mp4"}


class Player(deb.Player):
    """The player, started the way a double-click starts it."""

    def __init__(self, app, home, log):
        self.exe = str(app / "Contents/MacOS/hurricane-party")
        # The second is for what asks macOS where the home folder is, as WebKit
        # does for what the pages keep: the queue of a person's own player.
        command = ["open", "-W", "-n", "--env", f"HOME={home}", "--env", f"CFFIXED_USER_HOME={home}",
                   "--stdout", str(log), "--stderr", str(log), str(app)]
        # Where its socket is (D274), by the name the Linux test looks under.
        try:
            super().__init__(command, os.environ | {"XDG_RUNTIME_DIR": str(home / "Library/Caches")}, log)
            # Said again until it is heard: Main takes no orders before its
            # page is there. Not 0, at which the analyser hears nothing either.
            until("it is turned down", 20, lambda: self.ask("volume", level=0.125)
                  and self.ask("status")["volume"] == 0.125)
        except BaseException:
            self.stop()
            raise

    def pid(self):
        return next(pid for pid, _, exe in running() if exe == self.exe)

    def stop(self):
        with contextlib.suppress(OSError, AttributeError):
            self.pipe.close()
        with contextlib.suppress(StopIteration, ProcessLookupError):
            os.kill(self.pid(), signal.SIGTERM)
        self.proc.wait(20)
        self.log.close()


def running():
    """Every process: its id, its parent's, and what program it is."""
    for line in said("ps", "-axo", "pid=,ppid=,comm=").stdout.splitlines():
        pid, parent, exe = line.split(None, 2)
        yield int(pid), int(parent), exe


def programs(app):
    """Every program and library in the app, by what it begins with."""
    for path in sorted(app.rglob("*")):
        if path.is_file() and not path.is_symlink():
            with open(path, "rb") as f:
                if f.read(4) == b"\xcf\xfa\xed\xfe":
                    yield path


def version(text):
    return tuple(map(int, text.split("."))) + (0,) * (3 - text.count(".") - 1)


def seals(app, dmg, oldest):
    whole = said("codesign", "--verify", "--deep", "--strict", app)
    check(whole.returncode == 0, f"the app is sealed whole {whole.stderr.strip()}")
    code = list(programs(app))
    broken = [p for p in code if said("codesign", "--verify", "--strict", p).returncode]
    check(not broken, f"so is each of the {len(code)} programs and libraries in it {broken or ''}")

    def newer(path):
        needs = re.search(r"minos ([\d.]+)", said("otool", "-l", path).stdout)
        return not needs or version(needs.group(1)) > version(oldest)
    check(not [p for p in code if newer(p)], f"and runs on macOS {oldest}")

    team = re.search("^TeamIdentifier=(.*)", said("codesign", "-dvv", app).stderr, re.M).group(1)
    if team == "not set":
        print("   -  for trying: nobody has signed it")
        return

    # What Apple looks for in each, deno's being its maker's.
    def lacks(path):
        seal = said("codesign", "-dvv", path).stderr
        return ("Authority=Developer ID Application" not in seal or "Timestamp=" not in seal
                or (path.name != "deno" and f"TeamIdentifier={team}\n" not in seal)
                or ("executable" in said("file", "-b", path).stdout and "(runtime)" not in seal))
    bare = [p for p in code if lacks(p)]
    check(not bare, f"each signed by one team, with the time, and under the hardened runtime {bare or ''}")
    for what, kind in ((app, ["execute"]), (dmg, ["open", "--context", "context:primary-signature"])):
        check(said("xcrun", "stapler", "validate", what).returncode == 0,
              f"{what.name} has Apple's word with it")
        judged = said("spctl", "--assess", "--verbose", "--type", *kind, what).stderr.strip()
        check("source=Notarized Developer ID" in judged, f"and macOS takes it: {judged.splitlines()[0]}")


def sidecars(app):
    beside = app / "Contents/MacOS"
    ytdlp = app / "Contents/Resources/yt-dlp_macos/yt-dlp_macos"
    for name, path, flag in (("yt-dlp", ytdlp, "--version"), ("ffmpeg", beside / "ffmpeg", "-version"),
                             ("deno", beside / "deno", "--version")):
        run = said(path, flag)
        check(run.returncode == 0, f"{name} runs: {run.stdout.splitlines()[:1] or run.stderr}")
    pins = (REPO / "tools/fetch-sidecars.sh").read_text()
    pinned = hashlib.sha256((beside / "deno").read_bytes()).hexdigest() in pins
    check(pinned, "deno is the pinned one, as it came")
    run = said(ytdlp, "--ignore-config", "-v", "--js-runtimes", f"deno:{beside / 'deno'}")
    check("JS runtimes: deno" in run.stderr, "yt-dlp takes that deno for its scripts")
    licences = {p.name for p in (app / "Contents/Resources/licenses").iterdir()}
    ours = {p.name for p in (REPO / "licenses").glob("[!.]*")} | {"LICENSE", "THIRD-PARTY.md"}
    check(licences == ours, "the licences are in it")


def companions(app, program):
    packs = app / "Contents/Resources/companions"
    have = sorted(p.name for p in packs.iterdir())
    check(have == deb.COMPANIONS, f"the companions that ship are there: {', '.join(have)}")
    for name in have:
        run = said(program, "--check", "--pack", packs / name)
        check(run.stdout.startswith("ok: "), f"hp-companion reads {name}: {run.stdout.strip()}")


def on_screen(ffmpeg, tmp, colour, keep):
    """Is a tenth of the screen this colour, or near enough?"""
    picture = tmp / "screen.png"
    said("screencapture", "-x", picture)
    shutil.copy(picture, keep)
    grab = subprocess.run([ffmpeg, "-v", "error", "-i", picture, "-vf", "scale=160:100:flags=neighbor",
                           "-pix_fmt", "rgb24", "-f", "rawvideo", "-"], capture_output=True, timeout=30).stdout
    want = bytes.fromhex(colour)
    near = sum(all(abs(a - b) < 64 for a, b in zip(grab[i:i + 3], want)) for i in range(0, len(grab), 3))
    return near >= 1600


def plays(player, media, colour, ffmpeg, tmp, shots):
    ident, kind, name = media
    player.ask("play", media_id=ident)

    def moving():
        now = player.ask("status")
        return (now["state"] == "playing" and now["kind"] == kind
                and now.get("media_id") == ident and now["pos_s"] >= 2)

    until(f"{name} plays ({kind})", 30, moving)
    if not colour:
        check(deb.loudest(player) > 0, "the analyser hears it")
    elif shots:
        keep = shots / f"2-{pathlib.Path(name).stem}.png"
        until("its picture is on the screen", 10, lambda: on_screen(ffmpeg, tmp, colour, keep))


def downloads(home, clips):
    """Queue each clip where a queue that a quit cut short would be (D10)."""
    quiet = type("Quiet", (http.server.SimpleHTTPRequestHandler,), {"log_message": lambda *_: None})
    site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(quiet, directory=str(clips)))
    # yt-dlp hangs up once it has seen what a link is, which is no error.
    site.handle_error = lambda *_: None
    threading.Thread(target=site.serve_forever, daemon=True).start()
    data = home / "Library/Application Support/dev.paperhurts.hurricane-party/hurricane-party.db"
    now = int(time.time())
    with contextlib.closing(sqlite3.connect(data)) as db, db:
        for name, (colour, _) in CLIPS.items():
            db.execute("INSERT INTO jobs (url, want_video, want_audio, status, created_at, updated_at)"
                       " VALUES (?, ?, ?, 'queued', ?, ?)",
                       (f"http://127.0.0.1:{site.server_port}/{name}", bool(colour), not colour, now, now))
        db.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('companion.on', '1')")
    return data


def landed(data):
    with contextlib.closing(sqlite3.connect(f"{data.as_uri()}?mode=ro", uri=True)) as db:
        jobs = db.execute("SELECT url, status, error FROM jobs").fetchall()
        for url, status, error in jobs:
            if status == "failed":
                raise SystemExit(f"FAILED: {url}: {error}")
        if all(status == "done" for _, status, _ in jobs):
            return db.execute("SELECT id, kind, relpath FROM media ORDER BY id").fetchall()
    return None


def use(app, home, tmp, shots, log, later):
    program = app / "Contents/Helpers/hp-companion"
    ffmpeg = app / "Contents/MacOS/ffmpeg"
    print("what is in it")
    sidecars(app)
    companions(app, program)

    print("the first start")
    player = Player(app, home, log)
    stopping = contextlib.ExitStack()
    later.push(stopping)
    stopping.callback(player.stop)
    ours = json.loads((REPO / "package.json").read_text())["version"]
    check(player.hello["app_version"] == ours, f"hello: it is {ours}")

    def shown():
        up = {w["id"] for w in player.ask("layout")["windows"] if w["visible"]}
        return up >= {"library", "main", "eq", "playlist"}

    until("its four windows are up", 20, shown)
    until("status: nothing is playing", 20,
          lambda: player.ask("status")["state"] in ("stopped", "paused"))
    if shots:
        time.sleep(3)  # for the pages to draw
        said("screencapture", "-x", shots / "1-first-start.png")
    stopping.close()

    print("downloads, by its own yt-dlp and ffmpeg")
    clips = tmp / "clips"
    clips.mkdir()
    makers = []
    for name, (colour, how) in CLIPS.items():
        inputs = ["-f", "lavfi", "-i", "sine=frequency=440:duration=15"]
        if colour:
            inputs += ["-f", "lavfi", "-i", f"color=0x{colour}:size=320x180:rate=24:duration=15"]
        makers.append(subprocess.Popen([ffmpeg, "-v", "error", *inputs, *how, clips / name]))
    check(all(m.wait(60) == 0 for m in makers), "made the clips to download")
    data = downloads(home, clips)
    player = Player(app, home, log)
    later.callback(player.stop)

    def company():
        return (player.pid(), str(program)) in {(parent, exe) for _, parent, exe in running()}

    until("it starts the companion", 20, company)
    library = until("the downloads are done", 90, lambda: landed(data))
    names = sorted(pathlib.Path(path).suffix for _, _, path in library)
    check(names == [".mp3", ".mp4", ".mp4"], f"in the library: {[p for _, _, p in library]}")

    print("playing")
    colours = {pathlib.Path(name).stem: colour for name, (colour, _) in CLIPS.items()}
    for media in library:
        plays(player, media, colours[pathlib.Path(media[2]).name.split(" ")[0]], ffmpeg, tmp, shots)
    check(company(), "the companion is still there")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("dmg", type=pathlib.Path, nargs="?", default=DMG)
    a.add_argument("--shots", type=pathlib.Path)
    a = a.parse_args()
    if a.shots:
        a.shots.mkdir(parents=True, exist_ok=True)
    if said("xattr", "-p", "com.apple.quarantine", a.dmg).returncode == 0:
        raise SystemExit(f"{a.dmg} came through a browser; open it by hand")

    with contextlib.ExitStack() as later:
        # Short: a Mac allows a socket's path 103 bytes.
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="hp-test-", dir="/private/tmp"))
        later.callback(shutil.rmtree, tmp, ignore_errors=True)
        home = tmp / "home"
        (home / "Library/Caches").mkdir(parents=True, mode=0o700)
        disk, app = tmp / "disk", tmp / "hurricane-party.app"
        opened = said("hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", disk, a.dmg)
        check(opened.returncode == 0, f"{a.dmg.name} opens {opened.stderr.strip()}")
        try:
            inside = sorted(p.name for p in disk.iterdir() if not p.name.startswith("."))
            check(inside == ["Applications", "hurricane-party.app"], f"in it: {', '.join(inside)}")
            check(os.readlink(disk / "Applications") == "/Applications", "with the way to Applications")
            subprocess.run(["ditto", disk / app.name, app], check=True)
        finally:
            # Something may have a look at a new disk just then (Spotlight).
            for force in ([], [], ["-force"]):
                if said("hdiutil", "detach", *force, disk).returncode == 0:
                    break
                time.sleep(2)
            else:
                print(f"   -  {a.dmg.name} is still open at {disk}")
        about = plistlib.loads((app / "Contents/Info.plist").read_bytes())
        seals(app, a.dmg, about["LSMinimumSystemVersion"])

        log = tmp / "player.log"
        try:
            use(app, home, tmp, a.shots, log, later)
            after = said("codesign", "--verify", "--deep", "--strict", app)
            check(after.returncode == 0, f"it is still sealed {after.stderr.strip()}")
        except BaseException:
            print("---- what the player said\n" + (log.read_text() if log.exists() else ""))
            raise
    print("all of it works")


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    main()
