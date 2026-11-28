# Grab: four pulls from different places, each undone before the next. Two start beside the mirror
# line (the middle two), where the old Grab tore the horn flat along it. Run with BARRO_TOOL=grab;
# BIN picks the build, so the same pulls can run through before and after. Mirror X is on.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
for s in 1 2 3 4; do
    case $s in 1) x=760; y=420;; 2) x=700; y=380;; 3) x=660; y=450;; 4) x=900; y=420;; esac
    drag $x $y $((x - 150)) $((y - 130)) 40
    pause 0.4
    shot ${NAME:-grab}_$s
    key ctrl+z
    pause 0.3
done
