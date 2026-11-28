# The carving brushes (Dam standard, Crease) over the same strokes: a straight line, an S, a second
# line the other way, and an inverted one (Alt) that raises instead. Pick the brush with
# BARRO_TOOL="dam standard" or BARRO_TOOL=crease; BARRO_LOOK picks the look.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
# A curve through points, so the heading turns with it.
curve() {
    move "$1" "$2"; xdotool mousedown 1
    shift 2
    while [ $# -ge 2 ]; do xdotool mousemove "$1" "$2"; sleep 0.03; shift 2; done
    xdotool mouseup 1; sleep 0.3
}
# Mirror off, so each stroke shows alone.
key x
shot ${NAME:-carve}_start
record ${NAME:-carve}_video
drag 600 430 1000 430 50
curve 620 520 660 505 700 500 740 515 780 545 820 570 860 575 900 560 940 535 980 520
drag 650 640 950 700 40
xdotool keydown alt
drag 800 340 800 400 20
drag 700 330 900 350 30
xdotool keyup alt
pause 0.5
shot ${NAME:-carve}_strokes
stop_record
