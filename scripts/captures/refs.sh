# Reference pictures: the pinboard, a picture looked at large (zoomed and panned), a front and a side reference behind a starter figure,
# and the fade as the camera turns away from the front view (stills, then a video when VIDEO=1).
#   REFDIR=<folder holding front.png and side.png> BARRO_SHAPE=Male BARRO_REFS=front:$REFDIR/front.png,side:$REFDIR/side.png \
#     BIN=target/release/barro scripts/capture.sh scripts/captures/refs.sh
# The positions are for the 1600x1000 window: the pinboard floats at the bottom right above the Layers panel, the gizmo is at the top right.
pause 3
move 1000 880
pause 0.6
shot refs-1-pinboard
# A click on a tile looks at the picture large; the wheel zooms about the pointer and a drag pans it.
click 1361 490
pause 0.8
shot refs-2-large
move 800 500
xdotool click --repeat 5 --delay 80 4
pause 0.6
drag 800 500 700 560 10
pause 0.6
shot refs-3-large-zoomed
key Escape
pause 0.5
# Front and side: the dots on the gizmo (the Z dot is at 1519,122 in the opening view, then at 1538,113 once looking from the front).
click 1519 122
pause 1.5
shot refs-4-front
click 1568 114
pause 1.5
shot refs-5-side
# Back to the front (the Z dot is at 1508,114 when looking from the right).
click 1508 114
pause 1.5
shot refs-6-front-again
# Turning away from the front: a drag in the empty view orbits it, a few points at a time.
for k in 1 2 3 4 5 6 7 8; do
    drag 1200 700 $((1200 + 9)) 700 3
    pause 0.5
    shot refs-fade-$k
done
# The same as a video: back to the front, then one slow drag round and a slower one back.
if [ -n "${VIDEO:-}" ]; then
    click 1508 114
    pause 0.3
    click 1519 122
    pause 1.5
    record refs-fade
    pause 0.5
    drag 1100 700 1250 700 100
    pause 0.6
    drag 1250 700 1100 700 100
    pause 0.6
    stop_record
fi
