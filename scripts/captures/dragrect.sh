# DragRect: press where the stamp goes and drag out; the stamp grows with the distance and turns with the way you go.
# BARRO_STAMP="curled horn" BARRO_TOOL=stamp BARRO_LEVEL=8 BARRO_SYM=off BARRO_LOOK=clay BIN=target/release/barro OUT=<dir> scripts/capture.sh scripts/captures/dragrect.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
move 800 520
pause 0.6
record dragrect
pause 0.6
xdotool mousemove 800 520; sleep 0.2; xdotool mousedown 1; sleep 0.4
# Out and round: from 6 to 90 points away while the way turns a half circle.
for i in $(seq 1 70); do
    xdotool mousemove $(python3 -c "import math; t=$i/70; r=6+84*t; a=math.pi*t; print(round(800+r*math.cos(a)), round(520-r*math.sin(a)))"); sleep 0.05
done
sleep 0.6
xdotool mouseup 1
sleep 1.2
move 1100 700
pause 0.8
stop_record
shot dragrect_end
true
