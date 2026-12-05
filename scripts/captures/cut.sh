# Cutting with a lasso, a line or a box: the Cut tool (L, for lasso) draws an outline through the model along the way you look.
#   BARRO_TOOL=cut BARRO_LEVEL=6 BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/cut.sh
# BARRO_CUT picks what the tool opens with (trim, slice, split; lasso, line, box; open, flat, even; outside).
# ONLY=trim shoots just the lasso trim (solid and in wireframe, for comparing caps: BARRO_CUT=trim,lasso,even);
# ONLY=slice (with BARRO_AUTO=topological) trims with a line and a box, then slices and pulls one piece away; ONLY=split splits a lasso off and pulls it away; ONLY=video records a lasso being drawn and the trim landing; the default walks every mode with a shot each (NAME=<prefix> names them).
# The Cut tool's buttons in the brush panel (as it lays out with the brushes it has now: move WHAT_Y and OUT_Y when it grows):
# x 54 (Trim), 111 (Slice), 177 (Split off) on WHAT_Y, and x 58 (Lasso), 117 (Line), 170 (Box) on OUT_Y.
WHAT_Y=${WHAT_Y:-731}
OUT_Y=${OUT_Y:-763}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-cut}
BLOB="650 420|720 350|860 340|960 420|970 540|880 640|740 630|660 540|650 420"

# A lasso round the middle of the model; STEPS points between corners (more is slower and smoother, for a video).
lasso() {
    local steps=${1:-1} first=1 px py
    IFS='|' read -ra pts <<< "$BLOB"
    for p in "${pts[@]}"; do
        set -- $p
        if [ $first = 1 ]; then xdotool mousemove "$1" "$2"; sleep 0.2; xdotool mousedown 1; first=0
        else
            for i in $(seq 1 "$steps"); do
                xdotool mousemove $(( px + ($1 - px) * i / steps )) $(( py + ($2 - py) * i / steps )); sleep $(awk "BEGIN{print ($steps > 1) ? 0.03 : 0.12}")
            done
        fi
        px=$1; py=$2
    done
    xdotool mouseup 1
}
undo() { key ctrl+z; pause 2; }

if [ "${ONLY:-}" = slice ]; then
    # With BARRO_AUTO=topological, so Grab takes only the piece under it.
    # A line takes the side to the right of the way it's dragged (down the screen, that's the left); a box takes what's in it.
    click 54 $WHAT_Y
    click 117 $OUT_Y
    shot "${N}_slice_0_whole"
    drag 800 250 780 760 30
    pause 2
    shot "${N}_4_trim_line"
    key ctrl+z
    pause 2
    click 170 $OUT_Y
    drag 700 380 930 600 25
    pause 2
    shot "${N}_5_trim_box"
    key ctrl+z
    pause 2
    # Slice: two pieces in one object.
    click 111 $WHAT_Y
    click 117 $OUT_Y
    drag 800 250 800 760 30
    pause 2
    shot "${N}_slice_1_sliced"
    key 8
    drag 720 500 540 500 30
    pause 1
    move 1400 500
    shot "${N}_slice_2_pulled_apart"
    exit 0
fi

if [ "${ONLY:-}" = split ]; then
    click 177 $WHAT_Y
    shot "${N}_split_0_whole"
    lasso
    pause 2.5
    move 1400 400
    shot "${N}_split_1_two_objects"
    # The piece is the second object: make it the one in hand and pull it away with Grab.
    click 1371 870
    pause 0.5
    key 8
    drag 800 450 800 300 25
    pause 1
    move 1400 500
    shot "${N}_split_2_piece_pulled"
    exit 0
fi

if [ "${ONLY:-}" = video ]; then
    shot "${N}_video_start"
    record "${N}_lasso"
    pause 0.8
    lasso 14
    pause 2.5
    key ctrl+z
    pause 2
    stop_record
    exit 0
fi

shot "${N}_0_whole"
lasso
pause 2
shot "${N}_1_trim_inside"
key w
pause 0.4
shot "${N}_2_trim_inside_wire"
key w
[ "${ONLY:-}" = trim ] && exit 0
undo

# Alt as the lasso is let go takes the other side.
xdotool keydown alt
lasso
xdotool keyup alt
pause 2
shot "${N}_3_trim_outside"
undo

