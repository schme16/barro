# Dual quaternion skinning, the weight view and dragging a joint, for looks. Needs the release build; the figure, the rig and the pose are the
# window's own (`app/pose_demo.rs`, `BARRO_RIG`), so nothing is found by pixel but the joint to drag (the log says where each joint is on screen).
#   raised: the left arm raised 110 degrees through the skeleton, so the shoulder and chest show
#     MODE=raised BIN=target/release/barro BARRO_FIGURE=male BARRO_RIG=1 BARRO_GIZMO=bones BARRO_SYM=off BARRO_BLEND=linear BARRO_POSE_DEMO=bones4:z:110:40 BARRO_POSE_DEMO_GO=/tmp/skin-go scripts/capture.sh scripts/captures/skinning.sh
#     (BARRO_BLEND=dual for the other; BARRO_SKIN_GEO=0 BARRO_SKIN_SMOOTH=0 is the skin as it was)
#   weights: the lit joint's bone tinted (BARRO_RIG_SELECT is the joint, BARRO_NOSETS=1 takes the figure's face sets away)
#     MODE=weights BIN=target/release/barro BARRO_FIGURE=male BARRO_RIG=1 BARRO_RIG_SELECT=5 BARRO_GIZMO=bones BARRO_WEIGHTS=1 BARRO_NOSETS=1 scripts/capture.sh scripts/captures/skinning.sh
#   brush: the weight brush dragged over the chest (BARRO_WEIGHTS=1 BARRO_RIG_SELECT=6)
#   panel: the Skin, Weights and Joint sections of the panel opened (BARRO_WEIGHTS=1 for the brush's controls)
#   joint: a joint dragged to somewhere else, with a video
#     MODE=joint BIN=target/release/barro BARRO_FIGURE=male BARRO_RIG=1 BARRO_RIG_SELECT=5 BARRO_GIZMO=bones BARRO_NAMES=1 BARRO_JOINT_LOG=1 scripts/capture.sh scripts/captures/skinning.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
MODE=${MODE:-raised}
logged() { for _ in $(seq 1 600); do grep -q "$1" "$OUT/barro.log" && return 0; sleep 0.1; done; return 1; }
# Where joint $1 is on the screen, from the log's latest JOINTS line.
joint_at() { grep -a "^JOINTS" "$OUT/barro.log" | tail -1 | tr ' ' '\n' | grep "^$1:" | head -1 | cut -d: -f2 | tr ',' ' '; }
move 1500 900
pause 2
case "$MODE" in
raised)
    shot "skin_${BARRO_BLEND:-dual}_0"
    touch "${BARRO_POSE_DEMO_GO:?}"
    logged "pose demo: held" && shot "skin_${BARRO_BLEND:-dual}_1_held"
    logged "pose demo: done" || true
    pause 1
    shot "skin_${BARRO_BLEND:-dual}_2_landed"
    ;;
weights)
    pause 2
    shot "weights_${BARRO_NOSETS:+nosets}${BARRO_NOSETS:-sets}_geo${BARRO_SKIN_GEO:-1}"
    ;;
brush)
    # Paint the lit joint's bone onto the chest, then take the last stroke back with the panel's Undo stroke.
    pause 2
    shot "brush_0"
    drag 790 420 860 440 25
    pause 0.5
    drag 860 400 800 380 25
    pause 1
    shot "brush_1_painted"
    ;;
panel)
    # The panel grows upward from its bottom edge, so the headers below the one opened stay where they are: top to bottom works.
    click 644 799
    click 655 834
    click 646 869
    pause 1
    shot "panel_open"
    ;;
joint)
    pause 1
    shot "joint_0"
    read -r X Y <<< "$(joint_at "${JOINT:-5}")"
    record "joint_move"
    pause 0.5
    drag "$X" "$Y" "$((X + ${DX:-70}))" "$((Y - ${DY:-60}))" 30
    pause 0.6
    drag "$((X + ${DX:-70}))" "$((Y - ${DY:-60}))" "$((X - 20))" "$((Y + 30))" 30
    pause 0.8
    shot "joint_1_moved"
    stop_record
    ;;
esac
