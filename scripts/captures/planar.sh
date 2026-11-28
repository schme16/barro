# Flatten, Scrape and Polish over the same bumpy patch. Draw (key 1) raises a field of lumps and, with
# Alt, digs a few hollows; then the brush to compare is picked by TOOLKEY (xdotool key syntax: 6 Flatten,
# r Scrape, p Polish, 5 Smooth) and swept across the patch (PASSES times).
# NAME names the shots. Mirror is off so the patch is one-sided and each stroke shows alone.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
key x
key 1
# A smaller brush for the lumps (the keys [ and ] step the size), put back for the sweeps.
for _ in 1 2 3 4; do key bracketleft; done
for y in 400 450 500 550; do
    for x in 640 700 760 820 880 940; do
        drag $x $y $((x + 4)) $((y + 3)) 14
    done
done
xdotool keydown alt
for y in 425 475 525; do
    for x in 670 730 790 850 910; do
        drag $x $y $((x + 4)) $((y + 3)) 14
    done
done
xdotool keyup alt
for _ in 1 2 3 4; do key bracketright; done
pause 0.4
shot ${NAME:-planar}_before
key ${TOOLKEY:-r}
record ${NAME:-planar}_video
# PASSES sweeps (default 1): Polish and Smooth ease a lump a little at a time.
for _ in $(seq 1 ${PASSES:-1}); do
    for y in 400 450 500 550 600; do
        drag 640 $y 960 $y 60
    done
done
pause 0.5
shot ${NAME:-planar}_after
stop_record
