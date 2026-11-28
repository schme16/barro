# The same shaky stroke with the stabiliser off and then on. Run it twice, once for each:
#   BARRO_STABILISER=0   BIN=target/release/barro OUT=target/captures/stab-off scripts/capture.sh scripts/captures/stabiliser.sh
#   BARRO_STABILISER=0.6 BIN=target/release/barro OUT=target/captures/stab-on  scripts/capture.sh scripts/captures/stabiliser.sh
# The hand is a straight line with a wobble added, drawn by the pointer a step at a time.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
key x
drag 522 25 490 25 5
record stabiliser_video
wobble() {
    local x0=$1 y0=$2 x1=$3 y1=$4 n=${5:-90}
    move "$x0" "$y0"; xdotool mousedown 1
    for i in $(seq 1 "$n"); do
        # A line with a quick shake across it and a slow drift, as an unsteady hand draws.
        local x y
        x=$(awk -v i="$i" -v n="$n" -v a="$x0" -v b="$x1" 'BEGIN{printf "%d", a+(b-a)*i/n + 4*sin(i*1.7)}')
        y=$(awk -v i="$i" -v n="$n" -v a="$y0" -v b="$y1" 'BEGIN{printf "%d", a+(b-a)*i/n + 7*sin(i*2.3) + 6*sin(i*0.4)}')
        xdotool mousemove "$x" "$y"; sleep 0.03
    done
    xdotool mouseup 1; sleep 0.3
}
wobble 620 430 1000 430
wobble 620 520 1000 560
pause 1
shot stabiliser
stop_record
