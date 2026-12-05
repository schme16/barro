# Lathe: draw the side of a vase in the front view and watch it spin into a surface, move a point, make it clay and look at it alone.
# Positions are for 1600 x 1000:  BIN=target/release/barro BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/lathe.sh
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
key j
pause 0.5
shot lathe_0_tool
# The side of a vase, from the bottom (on the axis) up to an open mouth.
click 800 740
click 900 735
click 960 640
click 900 520
click 870 430
click 940 340
click 925 300
pause 1.5
shot lathe_1_vase
# Pull the belly out.
drag 960 640 1040 640 20
pause 1.5
shot lathe_2_belly
# Make it clay, hide the sphere (the eye in the Objects panel) and look at the vase alone, then in wireframe: even triangles to the pole.
click 1297 465
pause 3
click 1307 841
pause 1
shot lathe_3_made
key w
pause 1
shot lathe_4_wire
