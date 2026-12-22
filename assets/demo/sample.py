#!/usr/bin/env python3
"""Fill an empty folder with a believable home: `sample.py HOME yesterday`, then `sample.py HOME today`.

Files take real disk space (about 3 GiB) but are only allocated, not written, except for the
duplicates: those are compared by content.
"""
import os
import random
import sys
import time
from pathlib import Path

HOME = Path(sys.argv[1])
MB = 1 << 20
NOW = time.time()
rng = random.Random(7)


def add(path, mb, days=None):
    """A file of roughly `mb` MiB; no two get the same size, or they'd count as duplicates."""
    file = HOME / path
    file.parent.mkdir(parents=True, exist_ok=True)
    size = int(mb * MB * rng.uniform(0.97, 1.03)) + rng.randrange(4096)
    with open(file, "xb") as f:
        os.posix_fallocate(f.fileno(), 0, size)
    stamp(file, days)


def add_copies(mb, *paths):
    """The same random contents under each path, the first being the oldest."""
    data = os.urandom(int(mb * MB))
    for days, path in zip(range(90, 0, -20), paths):
        file = HOME / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(data)
        stamp(file, days)


def stamp(file, days):
    when = NOW - 86400 * (rng.uniform(20, 400) if days is None else days)
    os.utime(file, (when, when))


def series(folder, name, count, low, high, start=1, days=None):
    for i in range(start, start + count):
        add(f"{folder}/{name.format(i)}", rng.uniform(low, high), days)


def word():
    return "".join(rng.choice(["ba", "co", "di", "fa", "lo", "mi", "ne", "po", "ra", "su", "ti", "ve"]) for _ in range(3))


def yesterday():
    add("Videos/Iceland/drone-glacier.mp4", 172)
    add("Videos/Iceland/northern-lights.mp4", 98)
    add("Videos/Iceland/black-beach.mp4", 74)
    add("Videos/Iceland/geysir-slowmo.mov", 46)
    add("Videos/Family/birthday-2025.mp4", 74)
    add("Videos/Family/first-steps.mp4", 58)
    add("Videos/Family/garden-party.mp4", 33)
    add("Videos/Screencasts/old-talk-raw.mkv", 84)
    add("Videos/Screencasts/conference-talk.mkv", 41)
    add("Videos/Archive/wedding-2019.mp4", 38)

    add("Games/Starfall/data/world.pak", 154)
    add("Games/Starfall/data/textures.pak", 108)
    add("Games/Starfall/data/audio.bank", 52)
    add("Games/Starfall/starfall.exe", 27)
    series("Games/Starfall/saves", "slot-{}.sav", 5, 0.5, 0.9)
    add("Games/Tiny Farm/farm.pak", 43)
    add("Games/Tiny Farm/music.bank", 18)
    add("Games/Tiny Farm/tinyfarm.exe", 9)

    for year, trips in {2024: ["Lisbon", "Hiking"], 2025: ["Iceland", "Birthday", "Autumn"], 2026: ["Kyoto", "Garden"]}.items():
        for trip in trips:
            start = rng.randrange(1000, 7000)
            series(f"Pictures/{year}/{trip}", "DSC_{:04}.dng", rng.randrange(2, 5), 11, 19, start)
            series(f"Pictures/{year}/{trip}", "DSC_{:04}.jpg", rng.randrange(6, 14), 1.5, 5, start)
    series("Pictures/Phone backup", "IMG_{:04}.heic", 14, 1, 3, 2210)

    # Duplicates, and one near miss: two photos of the same size.
    add_copies(47.6, "Videos/Iceland/waterfall.mp4", "Downloads/waterfall (1).mp4")
    add_copies(22.3, "Pictures/2025/Iceland/DSC_4410.dng", "Pictures/Phone backup/DSC_4410.dng")
    add_copies(22.3, "Pictures/2025/Iceland/DSC_4411.dng")
    add_copies(6.4, "Pictures/2025/Iceland/panorama.jpg", "Pictures/Phone backup/panorama.jpg", "Pictures/wallpaper.jpg")
    add_copies(9.1, "Documents/thesis/thesis-final.pdf", "Downloads/thesis-final (2).pdf")
    add_copies(7.7, "Music/Night Drive/01 Intro.flac", "Downloads/01 Intro.flac")
    add_copies(4.2, "Books/field-guide-to-birds.epub", "Downloads/field-guide-to-birds.epub")
    add_copies(2.8, "Pictures/2026/Kyoto/DSC_7120.jpg", "Pictures/Phone backup/DSC_7120.jpg")

    # A web project and a Rust one, each with its own kind of build output.
    web = "Projects/weather-app"
    for package in ["react", "react-dom", "typescript", "vite", "esbuild", "d3", "leaflet", "date-fns", "three"] + [word() for _ in range(150)]:
        for i in range(rng.randrange(8, 24)):
            add(f"{web}/node_modules/{package}/dist/{word()}-{i}.js", rng.uniform(0.002, 0.02))
    add(f"{web}/node_modules/typescript/lib/typescript.js", 9)
    add(f"{web}/node_modules/esbuild/bin/esbuild", 10)
    add(f"{web}/node_modules/three/build/three.module.js", 6)
    add(f"{web}/public/tiles.png", 7)
    series(f"{web}/src", "view-{}.tsx", 24, 0.004, 0.02)
    add(f"{web}/.git/objects/pack/pack-4be1.pack", 22)

    ray = "Projects/raytracer"
    series(f"{ray}/src", "scene_{}.rs", 18, 0.004, 0.03, days=2)
    add(f"{ray}/assets/bunny.obj", 14)
    add(f"{ray}/.git/objects/pack/pack-90ac.pack", 9)
    rust(ray, "debug", 1.0, 3)

    add("Projects/notes-server/bin/notes-server", 13)
    add("Projects/notes-server/data/notes.sqlite", 17, 1.5)

    add("Downloads/video-editor-19.2.zip", 58, 34)
    add("Downloads/fonts-collection.zip", 29, 90)
    add("Downloads/lecture-slides.pdf", 12, 12)
    add("Downloads/invoice-1042.pdf", 0.4, 6)

    for album, tracks in {"Night Drive": 9, "Harbour Songs": 7}.items():
        series(f"Music/{album}", "{:02} Track.flac", tracks, 6, 10, 2)
    add("Documents/thesis/figures.psd", 26)
    add("Documents/taxes-2025.pdf", 3)
    series("Books", "volume-{}.epub", 8, 1, 5)
    series("Podcasts", "episode-{}.mp3", 9, 4, 9, 211)
    add("Backups/phone-2026-09.tar.gz", 88)
    add("Design/poster.kra", 31)
    add("Design/logo.svg", 0.1)
    add(".config/editor/extensions.db", 6)

    series(".cache/browser", "f_{:06x}", 60, 0.2, 1.4, 5000, days=2)
    series(".cache/thumbnails", "{:08x}.png", 150, 0.02, 0.09, 90000)
    add(".cache/pip/torch-2.9.whl", 21)


