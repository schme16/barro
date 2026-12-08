# Quad retopology on the Eye: Make it clay, Remesh > Make 2k quads with the defaults, then the wireframe. Positions are for a 1600 x 1000 screen.
#   BARRO_SHAPE=eye BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/retopo-eye.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
click 252 374
pause 1
shot rq_clay
click 402 26
pause 1
click 433 816
pause 1
shot rq_working
for i in $(seq 1 30); do pause 2; done
key Escape
pause 1
shot rq_done
key w
pause 1
shot rq_wire
