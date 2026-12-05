# Snake hook: pulls tendrils out of the ball, from three places, and Elastic grab beside it for a broad pull.
# Open it with dynamic topology on so the tendrils have points to stretch into, and off to see what the
# pull does without:
#
#   BARRO_DYNTOPO=40 BARRO_LEVEL=5 BARRO_SYM=off BARRO_TOOL=snake-hook RECORD=1 scripts/capture.sh scripts/captures/snake.sh
#
# BARRO_TOOL=elastic-grab runs the same pulls with Elastic grab. RECORD=1 films them (PFX_pull.mp4); the shots are
# the ball before, and after each pull. A right drag turns the view first so the pulls come out sideways.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-snake}
shot ${PFX}_before
[ -n "${RECORD:-}" ] && record ${PFX}_pull
drag 800 420 800 150 70
pause 0.5
shot ${PFX}_1
drag 980 520 1380 430 70
pause 0.5
shot ${PFX}_2
drag 640 580 300 720 70
pause 0.5
shot ${PFX}_3
[ -n "${RECORD:-}" ] && stop_record
true
