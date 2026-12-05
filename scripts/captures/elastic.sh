# Elastic grab beside Grab: the same short pulls with a big ring, each undone before the next. Grab lifts a bump
# the size of its ring; Elastic grab moves a broad area that follows less and less, so the ball changes proportion
# instead of growing a lump. Run with BARRO_TOOL=grab and BARRO_TOOL=elastic-grab; PFX names the shots.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-elastic}
for i in $(seq 1 3); do key bracketright; done
shot ${PFX}_before
drag 800 340 800 230 40
pause 0.5
shot ${PFX}_up
key ctrl+z
pause 0.4
drag 980 520 1100 480 40
pause 0.5
shot ${PFX}_side
true
