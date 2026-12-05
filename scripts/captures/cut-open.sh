# Cutting an open surface: a cloth, and a bowl whose rim is its own open edge. Give it the OBJ (a rippled cloth, or a bowl with its mouth open),
# and set BARRO_CUT so the Cut tool opens with the line drawn down the middle:
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_CUT=trim,line,flat BIN=target/release/barro scripts/capture.sh scripts/captures/cut-open.sh cloth.obj
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_CUT=trim,line,even,capopen ... scripts/captures/cut-open.sh bowl.obj
# NAME=<prefix> names the shots. TILT=<points> drags the view down that far, ten steps, so the cut face of the bowl shows.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-open}
shot "${N}_0_whole"
drag 800 150 800 850 30
pause 2.5
shot "${N}_1_cut"
if [ -n "${TILT:-}" ]; then
    # Look down into the bowl: drag the view with the right button (TILT points a step, ten steps, upwards... try 12).
    xdotool mousemove 1200 800
    sleep 0.2
    xdotool mousedown 3
    for i in $(seq 1 10); do xdotool mousemove_relative -- 0 ${TILT}; sleep 0.03; done
    xdotool mouseup 3
    pause 1.5
    shot "${N}_2_cut_tilted"
    key w
    pause 1
    shot "${N}_3_cut_wire"
fi
