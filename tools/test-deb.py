#!/usr/bin/env python3
"""test-deb.py - does the installed .deb work? (D239)

Starts the player the way its app grid entry does, on a screen, a sound
server and a home folder of its own, so it shows nothing, plays nothing aloud
and touches no real library. Then, from outside:

  - it is the packaged player, an X11 program, with its windows up, and it
    answers on its control socket (docs/control-api.md);
  - its three sidecars are the pinned ones, and run;
  - it has every companion that ships, and starts the one that is switched on;
  - it downloads four files from a server in here, which takes its yt-dlp and
    its ffmpeg, and plays each: an MP3, and videos in H.264, VP9 and AV1,
    which are what a download can be. Each is heard at the sound server, and
    each video is one colour, looked for on the screen: with no decoder for
    the picture, WebKit plays the sound of a video and says nothing.

The release-exe workflow runs it on a clean Ubuntu that has the package, and
xvfb, x11-utils, pulseaudio and python3 for this script. Where the
package is only unpacked (dpkg-deb -x), say where:

    python3 tools/test-deb.py [--root DIR] [--shots DIR] [--no-sound]

Standard library only. Exits 1 at the first thing that is wrong.
"""
import argparse
import array
import contextlib
import ctypes
import functools
import hashlib
import http.server
import json
import os
import pathlib
import re
import shlex
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time

