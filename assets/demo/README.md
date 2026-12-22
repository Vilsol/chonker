Re-record with `./record.sh ../../target/release/chonker`. It needs Linux with user namespaces, JetBrains Mono, vhs, bubblewrap, ffmpeg, gifski, librsvg and python3 (`nix shell nixpkgs#{vhs,bubblewrap,ffmpeg,gifski,librsvg,python3}`).
It films a made-up home in a sandbox, using about 3 GB in `$TMPDIR` that you can delete afterwards; it can't reach your own files or trash.
