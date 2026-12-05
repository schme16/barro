# Tube looks: a tube drawn on a head (give it an OBJ of one), made into clay, then a tube in the air with a radius for each point, and two
# profiles side by side. Positions are for 1600 x 1000:
#   BIN=target/release/barro BARRO_SYM=off scripts/capture.sh scripts/captures/tube-look.sh head.obj
# With RECORD=1 it records a point of a tube being dragged about instead.
path() {
    local px=$1 py=$2 x y n i
    shift 2
    move "$px" "$py"; xdotool mousedown 1
    while [ $# -ge 2 ]; do
        x=$1; y=$2; shift 2; n=12
        for i in $(seq 1 $n); do xdotool mousemove $(( px + (x - px) * i / n )) $(( py + (y - py) * i / n )); sleep 0.02; done
        px=$x; py=$y
    done
    xdotool mouseup 1; sleep 0.4
}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
key KP_1
pause 1.5
shot look_0_head
key u
pause 0.5
# Lift: the tube sits on top of the skin, not half in it. Radius a little thicker.
click 1380 391
click 1366 283
# A curve across the forehead and down the side of the face, drawn on the head.
path 700 390 760 350 810 338 870 345 930 385 960 450 960 540
pause 1.5
shot look_1_head_preview
# Make it clay: a tube of its own on the head.
click 1290 573
pause 3
shot look_2_head_made
# A tube in the air to the left of the head, a radius for each point.
key u
pause 0.5
click 330 250
click 400 400
click 320 560
click 420 700
click 560 760
pause 1
# More detail, then pick each point and set its radius with the slider: thin, thick, medium, thick, thin.
click 1358 355
click 330 250
click 1350 283
click 400 400
click 1376 283
click 320 560
click 1362 283
click 420 700
click 1372 283
click 560 760
click 1346 283
pause 2
shot look_3_air_preview
click 1290 573
pause 3
shot look_4_air_made