REPO = pathlib.Path(__file__).resolve().parent.parent
SCREEN = "1600x1000"
SIDECARS = ("yt-dlp", "ffmpeg", "deno")
COMPANIONS = ["captain", "senor-bones", "wee-man"]  # packs.rs SHIPPED
# What each file is: the colour of its picture, when it is a video, and how
# ffmpeg encodes it.
CLIPS = {
    "song.wav": (None, []),
    "h264.mp4": ("c02020", ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"]),
    "vp9.mp4": ("20c020", ["-c:v", "libvpx-vp9", "-cpu-used", "8", "-c:a", "libopus"]),
    "av1.mp4": ("2020c0", ["-c:v", "libsvtav1", "-preset", "12", "-c:a", "libopus"]),
}


def ok(what):
    print(f"  ok  {what}", flush=True)


def check(true, what):
    if not true:
        raise SystemExit(f"FAILED: {what}")
    ok(what)


def until(what, seconds, look):
    """Ask `look` until it answers with something, and say so, or give up."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = look()
        if got:
            ok(what)
            return got
        time.sleep(0.2)
    raise SystemExit(f"FAILED: {what}: not within {seconds} s")


def said(*cmd, **more):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=60, **more)


class Player:
    """The installed player, running, and a connection to its control socket."""

    def __init__(self, command, env, log):
        self.log = open(log, "a")
        self.proc = subprocess.Popen(command, env=env, stdout=self.log, stderr=self.log)
        self.path = os.path.join(env["XDG_RUNTIME_DIR"], "hurricane-party.sock")
        self.pipe = until("its control socket is there", 30, self.connect)
        self.id = 0
        self.hello = self.ask("hello", client="test-deb", protocol_version=1)

    def connect(self):
        if self.proc.poll() is not None:
            raise SystemExit(f"FAILED: the player ended by itself, code {self.proc.returncode}")
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            s.connect(self.path)
        except OSError:
            s.close()
            return None
        s.settimeout(20)
        return s.makefile("rwb", buffering=0)

    def ask(self, cmd, **more):
        """One request and its result; the events in between are not ours."""
        self.id += 1
        self.pipe.write((json.dumps({"id": self.id, "cmd": cmd, **more}) + "\n").encode())
        while True:
            line = self.pipe.readline()
            if not line:
                raise SystemExit(f"FAILED: the player closed its socket at {cmd!r}")
            reply = json.loads(line)
            if reply.get("id") == self.id:
                if not reply["ok"]:
                    raise SystemExit(f"FAILED: {cmd!r} refused: {reply['error']}")
                return reply["result"]

    def stop(self):
        with contextlib.suppress(OSError):
            self.pipe.close()
        self.proc.terminate()
        self.proc.wait(20)
        self.log.close()


def loudest(player):
    """The loudest peak in two seconds of the analyser's frames, 0 to 255."""
    stream = player.ask("subscribe_viz", bands=8, rate_hz=30, include=["level"])["stream"]
    header = struct.Struct("<4sQBBBBBB")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(10)
        s.connect(stream)
        frames = s.makefile("rb")
        return max(header.unpack(frames.read(header.size))[6] for _ in range(60))


def on_screen(ffmpeg, env, colour):
    """Is a tenth of the screen this colour, or near enough?"""
    grab = subprocess.run([ffmpeg, "-v", "error", "-f", "x11grab", "-video_size", SCREEN,
                           "-i", env["DISPLAY"], "-frames:v", "1", "-vf", "scale=160:100:flags=neighbor",
                           "-pix_fmt", "rgb24", "-f", "rawvideo", "-"],
                          capture_output=True, timeout=30).stdout
    want = bytes.fromhex(colour)
    near = sum(all(abs(a - b) < 48 for a, b in zip(grab[i:i + 3], want))
               for i in range(0, len(grab), 3))
    return near >= 1600


def heard(env):
    """The loudest sample in a second of what the sound server plays."""
    ear = subprocess.run("timeout 10 parec --device=@DEFAULT_MONITOR@ --format=s16le --channels=1"
                         " --rate=8000 --latency-msec=50 | head -c 16000",
                         shell=True, env=env, capture_output=True).stdout
    return max(map(abs, array.array("h", ear)), default=0)


def plays(player, media, colour, ffmpeg, env, sound):
    """Play one track of the library: its clock moves, and it is seen and heard."""
    ident, kind, name = media
    player.ask("play", media_id=ident)

    def moving():
        now = player.ask("status")
        return (now["state"] == "playing" and now["kind"] == kind
                and now.get("media_id") == ident and now["pos_s"] >= 2)

    until(f"{name} plays ({kind})", 30, moving)
    if colour:
        until("its picture is on the screen", 5, lambda: on_screen(ffmpeg, env, colour))
    else:
        check(loudest(player) > 0, "the analyser hears it")
    if sound:
        until("its sound reaches the sound server", 5, lambda: heard(env) > 200)


def shot(ffmpeg, env, folder, name):
    if folder:
        out = str(folder / f"{name}.png")
        said(ffmpeg, "-y", "-v", "error", "-f", "x11grab", "-video_size", SCREEN,
             "-i", env["DISPLAY"], "-frames:v", "1", out)


def sidecars(home):
    pins = (REPO / "tools/fetch-sidecars.sh").read_text()
    for name in SIDECARS:
        pin = re.search(rf"^{name.replace('-', '').upper()}_SHA=(\w+)", pins, re.M).group(1)
        with open(home / name, "rb") as f:
            check(hashlib.file_digest(f, "sha256").hexdigest() == pin, f"{name} is the pinned one")
        flag = "-version" if name == "ffmpeg" else "--version"
        run = said(home / name, flag)
        check(run.returncode == 0, f"{name} runs: {run.stdout.splitlines()[:1] or run.stderr}")
    run = said(home / "yt-dlp", "--ignore-config", "-v", "--js-runtimes", f"deno:{home / 'deno'}")
    check("JS runtimes: deno" in run.stderr, "yt-dlp takes that deno for its scripts")
    check(any((home / "licenses").iterdir()), "their licences are beside them")


def companions(home):
    have = sorted(p.name for p in (home / "companions").iterdir())
    check(have == COMPANIONS, f"the companions that ship are there: {', '.join(have)}")
    for name in have:
        run = said(home / "hp-companion", "--check", "--pack", home / "companions" / name)
        check(run.stdout.startswith("ok: "), f"hp-companion reads {name}: {run.stdout.strip()}")


def children(pid):
    """The programs a process started, by what file each one is."""
    found = []
    for p in pathlib.Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if (p / "stat").read_text().rsplit(")", 1)[1].split()[1] == str(pid):
                found.append(os.readlink(p / "exe"))
    return found


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--root", type=pathlib.Path, default=pathlib.Path("/"))
    a.add_argument("--shots", type=pathlib.Path)
    a.add_argument("--no-sound", action="store_true")
    a = a.parse_args()
    home = a.root / "usr/lib/hurricane-party"
    entry = (a.root / "usr/share/applications/hurricane-party.desktop").read_text()
    entry = dict(line.split("=", 1) for line in entry.splitlines() if "=" in line)
    ffmpeg = home / "ffmpeg"
    if a.shots:
        a.shots.mkdir(parents=True, exist_ok=True)

    print("what is in the package")
    sidecars(home)
    companions(home)

    with contextlib.ExitStack() as later:
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="hp-test-"))
        later.callback(shutil.rmtree, tmp, ignore_errors=True)
        (tmp / "run").mkdir(mode=0o700)
        (tmp / "clips").mkdir()

        screen = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", f"{SCREEN}x24",
                                   "-nolisten", "tcp"], stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True)
        later.callback(screen.wait)
        later.callback(screen.terminate)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("XDG_", "GDK_")) and k != "WAYLAND_DISPLAY"}
        env |= {"HOME": str(tmp), "XDG_RUNTIME_DIR": str(tmp / "run"),
                "DISPLAY": f":{screen.stdout.readline().strip()}",
                "PULSE_SERVER": f"unix:{tmp}/pulse", "NO_AT_BRIDGE": "1"}
        if not a.no_sound:
            speakers = subprocess.Popen(
                ["pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1", "--use-pid-file=no",
                 "-L", "module-null-sink", "-L",
                 f"module-native-protocol-unix auth-anonymous=1 socket={tmp}/pulse"],
                env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            later.callback(speakers.wait)
            later.callback(speakers.terminate)
            until("a sound server to play to", 10, (tmp / "pulse").exists)

        # A package that is only unpacked has no /usr/bin on the path, and its
        # script names the folder it would be installed in.
        if a.root == pathlib.Path("/"):
            command = shlex.split(entry["Exec"])
        else:
            command = [str(home / "hurricane-party")]
            env["GDK_BACKEND"] = "x11"

        log = tmp / "player.log"
        try:
            run(a, home, entry, ffmpeg, command, env, log, tmp, later)
        except BaseException:
            print("---- what the player said\n" + (log.read_text() if log.exists() else ""))
            raise
    print("all of it works")


def run(a, home, entry, ffmpeg, command, env, log, tmp, later):
    print("the first start")
    player = Player(command, env, log)
    stopping = contextlib.ExitStack()
    later.push(stopping)
    stopping.callback(player.stop)
    version = json.loads((REPO / "package.json").read_text())["version"]
    check(player.hello["app_version"] == version, f"hello: it is {version}")
    exe = os.readlink(f"/proc/{player.proc.pid}/exe")
    check(exe == str((home / "hurricane-party").resolve()), f"it runs from {exe}")
    environ = pathlib.Path(f"/proc/{player.proc.pid}/environ").read_bytes().split(b"\0")
    check(b"GDK_BACKEND=x11" in environ, "as an X11 program")

    def shown():
        up = {w["id"] for w in player.ask("layout")["windows"] if w["visible"]}
        return up >= {"library", "main", "eq", "playlist"}

    until("its four windows are up", 20, shown)
    # Neither is asked for before a person closes the library or opens a folder.
    check(ctypes.CDLL("libayatana-appindicator3.so.1"), "the library its tray icon needs is there")
    check(shutil.which("xdg-open"), "so is xdg-open")
    until("status: nothing is playing", 20,
          lambda: player.ask("status")["state"] in ("stopped", "paused"))
    tree = said("xwininfo", "-root", "-tree", env=env).stdout
    check(f'("{entry["StartupWMClass"]}" ' in tree, "the dock can match them to the app grid entry")
    time.sleep(2)  # for the pages to draw
    shot(ffmpeg, env, a.shots, "1-first-start")
    stopping.close()

    print("downloads, by its own yt-dlp and ffmpeg")
    makers = []
    for name, (colour, how) in CLIPS.items():
        inputs = ["-f", "lavfi", "-i", "sine=frequency=440:duration=15"]
        if colour:
            inputs += ["-f", "lavfi", "-i", f"color=0x{colour}:size=320x180:rate=24:duration=15"]
        makers.append(subprocess.Popen([ffmpeg, "-v", "error", *inputs, *how, tmp / "clips" / name],
                                       env=env | {"SVT_LOG": "1"}))
    check(all(m.wait(60) == 0 for m in makers), "made the clips to download")
    quiet = type("Quiet", (http.server.SimpleHTTPRequestHandler,), {"log_message": lambda *_: None})
    site = http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), functools.partial(quiet, directory=str(tmp / "clips")))
    threading.Thread(target=site.serve_forever, daemon=True).start()
    later.callback(site.shutdown)

    # Queued in the database, where a queue that a quit cut short would be
    # (D10): there is no way to paste a link from outside.
    data = tmp / ".local/share/dev.paperhurts.hurricane-party/hurricane-party.db"
    now = int(time.time())
    with contextlib.closing(sqlite3.connect(data)) as db, db:
        for name, (colour, _) in CLIPS.items():
            db.execute("INSERT INTO jobs (url, want_video, want_audio, status, created_at, updated_at)"
                       " VALUES (?, ?, ?, 'queued', ?, ?)",
                       (f"http://127.0.0.1:{site.server_port}/{name}", bool(colour), not colour,
                        now, now))
        db.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('companion.on', '1')")

    player = Player(command, env, log)
    later.callback(player.stop)
    companion = str((home / "hp-companion").resolve())
    until("it starts the companion", 10, lambda: companion in children(player.proc.pid))

    def landed():
        with contextlib.closing(sqlite3.connect(f"file:{data}?mode=ro", uri=True)) as db:
            jobs = db.execute("SELECT url, status, error FROM jobs").fetchall()
            for url, status, error in jobs:
                if status == "failed":
                    raise SystemExit(f"FAILED: {url}: {error}")
            if all(status == "done" for _, status, _ in jobs):
                return db.execute("SELECT id, kind, relpath FROM media ORDER BY id").fetchall()
        return None

    library = until("the downloads are done", 60, landed)
    names = sorted(pathlib.Path(path).suffix for _, _, path in library)
    check(names == [".mp3", ".mp4", ".mp4", ".mp4"], f"in the library: {[p for _, _, p in library]}")

    print("playing")
    colours = {pathlib.Path(name).stem: colour for name, (colour, _) in CLIPS.items()}
    for media in library:
        clip = pathlib.Path(media[2]).name.split(" ")[0]
        plays(player, media, colours[clip], ffmpeg, env, not a.no_sound)
        shot(ffmpeg, env, a.shots, f"2-{clip}")


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    main()