def rust(project, profile, scale, days):
    crates = ["image", "rayon", "glam", "wgpu", "serde", "clap", "naga", "winit"]
    for crate in crates:
        add(f"{project}/target/{profile}/deps/lib{crate}-{rng.randrange(16**8):08x}.rlib", scale * rng.uniform(2, 9), days)
        add(f"{project}/target/{profile}/deps/lib{crate}-{rng.randrange(16**8):08x}.rmeta", scale * rng.uniform(0.6, 2), days)
    add(f"{project}/target/{profile}/raytracer", scale * 16, days)


def today():
    ray = "Projects/raytracer"
    rust(ray, "release", 2.4, 0.1)
    for i in range(1, 5):
        add(f"{ray}/target/debug/incremental/raytracer-{i}/dep-graph.bin", rng.uniform(14, 34), 0.12)
    add("Downloads/linux-26.04.iso", 196, 0.2)
    series("Pictures/Phone backup", "IMG_{:04}.heic", 16, 1, 3, 2230, 0.3)
    add("Podcasts/episode-220.mp3", 11, 0.4)
    add("Games/Starfall/saves/slot-6.sav", 2.4, 0.5)
    os.truncate(HOME / "Projects/notes-server/data/notes.sqlite", 9 * MB)
    series(".cache/browser", "f_{:06x}", 25, 0.3, 1.6, 6000, days=0.1)
    (HOME / "Videos/Screencasts/old-talk-raw.mkv").unlink()


{"yesterday": yesterday, "today": today}[sys.argv[2]]()

# Folders are as recent as the newest thing in them.
for folder, _, _ in os.walk(HOME, topdown=False):
    inside = [e.stat().st_mtime for e in os.scandir(folder)]
    if inside:
        os.utime(folder, (max(inside),) * 2)
