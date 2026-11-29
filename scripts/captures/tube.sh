# Tube: draw a curve on the sphere and in the air, give points their own radius, change the profile, make it clay.
# Positions are for 1600 x 1000:  BIN=target/release/barro BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/tube.sh
# path X Y X Y ...: press at the first point, glide through the others in small steps, let go.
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
pause 0.5
key u
pause 0.5
# A stroke across the face of the sphere, bending as it goes: it follows the clay.
path 650 430 720 400 800 430 880 520 950 560 1000 640
pause 1.5
shot tube_1_on_clay
# Pick the middle point and make it thicker, by the Radius slider with it picked.
click 800 430
pause 0.5
click 1390 283
pause 1.5
shot tube_2_thick_middle
# Drag that point off the clay and watch the tube follow.
drag 800 430 800 300 20
pause 1.5
shot tube_3_dragged
