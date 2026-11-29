#!/bin/bash
# Screenshots and videos of Barro on a hidden X display, never on the desktop someone is using.
#
#   scripts/capture.sh <steps.sh> [barro args...]
#
# Starts Xvfb (1600x1000, or SIZE=WxH), runs the debug build on it, waits 2 s (or SETTLE seconds: 0 to
# catch what happens as it opens), then sources <steps.sh> with these helpers:
#   move X Y        put the pointer at window coordinates (the window sits at 0,0)
#   click X Y       move there and click (left button)
#   drag X1 Y1 X2 Y2 [steps]   press, move in steps, release
#   key KEYS        xdotool key syntax, e.g. key ctrl+o
#   pause SECONDS   let frames settle
#   shot NAME       PNG of the whole screen -> $OUT/NAME.png
#   record NAME     start an MP4 of the screen -> $OUT/NAME.mp4
#   stop_record     finish it
#
# Vulkan draws on the real card under Xvfb (only presenting goes through X), so this is the
# GPU path, not llvmpipe: the log line "GPU: ..." in $OUT/barro.log says which adapter ran.
# Output goes to $OUT (default target/captures). BIN=target/release/barro captures the release
# build, for anything that has to keep up with the pointer.
set -euo pipefail

SIZE=${SIZE:-1600x1000}
if [ -z "${BARRO_IN_XVFB:-}" ]; then
    export BARRO_IN_XVFB=1 SIZE
    exec xvfb-run -a -s "-screen 0 ${SIZE}x24" "$0" "$@"
fi

STEPS=$(realpath "$1"); shift
cd "$(dirname "$0")/.."
OUT=${OUT:-target/captures}
mkdir -p "$OUT"

# A fresh preferences folder unless one is given, so first-run tips show as they would for
# someone new, and the captures never touch the real one.
export BARRO_CONFIG_DIR=${BARRO_CONFIG_DIR:-$(mktemp -d)}
# Navigation: Barro's own unless one is given, so the first-run choice of how to move about (which asks once, along the foot
# of the view) doesn't sit over a capture. BARRO_NAV= (empty) leaves it unset, to capture that choice.
export BARRO_NAV=${BARRO_NAV-barro}
# Likewise recovery copies, so a capture never leaves "unsaved work" on the real welcome card.
export BARRO_RECOVERY_DIR=${BARRO_RECOVERY_DIR:-$(mktemp -d)}

# Whether the screen is all black, as it is before the first frame lands, and as it stays when
# the card's frames never reach Xvfb (seen with NVIDIA now and then: it then works again later).
black() { [ "$(import -window root -colorspace gray -format '%[fx:maxima]' info: 2>/dev/null)" = 0 ]; }

APP=""
REC=""
cleanup() {
    [ -n "$REC" ] && kill -INT "$REC" 2>/dev/null && wait "$REC" 2>/dev/null || true
    [ -n "$APP" ] && kill "$APP" 2>/dev/null || true
}
trap cleanup EXIT

# Start Barro, wait for its window and its first drawn frame. Twice at most: a window that stays
# black is restarted once, and a second black one stops here rather than saving black shots.
for attempt in 1 2; do
    WGPU_BACKEND=vulkan "${BIN:-./target/debug/barro}" "$@" > "$OUT/barro.log" 2>&1 &
    APP=$!
    WIN=""
    for _ in $(seq 1 80); do
        WIN=$(xdotool search --name 'Barro$' 2>/dev/null | head -1 || true)
        [ -n "$WIN" ] && break
        sleep 0.25
    done
    [ -n "$WIN" ] || { echo "Barro window never appeared; see $OUT/barro.log" >&2; exit 1; }
    xdotool windowmove "$WIN" 0 0
    xdotool windowsize "$WIN" "${SIZE%x*}" "${SIZE#*x}"
    for _ in $(seq 1 ${FIRST_FRAME_WAIT:-40}); do black || break; sleep 0.25; done
    black || break
    kill "$APP" 2>/dev/null; wait "$APP" 2>/dev/null || true; APP=""
    [ "$attempt" = 2 ] && { echo "Barro's window stayed black on $DISPLAY (frames not reaching Xvfb); see $OUT/barro.log" >&2; exit 1; }
    echo "Barro's window stayed black; starting it again" >&2
    sleep 1
done
sleep ${SETTLE:-2}

move() { xdotool mousemove "$1" "$2"; sleep 0.15; }
click() { move "$1" "$2"; xdotool mousedown 1; sleep 0.05; xdotool mouseup 1; sleep 0.4; }
drag() {
    local n=${5:-20}
    move "$1" "$2"; xdotool mousedown 1
    for i in $(seq 1 "$n"); do
        xdotool mousemove $(( $1 + ($3 - $1) * i / n )) $(( $2 + ($4 - $2) * i / n )); sleep 0.02
    done
    xdotool mouseup 1; sleep 0.3
}
# No window manager runs under Xvfb, so give the window keyboard focus first.
key() { xdotool windowfocus --sync "$WIN" 2>/dev/null || true; xdotool key "$@"; sleep 0.3; }
pause() { sleep "$1"; }
shot() {
    import -window root "$OUT/$1.png"
    if black; then echo "warning: $1 is all black" >&2; fi
    echo "$OUT/$1.png"
}
record() {
    ffmpeg -loglevel error -y -f x11grab -framerate 30 -video_size "$SIZE" -i "$DISPLAY" \
        -c:v libx264 -pix_fmt yuv420p -crf 22 -movflags +faststart "$OUT/$1.mp4" &
    REC=$!; sleep 0.5
}
stop_record() { kill -INT "$REC"; wait "$REC" 2>/dev/null || true; REC=""; }

# shellcheck source=/dev/null
source "$STEPS"
grep -m1 "GPU:" "$OUT/barro.log" || true
