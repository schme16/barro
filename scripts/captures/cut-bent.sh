# A cap over a ring that bends: a wavy lasso trimmed off the visible surface of a sphere leaves a ring that rises and falls round the hole, and
# the even cap either lies flat across it (BARRO_CAP_FLAT=1, how caps were) or follows it. Seen from the front and then from the side.
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_LEVEL=6 BARRO_CUT=trim,lasso,even,visible BIN=target/release/barro scripts/capture.sh scripts/captures/cut-bent.sh
# NAME=<prefix> names the shots; TURN=<px> is how far the view is dragged round with the right button for the side view.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-bent}
# A lasso with four lobes, big on the sphere, so its ring is far from a circle.
LOBES="800 300|860 380|960 400|900 470|960 560|880 600|800 700|720 600|640 560|700 470|640 400|740 380|800 300"
lasso() {
    local first=1
    IFS='|' read -ra pts <<< "$LOBES"
    for p in "${pts[@]}"; do
        set -- $p
        if [ $first = 1 ]; then xdotool mousemove "$1" "$2"; sleep 0.2; xdotool mousedown 1; first=0
        else xdotool mousemove "$1" "$2"; sleep 0.12; fi
    done
    xdotool mouseup 1
}
shot "${N}_0_whole"
lasso
pause 2.5
shot "${N}_1_front"
# Turn the view with the right button to look across the hole.
xdotool mousemove 1200 800
sleep 0.2
xdotool mousedown 3
for i in $(seq 1 30); do xdotool mousemove_relative -- ${TURN:-5} 0; sleep 0.03; done
xdotool mouseup 3
pause 1.5
shot "${N}_2_side"
key w
pause 1
shot "${N}_3_side_wire"
