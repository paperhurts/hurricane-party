"""unseen.py HOW: docs/spike-macos.md, the player where nobody can see it.

HOW is view, covered or minimised. Over the control pipe, as any client would:
how many frames of the viz stream a second arrive, whether the next track and
then a queued video start by themselves, and whether a track paused for longer
than WebKit's ten seconds plays again. The library holds three short files, a
track, a video and a track (the workflow makes them).
"""
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

HOW = sys.argv[1]
HERE = os.path.dirname(os.path.abspath(__file__))
COVER = os.path.join(HERE, "..", "..", "tool", "cover")
CONTROL = next(
    (p for p in (
        os.path.join(tempfile.gettempdir(), f"hurricane-party-{os.geteuid()}", "hurricane-party.sock"),
        os.path.expanduser("~/Library/Caches/hurricane-party.sock"),
    ) if os.path.exists(p)), None)
if CONTROL is None:
    sys.exit("the player's socket is not there")
T0 = time.time()


def say(what):
    print(f"{time.time() - T0:6.1f} s  {what}", flush=True)


class Pipe:
    """One control connection. Events are said as they come, answers kept."""

    def __init__(self):
        self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.s.connect(CONTROL)
        self.answers, self.events, self.n = {}, [], 0
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        buf = b""
        while True:
            got = self.s.recv(65536)
            if not got:
                return
            buf += got
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                m = json.loads(line)
                if "event" in m:
                    self.events.append((time.time() - T0, m))
                    say("   " + " ".join(str(m.get(k)) for k in ("event", "kind", "title", "state") if m.get(k)))
                else:
                    self.answers[m.get("id")] = m

    def ask(self, cmd, **more):
        self.n += 1
        me = self.n
        self.s.sendall((json.dumps({"id": me, "cmd": cmd, **more}) + "\n").encode())
        for _ in range(500):
            if me in self.answers:
                a = self.answers.pop(me)
                if not a.get("ok"):
                    say(f"{cmd} refused: {a.get('error')}")
                return a.get("result") or {}
            time.sleep(0.01)
        say(f"{cmd}: no answer in 5 s")
        return {}


def frames(p, seconds):
    """Frames of a 60 Hz viz stream in so many seconds, and the loudest."""
    path = p.ask("subscribe_viz", rate_hz=60, bands=32).get("stream")
    if not path:
        return "no stream"
    v = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    v.connect(path)
    v.settimeout(0.5)
    head = struct.Struct("<4sQBBBBBB")
    end, buf, n, top = time.time() + seconds, b"", 0, 0
    while time.time() < end:
        try:
            buf += v.recv(65536)
        except TimeoutError:
            continue
        while len(buf) >= head.size:
            _, _, bands, _, _, _, peak, _ = head.unpack_from(buf)
            if len(buf) < head.size + bands:
                break
            buf = buf[head.size + bands:]
            n, top = n + 1, max(top, peak)
    v.close()
    return f"{n / seconds:.1f} frames a second of 60, loudest {top} of 255"


p = Pipe()
p.ask("hello", client="unseen", protocol_version=1)
tracks = p.ask("search", q="spike").get("tracks", [])
say(f"{HOW}: the library has " + ", ".join(f"{t['title']} ({t['kind']})" for t in tracks))
if len(tracks) != 3:
    sys.exit("wanted three")
cover = None
if HOW == "covered":
    cover = subprocess.Popen([COVER])
elif HOW == "minimised":
    subprocess.run([COVER, "min"], check=False)
time.sleep(3)
# A track first: a video opens over Main, and then nobody can see that either.
track = next(t for t in tracks if t["kind"] == "audio")
p.ask("play", media_id=track["id"])
time.sleep(2)
say("a track is on, viz: " + frames(p, 5))
# Newest first is the library's order as well as the search's.
began = time.time() - T0
p.ask("play", media_id=tracks[0]["id"])
time.sleep(2)
say("a video is on, viz: " + frames(p, 5))
time.sleep(38)
titles = [m["title"] for at, m in p.events if m["event"] == "now_playing_changed" and at > began]
say(f"played by itself: {titles}")
say(f"now: {p.ask('status')}")

p.ask("play", media_id=tracks[0]["id"])
time.sleep(3)
p.ask("pause")
say("paused; 30 s of nothing")
time.sleep(30)
p.ask("play")
time.sleep(1.5)
a = p.ask("status")
time.sleep(2)
b = p.ask("status")
moved = (b.get("pos_s") or 0) - (a.get("pos_s") or 0)
say(f"played again: {b.get('state')}, the clock moved {moved:.2f} s in 2; viz: {frames(p, 3)}")
subprocess.run(["screencapture", "-x", f"shots/unseen-{HOW}.png"], check=False)
if cover:
    cover.terminate()
