# Tube, over time: a curve drawn on a head, then one point pulled about and its radius changed while the preview follows. Records
# tube_edit.mp4.   BIN=target/release/barro BARRO_SYM=off scripts/capture.sh scripts/captures/tube-video.sh head.obj
path() {
    local px=$1 py=$2 x y n i
    shift 2
    move "$px" "$py"; xdotool mousedown 1
    while [ $# -ge 2 ]; do
        x=$1; y=$2; shift 2; n=12
        for i in $(seq 1 $n); do xdotool mousemove $(( px + (x - px) * i / n )) $(( py + (y - py) * i / n )); sleep 0.02; done
        px=$x; py=$y
    done
    xdotool mouseup 1; sleep 0.4
}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
key KP_1
pause 1.5
key u
pause 0.5
click 1380 391
click 1366 283
path 700 390 760 350 810 338 870 345 930 385 960 450 960 540
pause 1
record tube_edit
# Pull a point of it up and away from the head, round, and back onto it.
drag 817 319 817 190 30
drag 817 190 930 210 25
drag 930 210 700 240 35
drag 700 240 817 319 30
pause 0.5
# Thicker and thinner at that point.
click 1395 283
pause 1
click 1330 283
pause 1
click 1366 283
pause 1
# Then a twist and the profile flat.
click 1458 431
pause 1
stop_record
