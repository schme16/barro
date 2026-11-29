# Cutting only what the camera sees: a lasso round the middle of a sphere, trimmed through the whole model and then trimmed on the visible
# surface alone, each seen from the front and then from behind (the sphere is turned half way round with the numpad's 4 and 6 swings).
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_LEVEL=6 BARRO_CUT=trim,lasso,even          BIN=target/release/barro scripts/capture.sh scripts/captures/cut-visible.sh
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_LEVEL=6 BARRO_CUT=trim,lasso,even,visible  BIN=target/release/barro scripts/capture.sh scripts/captures/cut-visible.sh
# NAME=<prefix> names the shots.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-visible}
BLOB="650 420|720 350|860 340|960 420|970 540|880 640|740 630|660 540|650 420"
lasso() {
    local first=1
    IFS='|' read -ra pts <<< "$BLOB"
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
move 1400 500
# Round the back: the view is dragged round with the right button (TURN points a step, thirty steps; try 20 for half way round).
xdotool mousemove 1200 800
sleep 0.2
xdotool mousedown 3
for i in $(seq 1 30); do xdotool mousemove_relative -- ${TURN:-20} 0; sleep 0.03; done
xdotool mouseup 3
pause 1.5
shot "${N}_2_back"
key w
pause 1
shot "${N}_3_back_wire"
