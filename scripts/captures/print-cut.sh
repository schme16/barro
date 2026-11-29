# Cutting a print apart with pegs and sockets, and hollowing it with drain holes (see `src/app/printdemo.rs` for the models).
#   BARRO_PRINTDEMO=egg BARRO_PRINTCUT=y50+keyed+go+apart BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-cut.sh
#   BARRO_PRINTDEMO=ball BARRO_HOLLOW=2+drains+go BARRO_TOOL=cut BARRO_CUT=trim,box,open BARRO_SYM=off ONLY=hollow ... (a box drawn through half of it shows the cavity)
# BARRO_PRINTCUT: x, y or z and a percentage (where the plane is), keyed, piece (pegs on the piece), nokeys, go (split by itself after a moment), apart (the part in hand turned over beside the piece, cut faces up).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-printcut}
pause ${WAIT:-3}
move 1500 950
shot "${N}_before"
pause ${WAIT2:-7}
if [ "${ONLY:-}" = hollow ]; then
    # Half the ball taken off with a box, left open, so the cavity and the drain holes show.
    drag 330 150 800 800 12
    pause 1.5
    # The Draw brush, so a drag over empty space turns the view again.
    key 1
    pause 0.5
fi
if [ -n "${TILT:-}" ]; then
    drag 1100 300 $((1100 + ${TILT_X:-0})) $((300 + TILT)) 16
    pause 1
fi
move 1500 950
shot "$N"
