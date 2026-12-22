#!/usr/bin/env bash
# record.sh CHONKER: film demo.tape with the given binary and write ../demo.gif, ../demo.mp4, ../screenshot.png.
set -euo pipefail
CHONKER=$(realpath "$1")
DEMO_SCRIPTS=$(dirname "$(realpath "$0")")
DEMO_DIR=$(mktemp -d "${TMPDIR:-/tmp}/chonker-demo.XXXXXX")
export CHONKER DEMO_SCRIPTS DEMO_DIR

"$DEMO_SCRIPTS/prepare.sh"
cd "$DEMO_DIR"
vhs "$DEMO_SCRIPTS/demo.tape" | python3 "$DEMO_SCRIPTS/keys.py" frames keys

# VHS keeps text and cursor in separate frames. Put them together, add the keys in a band below, and fade the end into
# the start so it loops.
fps=25 fade=0.4
frames=(frames/frame-text-*.png)
offset=$(awk "BEGIN { print ${#frames[@]} / $fps - $fade }")
ffmpeg -v error -framerate $fps -i frames/frame-text-%05d.png -framerate $fps -i frames/frame-cursor-%05d.png -framerate $fps -i keys/%05d.png -filter_complex "
    [0][1]overlay=format=rgb,pad=1680:1080:(ow-iw)/2:(1000-ih)/2:color=#16161e[app];
    [app][2]overlay=0:1000:format=rgb,format=gbrp,split[film][copy];
    [copy]trim=end_frame=1,loop=$fps:1,trim=duration=$fade,setpts=N/$fps/TB,fps=${fps}[start];
    [film][start]xfade=duration=$fade:offset=$offset" -c:v libx264rgb -crf 0 -preset veryfast film.mkv

out=$DEMO_SCRIPTS/..
ffmpeg -v error -y -i film.mkv -vf scale=out_color_matrix=bt709:out_range=tv,format=yuv420p \
    -c:v libx264 -crf 16 -preset slow -tune animation -movflags +faststart \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 "$out/demo.mp4"
mkdir stills
ffmpeg -v error -i film.mkv stills/%05d.png
gifski --quiet --fps $fps --width 1680 --quality 100 --output "$out/demo.gif" stills/*.png
cp screenshot.png "$out/screenshot.png"
echo "Done. The sample files and frames (about 3 GB) are still in $DEMO_DIR"
