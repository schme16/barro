# Rig it on a snake: read as a long body, a chain of joints down its middle following its S, then the head dragged to curl it.
# Run with a snake model, the Rig tool and Rig it pressed:
#   BARRO_TOOL=rig BARRO_RIGIT=1 BARRO_RIGBONES=1 BIN=target/release/barro scripts/capture.sh scripts/captures/rigsnake.sh snake.obj
# HEAD="x y" and TO="x y" say where the head is and where to drag it (for 1600 x 1000).
pause 6
shot rigsnake_0_rigged
if [ -n "${HEAD:-}" ]; then
    drag ${HEAD} ${TO} 40
    pause 2
    shot rigsnake_1_curled
fi
