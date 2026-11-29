# The gizmo and posing, for looks. Needs the release build, the window's own log of where its handles are, and a project with an arm:
#   BARRO_WRITE_POSE=/tmp/arm.barro BARRO_BENCH=7 cargo test --release write_a_pose_project -- --ignored
#
# Object mode and a pivot (one run each; MODE names the shots, the pivot is BARRO_GIZMO's):
#   MODE=bounds BIN=target/release/barro BARRO_SYM=off BARRO_GIZMO_LOG=1 BARRO_GIZMO=bounds scripts/capture.sh scripts/captures/gizmo.sh /tmp/arm.barro
# Local symmetry on a turned object (draws a stroke after turning it):
#   MODE=sym BIN=target/release/barro BARRO_SYM=x+local BARRO_GIZMO_LOG=1 BARRO_GIZMO=bounds scripts/capture.sh scripts/captures/gizmo.sh /tmp/arm.barro
# Posing the arm through the mask, with a video of the turn (the pivot is a placed point at the shoulder):
#   MODE=pose BIN=target/release/barro BARRO_SYM=off BARRO_GIZMO_LOG=1 BARRO_GIZMO=pose+placed=0.6,0.4,0 scripts/capture.sh scripts/captures/gizmo.sh /tmp/arm.barro
#
# The window logs `GIZMO centre x,y movex x,y movey ... ring x,y ... box x,y` (screen points; the window sits at 0,0), and this reads the
# last such line, so the drags land on the handles wherever the model is.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
handle() { grep GIZMO "$OUT/barro.log" | tail -1 | tr ' ' '\n' | grep -A1 "^$1\$" | tail -1; }
xy() { echo "${1%,*} ${1#*,}"; }
MODE=${MODE:-bounds}
move 1300 300
pause 0.5
if [ "$MODE" = piv ]; then
    # Just where the gizmo stands for this pivot (the pivot is named in BARRO_GIZMO, e.g. pose+held+nopanel leaves the panel off).
    shot "giz_piv_${BARRO_GIZMO//[^a-z]/_}"
    return 0 2>/dev/null || true
fi
shot "giz_${MODE}_0_idle"
if [ "$MODE" = pose ]; then
    # Turn the arm up about the shoulder: the ring about Z, taken at its front, swept upwards. Recorded.
    record giz_pose_turn
    pause 0.5
    # Round the ring about Z, from its right to its top: the arm swings up from the shoulder.
    # (The log gives points along the ring from about 45 to 135 degrees, so the drag follows the ring however it is seen.)
    pts=$(handle arcz | tr ';' ' ')
    set -- $pts
    move ${1%,*} ${1#*,}
    xdotool mousedown 1
    for p in $pts; do
        xdotool mousemove ${p%,*} ${p#*,}; sleep 0.12
    done
    xdotool mouseup 1
    sleep 0.3
    pause 0.8
    stop_record
    shot giz_pose_1_turned
    key ctrl+z
    pause 0.5
    shot giz_pose_2_undone
elif [ "$MODE" = sym ]; then
    # Turn the object with the ring, then draw across it: Local symmetry follows the object, so the stroke is mirrored in its own plane.
    set -- $(xy "$(handle ring)")
    drag $1 $2 $(( $1 + 140 )) $(( $2 + 10 )) 16
    pause 0.5
    key shift+b
    move 1300 300
    key b
    pause 0.3
    drag 720 560 880 520 24
    pause 0.5
    shot giz_sym_1_stroke
else
    set -- $(xy "$(handle movex)")
    drag $1 $2 $(( $1 + 90 )) $(( $2 - 20 )) 14
    pause 0.5
    shot "giz_${MODE}_1_moved"
    key ctrl+z
    pause 0.3
    set -- $(xy "$(handle ring)")
    drag $1 $2 $(( $1 + 120 )) $(( $2 + 10 )) 16
    pause 0.5
    shot "giz_${MODE}_2_turned"
fi
