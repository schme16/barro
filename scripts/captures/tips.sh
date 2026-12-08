# Tips: Draw stamped with a tip (BARRO_TIP=<name or path to a PNG>, BARRO_TIP_SPIN=view to keep it square to the
# view), along a bend so the tip turns with the stroke, three passes. PFX names the shot:
#
#   for t in soft-square diamond ring star cross stripes grain; do
#     BARRO_TIP=$t PFX=$t BARRO_LEVEL=7 BARRO_SYM=off BARRO_LOOK=clay OUT=target/captures/tips \
#       scripts/capture.sh scripts/captures/tips.sh
#   done
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-tip}
key 1
# UP is how many steps bigger the brush goes (3; 0 keeps the starting size, a negative number goes smaller), PASSES how many times it goes along (3; one for stitches, which stack).
UP=${UP:-3}
if [ "$UP" -ge 0 ]; then for i in $(seq 1 "$UP"); do key bracketright; done; else for i in $(seq 1 $(( -UP ))); do key bracketleft; done; fi
for pass in $(seq 1 "${PASSES:-3}"); do
    move 680 560
    xdotool mousedown 1
    for i in $(seq 1 60); do
        t=$(echo "$i / 60" | bc -l)
        x=$(echo "680 + 220 * $t" | bc -l | cut -d. -f1)
        y=$(echo "560 - 90 * s(3.1416 * $t)" | bc -l | cut -d. -f1)
        xdotool mousemove "$x" "$y"; sleep 0.03
    done
    xdotool mouseup 1; sleep 0.2
done
move 900 560; pause 0.5
shot ${PFX}
true
