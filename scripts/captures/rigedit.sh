# Edit joints from the Rig panel on the rigged snake: the gizmo's Pose, Bones opens; press a joint, then Split bone (SPLIT="x y" says where).
#   BARRO_TOOL=rig BARRO_RIGIT=1 BARRO_RIGBONES=1 BIN=target/release/barro scripts/capture.sh scripts/captures/rigedit.sh snake.obj
pause 6
click 980 227
pause 1
click ${JOINT:-674 646}
pause 1
shot rigedit_0_lit
if [ -n "${SPLIT:-}" ]; then
    click ${SPLIT}
    pause 2
    shot rigedit_1_split
fi
