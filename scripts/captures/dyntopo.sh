# Dynamic topology: Draw strokes across a coarse sphere, in wireframe, so the detail they add is
# visible. Run it once for each detail you want to compare; the detail comes in as BARRO_DYNTOPO:
#
#   BARRO_DYNTOPO=24 BARRO_LEVEL=4 BARRO_LOOK=studio+wire BARRO_SYM=off OUT=target/captures/dt24 \
#     scripts/capture.sh scripts/captures/dyntopo.sh
#
# RECORD=1 films the strokes as well (dyntopo_stroke.mp4). The shots are: the sphere before, after one
# stroke, and after a second that crosses it, then Alt held to dig a line.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
shot dyntopo_before
[ -n "${RECORD:-}" ] && record dyntopo_stroke
drag 620 470 980 450 60
pause 0.4
shot dyntopo_stroke1
drag 800 300 800 720 70
pause 0.4
shot dyntopo_stroke2
xdotool keydown alt
drag 650 560 950 540 40
xdotool keyup alt
pause 0.4
shot dyntopo_dig
[ -n "${RECORD:-}" ] && stop_record
true
