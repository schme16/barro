# The fit coupon: a plate of holes and a plate of pegs at 0.05 mm clearance steps, labelled, made as a new object beside the model.
#   BARRO_PRINTDEMO=egg BARRO_PRINTCUT=y50+hex+size5+depth4+coupon BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-coupon.sh
# (BARRO_PRINTCUT also takes dovetail, puzzle and the other shapes; the coupon is of whichever is set.)
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-coupon}
pause ${WAIT:-3}
move 800 500
pause ${WAIT2:-8}
# The coupon is the object in hand once it lands: look straight at it, and frame it.
key KP_1
pause 1
key f
pause 2
shot "$N"
# Closer on the left end, where the pegs and their labels are.
xdotool mousemove 560 455 click --repeat 3 --delay 150 4
pause 2
shot "${N}_close"
