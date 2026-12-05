# Trace: drag round a kiwi on the front view (the sphere hidden with its eye), make it clay and turn it to see how round it is.
# PUFF=0 or PUFF=1 sets the Puff slider, ROUND_X=1120 pushes Rounding to its most. Positions are for 1600 x 1000:
#   PUFF=1 BIN=target/release/barro BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/trace.sh
path() {
    local px=$1 py=$2 x y n i
    shift 2
    move "$px" "$py"; xdotool mousedown 1
    while [ $# -ge 2 ]; do
        x=$1; y=$2; shift 2; n=8
        for i in $(seq 1 $n); do xdotool mousemove $(( px + (x - px) * i / n )) $(( py + (y - py) * i / n )); sleep 0.01; done
        px=$x; py=$y
    done
    xdotool mouseup 1; sleep 0.4
}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
click 52 857
pause 0.3
click 1493 152
pause 0.5
# Thickness about as deep as the body is tall, then the Puff.
drag 1064 297 ${THICK_X:-1090} 297 10
[ -n "${ROUND_X:-}" ] && drag 1059 333 "$ROUND_X" 333 10
[ "${PUFF:-0}" = 1 ] && drag 1015 369 1120 369 10
# Beak tip, up the beak, over the head, along the back, round the rump, two legs, the belly, under the beak.
path 330 650  430 500  440 445  480 412  530 418  565 450  610 440  700 420  800 430  870 480  895 560  870 640  800 690  775 700  775 800  792 812  758 812  755 702  682 702  672 800  688 812  652 812  650 700  580 680  520 620  490 545  445 525  330 650
pause 2
shot trace_${PUFF:-0}${ROUND_X:+r}_outline
click 980 555
pause 3
key 1
pause 0.3
drag 300 250 420 230 20
pause 1.5
shot trace_${PUFF:-0}${ROUND_X:+r}_turned
