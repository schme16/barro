# Symmetry: the planes and ghost rings with the brush resting on the model, then one stroke and what
# it left. BARRO_SYM picks what's on (`x`, `xyz`, `radial8`, `x+radial6z`, add `+local`);
# BARRO_TOOL the brush. The view is turned a little first (a right drag), so the planes aren't edge on.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
# A right drag turns the view.
move 300 500; xdotool mousedown 3
for i in $(seq 1 20); do xdotool mousemove $(( 300 + i * 6 )) $(( 500 + i * 4 )); sleep 0.02; done
xdotool mouseup 3; sleep 0.3
pause 0.4
shot sym_plain
move 760 430
pause 0.5
shot sym_rings
drag 640 400 760 480 30
drag 760 480 720 640 30
pause 0.5
move 1250 800
shot sym_stroke
