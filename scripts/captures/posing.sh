# Bend, twist and the skeleton, for looks. Needs the release build; the figure, the rig and the pose are the window's own (`app/pose_demo.rs`), so no
# handles are found by pixel, and the steps wait on the demo's lines in the log (start each with BARRO_POSE_DEMO_GO=<a file that isn't there>; the
# steps make it once the first shot is taken). One run each, MODE names the shots:
#   skeleton: the joints in the starter man, one lit with its rings
#     MODE=skeleton BIN=target/release/barro BARRO_FIGURE=male BARRO_RIG=1 BARRO_RIG_SELECT=4 BARRO_GIZMO=bones BARRO_SYM=off scripts/capture.sh scripts/captures/posing.sh
#   bones: both shoulders turned through the skeleton, with a video
#     MODE=bones BIN=target/release/barro BARRO_FIGURE=male BARRO_RIG=1 BARRO_GIZMO=bones BARRO_SYM=off BARRO_POSE_DEMO=bones4:z:60:60 scripts/capture.sh scripts/captures/posing.sh
#   bend: the free arm (x past 0.72) bent about the mask's edge
#     MODE=bend BIN=target/release/barro BARRO_FIGURE=male BARRO_GIZMO=bend BARRO_SYM=off BARRO_MASK_FREE='x>0.72' BARRO_POSE_DEMO=bend:z:60:60 scripts/capture.sh scripts/captures/posing.sh
#   twist: the same arm twisted about its own axis
#     MODE=twist BIN=target/release/barro BARRO_FIGURE=male BARRO_GIZMO=twist BARRO_SYM=off BARRO_MASK_FREE='x>0.72' BARRO_POSE_DEMO=twist:x:120:60 scripts/capture.sh scripts/captures/posing.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
MODE=${MODE:-skeleton}
GO=${BARRO_POSE_DEMO_GO:?set BARRO_POSE_DEMO_GO=<a file that does not exist yet> when starting, so the pose waits for the shots}
logged() { for _ in $(seq 1 600); do grep -q "$1" "$OUT/barro.log" && return 0; sleep 0.1; done; return 1; }
move 1500 900
pause 2
shot "pose_${MODE}_0"
if [ "$MODE" != skeleton ]; then
    record "pose_${MODE}"
    pause 0.5
    touch "$GO"
    logged "half way" && shot "pose_${MODE}_1_mid"
    logged "held" && shot "pose_${MODE}_2_held"
    logged "pose demo: done" || true
    pause 1
    shot "pose_${MODE}_3_landed"
    stop_record
fi
