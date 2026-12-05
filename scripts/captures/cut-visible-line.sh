# A line down the middle of a sphere, trimming only what shows, at 82 thousand triangles (level 6): the case that used to leave an edge shared
# by four cap triangles (task 83a), and is now closed and manifold. Seen from the front, then turned to see the cap.
#   BARRO_TOOL=cut BARRO_SYM=off BARRO_LEVEL=6 BARRO_CUT=trim,line,flat,visible BIN=target/release/barro scripts/capture.sh scripts/captures/cut-visible-line.sh
# NAME=<prefix> names the shots.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-visibleline}
shot "${N}_0_whole"
xdotool mousemove 800 150
sleep 0.2
xdotool mousedown 1
for i in $(seq 1 20); do xdotool mousemove 800 $((150 + i * 35)); sleep 0.08; done
xdotool mouseup 1
pause 3
move 1400 500
shot "${N}_1_front"
# Turned a quarter of the way round (the right button drags the view), so the cap faces us.
xdotool mousemove 1200 800
sleep 0.2
xdotool mousedown 3
for i in $(seq 1 30); do xdotool mousemove_relative -- ${TURN:-10} 0; sleep 0.03; done
xdotool mouseup 3
pause 1.5
shot "${N}_2_turned"
