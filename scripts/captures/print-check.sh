# The print check painted on a model with one of each trouble (see `src/app/printdemo.rs`).
#   BARRO_PRINTDEMO=check BARRO_CHECK=thin1 BIN=target/release/barro scripts/capture.sh scripts/captures/print-check.sh
# BARRO_CHECK=thin1+only=holes shows just that kind (walls, holes, nonmanifold, flipped, crossings) and steps to the first of it.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-printcheck}
pause ${WAIT:-6}
move 1500 950
shot "$N"
