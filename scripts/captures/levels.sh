# Subdivision levels. Start with BARRO_LEVEL=5 (a plain 20 thousand triangle sphere): subdivide three
# times (Ctrl+D), scribble fine detail on the top level with Clay, step down level by level
# (Shift+D) to see what each holds, make a big change on the lowest with Inflate, then step back up (D)
# and see the scribbles riding the new shape. Shots at each stop; the video is the whole walk.
# Run it with the release build: BIN=target/release/barro BARRO_LEVEL=5 scripts/capture.sh scripts/captures/levels.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
# Go to and fro along a line, `n` steps each way.
scribble() {
    local x1=$1 x2=$2 y=$3 trips=$4 n=14
    move "$x1" "$y"; xdotool mousedown 1
    for t in $(seq 1 "$trips"); do
        for i in $(seq 1 $n); do xdotool mousemove $(( x1 + (x2 - x1) * i / n )) $(( y + (i % 3) * 3 )); sleep 0.02; done
        for i in $(seq 1 $n); do xdotool mousemove $(( x2 + (x1 - x2) * i / n )) $(( y + 7 + (i % 3) * 3 )); sleep 0.02; done
    done
    xdotool mouseup 1; sleep 0.3
}
key x
record levels_video
pause 1
shot levels_1_base
for n in 1 2 3; do key ctrl+d; pause 3; done
shot levels_2_subdivided
key 2
for n in 1 2 3 4 5; do key bracketleft; done
scribble 640 960 430 3
scribble 640 960 500 3
scribble 640 960 570 3
pause 0.5
shot levels_3_top_detailed
key shift+d; pause 2.5
shot levels_4_down_1
key shift+d; pause 2.5
shot levels_5_down_2
key shift+d; pause 2.5
shot levels_6_lowest
# A big change at the lowest level: Inflate with a large brush.
key 4
for n in 1 2 3 4 5 6 7 8 9; do key bracketright; done
drag 700 500 900 500 20
drag 760 420 760 620 20
pause 0.5
shot levels_7_lowest_changed
key d; pause 2.5
shot levels_8_up_1
key d; pause 2.5
shot levels_9_up_2
key d; pause 3
shot levels_10_top_again
pause 1
stop_record
