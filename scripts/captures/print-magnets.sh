# Magnet pockets: sunk into both cut faces of a split at the same place, and into the underside of a part (a base's).
#   BARRO_PRINTDEMO=egg BARRO_PRINTCUT=y50+magnets+magnet3+pairs2+go+apart+tilt-40 BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-cut.sh
#   BARRO_PRINTDEMO=egg BARRO_PRINTCUT=y50+nokeys+magnet2+go+under BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-magnets.sh
# (the second splits the egg, then sinks magnets into the underside of the part in hand, which is the cut face; seen from below)
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-magnets}
pause ${WAIT:-3}
move 800 500
pause ${WAIT2:-14}
# The piece is the lower half, in the way of a look from below: hide it (its eye in the Objects panel).
click 1217 837
pause 1
key ctrl+KP_7
pause 1
key f
pause 2
shot "$N"
