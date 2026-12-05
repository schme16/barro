# Clay against the same strokes: one pass along a line, the same line gone over again and again
# in a single stroke (Draw would keep mounding; Clay stops at a layer), and two strokes that cross.
# Pick the brush with BARRO_TOOL=clay or BARRO_TOOL="clay buildup"; BARRO_LOOK picks the look.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
# Go to and fro along one line, `n` steps each way.
to_and_fro() {
    local x1=$1 x2=$2 y=$3 trips=$4 n=24
    move "$x1" "$y"; xdotool mousedown 1
    for t in $(seq 1 "$trips"); do
        for i in $(seq 1 $n); do xdotool mousemove $(( x1 + (x2 - x1) * i / n )) "$y"; sleep 0.02; done
        for i in $(seq 1 $n); do xdotool mousemove $(( x2 + (x1 - x2) * i / n )) "$y"; sleep 0.02; done
    done
    xdotool mouseup 1; sleep 0.3
}
# Mirror off, so each stroke shows alone.
key x
shot clay_start
record clay_video
drag 620 420 980 420 40
to_and_fro 620 980 500 4
drag 640 580 980 640 40
drag 700 350 900 720 40
pause 0.5
shot clay_strokes
stop_record
