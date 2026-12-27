# tones.py OUT.wav: a minute whose pitch says which second it is: 400 Hz at the
# start and 100 Hz higher every second, so what is heard can be held against
# what the player's clock says. spike-sound.ts reads it back.
import array, math, sys, wave

RATE, SECONDS = 44100, 60
s = array.array("h")
for i in range(RATE * SECONDS):
    t = i / RATE
    s.append(int(16000 * math.sin(2 * math.pi * (400 * t + 50 * t * t))))
with wave.open(sys.argv[1], "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(RATE)
    w.writeframes(s.tobytes())
