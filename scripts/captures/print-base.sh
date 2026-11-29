# A base under a figure: round, oval, square or hex, with a bevel and a label, the figure sunk into it or standing on a peg.
#   BARRO_FIGURE=male BARRO_FIGURE_MM=32 BARRO_PRINTBASE=round40+sunk+label=ORC_7+go BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-base.sh
# BARRO_PRINTBASE: round/oval/square/hex then a size in millimetres, sunk or peg, pegd<mm> and pegl<mm>, sink<mm>, thick<mm>, label=<text> (underscore for a space), nolabel, raised, under (label underneath), magnet, go.
# The view is turned to look at the base from a little above, nearer: TILT (degrees, up) and ZOOM (scroll steps in).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-printbase}
pause ${WAIT:-3}
move 800 500
pause ${WAIT2:-12}
# Frame what is there now (the base is under where the view was framed), then look from a little above.
key f
pause 2
if [ -n "${FRONT:-}" ]; then
    # Straight on from the front (numpad 1), so a label on the front rim reads.
    key KP_1
    pause 1.5
else
    drag 1450 600 1450 ${TILT_TO:-640} 12
    pause 1
fi
if [ -n "${ZOOM:-}" ]; then
    move ${ZOOM_X:-800} ${ZOOM_Y:-500}
    for _ in $(seq 1 "$ZOOM"); do xdotool click 4; sleep 0.2; done
    pause 1
fi
move 1500 950
shot "$N"
