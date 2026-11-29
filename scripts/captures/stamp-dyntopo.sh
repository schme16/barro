# A thin horn stamped on coarse clay at the ball's edge (so it stands out against the dark), dragged out to size: with dynamic topology off the horn is made from the few points there are, with it on the points
# under the stamp are split to the detail first, so the tip has what it needs. Run it twice, with and without BARRO_DYNTOPO:
#   BARRO_DYNTOPO=60 BARRO_TOOL=stamp BARRO_STAMP="spike" BARRO_LEVEL=4 BARRO_SYM=off BARRO_LOOK=clay BIN=target/release/barro OUT=<dir> scripts/capture.sh scripts/captures/stamp-dyntopo.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
move 1005 525
pause 0.5
xdotool mousemove 1005 525; sleep 0.2; xdotool mousedown 1; sleep 0.3
for i in $(seq 1 30); do
    xdotool mousemove $(( 1005 + 3 * i )) $(( 525 - 2 * i )); sleep 0.04
done
sleep 0.4
xdotool mouseup 1
pause 4
move 1250 850
shot stamp_dyntopo_solid
key w
pause 0.8
shot stamp_dyntopo_wire
true
