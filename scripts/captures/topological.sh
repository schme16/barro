# Grab on one of two close fingers: make the model with `python3 scripts/captures/hairpin.py hairpin.obj` and
# give it on the command line. Pull the left finger out to the left. Run it twice, with and without
# BARRO_AUTO=topological, NAME naming the shots: without, the right finger comes along with it.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
key x
for _ in 1 2 3 4; do key bracketright; done
pause 0.4
shot ${NAME:-topological}_before
record ${NAME:-topological}_video
drag 765 420 640 470 40
pause 0.6
shot ${NAME:-topological}_after
stop_record
