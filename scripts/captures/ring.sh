# The brush ring on the clay: raises a few lumps with Draw (so the surface curves and bumps), then rests the
# pointer on a lump with each mode in turn (build, Alt to dig, Shift to smooth, Ctrl to mask, Ctrl+Alt to
# rub the mask out) and with Clay buildup's square (key 3). BARRO_SYM=x (or x+radial6z) shows the copies;
# X=<x> where the pointer rests (off the mirror plane, to see the copies); BARRO_TOOL picks the brush it starts on; PFX names the shots (default ring). RECORD=1 also records the
# ring following the pointer over the lumps.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-ring}
# A right drag turns the view a little, so the surface isn't square on.
move 300 500; xdotool mousedown 3
for i in $(seq 1 14); do xdotool mousemove $(( 300 + i * 5 )) $(( 500 + i * 3 )); sleep 0.02; done
xdotool mouseup 3; sleep 0.3
# Lumps: short Draw strokes (a stroke each, so they stay apart).
key 1
for pass in 1 2 3; do
    for y in 400 470 540; do drag 680 $y 920 $(( y + 20 )) 30; done
    for x in 740 840; do drag $x 360 $(( x + 20 )) 600 30; done
done
# A bigger brush, so the ring is easy to read.
for i in $(seq 1 4); do key bracketright; done
pause 0.4
move 960 430; pause 0.5
shot ${PFX}_limb
move ${X:-800} 470; pause 0.5
shot ${PFX}_build
xdotool keydown alt; pause 0.3; shot ${PFX}_dig; xdotool keyup alt
xdotool keydown shift; pause 0.3; shot ${PFX}_smooth; xdotool keyup shift
xdotool keydown ctrl; pause 0.3; shot ${PFX}_mask; xdotool keydown alt; pause 0.3; shot ${PFX}_unmask; xdotool keyup alt; xdotool keyup ctrl
key 3
pause 0.3
shot ${PFX}_square
# Mid stroke, so the square has a heading.
move 700 560; xdotool mousedown 1
for i in $(seq 1 20); do xdotool mousemove $(( 700 + i * 8 )) $(( 560 - i * 4 )); sleep 0.03; done
shot ${PFX}_square_heading
for i in $(seq 1 14); do xdotool mousemove $(( 860 + i * 3 )) $(( 480 + i * 9 )); sleep 0.03; done
shot ${PFX}_square_turned
xdotool mouseup 1
if [ -n "${RECORD:-}" ]; then
    key 1
    record ${PFX}_follow
    move 640 430
    for i in $(seq 1 90); do xdotool mousemove $(( 640 + i * 4 )) $(( 430 + (i * 7) % 90 + (i / 3) )); sleep 0.04; done
    xdotool keydown alt
    for i in $(seq 1 40); do xdotool mousemove $(( 1000 - i * 5 )) $(( 520 - (i * 5) % 70 )); sleep 0.04; done
    xdotool keyup alt
    stop_record
fi
