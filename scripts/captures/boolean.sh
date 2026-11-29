# Booleans: the second object made and the boolean done a few frames after the window opens (see `Demo` in src/app/boolean_bench.rs).
#   BARRO_BOOL=subtract BARRO_LEVEL=6 NAME=subtract BIN=target/release/barro scripts/capture.sh scripts/captures/boolean.sh
# BARRO_BOOL is join, subtract, intersect or blend:<word>:<radius> (a fraction of the width); BARRO_BOOL_SECOND=<scale>,<x>,<y>,<z> sets the
# second (its size, then where it sits in radii); BARRO_BOOL=panel:blend:join:0.05 opens the Boolean panel with it set and shows the seam.
# WIRE=1 shoots the wireframe too (the seam is where the triangles change over from one model's to the other's).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-boolean}
pause ${WAIT:-7}
move 1500 950
shot "$N"
if [ -n "${WIRE:-}" ]; then
    key w
    pause 0.6
    shot "${N}_wire"
fi
