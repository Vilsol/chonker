#!/usr/bin/env python3
"""Draw the keys a tape presses, one picture per frame of the film: `vhs TAPE | keys.py FRAMES OUT`.

VHS prints each command right before running it, and saves each frame right after drawing it. Both are
timed by the same clock here, because frames don't come at quite the rate they are played back at.
"""
import subprocess
import sys
import time
from functools import cache
from pathlib import Path

FPS = 25
HOLD, FADE, GLOW = 1.2, 0.3, 0.35  # seconds; a repeat within HOLD adds to the count
KEYS = {"Up": "↑", "Down": "↓", "Left": "←", "Right": "→", "Space": "space", "Enter": "enter", "Escape": "esc"}


def presses():
    """(time, key) for each key press on film. Words typed at the prompt are left out."""
    filming = True
    for line in sys.stdin:
        now = time.time()
        command, _, arg = line.strip().partition(" ")
        if command in ("Hide", "Show"):
            filming = command == "Show"
        elif filming and command in KEYS:
            yield now, KEYS[command]
        elif filming and command == "Type" and len(arg) == 1:
            yield now, arg


def frame_times(folder):
    """When each frame was drawn. Some are saved late, but they are drawn at least 1/FPS apart."""
    times = [f.stat().st_mtime for f in sorted(folder.glob("frame-cursor-*.png"))]
    for i in reversed(range(len(times) - 1)):
        times[i] = min(times[i], times[i + 1] - 1 / FPS)
    for n, (a, b) in enumerate(zip(times, times[1:])):
        if b - a > 0.12:
            print(f"The film skips {b - a:.1f} s at {n / FPS:.1f} s: this machine was busy, record again", file=sys.stderr)
    return times


@cache
def picture(label, glow, opacity):
    """The band below the terminal, with a key cap in the app's colours that lights up when pressed."""
    width = max(52, 14.4 * len(label) + 36)
    cap = f'x="{840 - width / 2}" width="{width}" height="46" rx="10"'
    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="1680" height="80"><g opacity="{opacity:.2f}">
        <rect {cap} y="8" fill="#232434"/>
        <rect {cap} y="4" fill="#313248"/>
        <rect {cap} y="4" fill="#b4a0fa" opacity="{glow * 0.3:.2f}"/>
        <text x="840" y="35.5" text-anchor="middle" fill="#b4a0fa" font-weight="bold" font-size="24"
            font-family="JetBrains Mono, JetBrainsMono Nerd Font Mono">{label}</text></g></svg>"""
    return subprocess.run(["rsvg-convert"], input=svg.encode(), stdout=subprocess.PIPE, check=True).stdout


pressed = list(presses())
frames, out = Path(sys.argv[1]), Path(sys.argv[2])
out.mkdir()
label, key, count, start = "", None, 0, float("-inf")
for n, now in enumerate(frame_times(frames)):
    while pressed and pressed[0][0] <= now:
        again = pressed[0][1] == key and (n - start) / FPS < HOLD
        key, count, start = pressed.pop(0)[1], count + 1 if again else 1, n
        label = f"{key} ×{count}" if count > 1 else key
    age = (n - start) / FPS
    glow, opacity = max(0, 1 - age / GLOW), min(1, max(0, (HOLD + FADE - age) / FADE))
    (out / f"{n + 1:05}.png").write_bytes(picture(label if opacity else "", glow, opacity))
