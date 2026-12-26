#!/usr/bin/env python3
"""Prüft eine Aufnahme des 440-Hz-Testtons aus `airmic sim`: Frequenz, Knacken, Lücken.
Mit --silent als zweitem Argument: Die Aufnahme muss aus reiner Stille bestehen."""
import struct, sys, wave

w = wave.open(sys.argv[1])
rate, channels = w.getframerate(), w.getnchannels()
data = struct.unpack(f"<{w.getnframes() * channels}h", w.readframes(w.getnframes()))[::channels]
if sys.argv[2:] == ["--silent"]:
    print(f"{len(data) / rate:.1f} s, Spitze {max(map(abs, data), default=0)}")
    sys.exit(len(data) < rate or any(data))
start = next((i for i, x in enumerate(data) if abs(x) > 8000), None)
if start is None:
    sys.exit("FEHLER: kein Ton in der Aufnahme")
part = data[start + rate * 2 : start + rate * 7]
pairs = list(zip(part, part[1:]))
hz = sum(a < 0 <= b for a, b in pairs) / (len(part) / rate)
jump = max(abs(b - a) for a, b in pairs)
quiet = max(len(run) for run in "".join("x" if abs(x) < 200 else " " for x in part).split(" "))
print(f"{len(part) / rate:.1f} s geprüft: {hz:.1f} Hz, Spitze {max(map(abs, part))}, "
      f"größter Sprung {jump} (reiner Ton: 921), längste Stille {quiet / rate * 1000:.1f} ms")
if len(part) < rate * 4 or abs(hz - 440) > 2 or jump > 2500 or quiet > rate / 200:
    sys.exit("FEHLER: Aufnahme ist nicht sauber")
