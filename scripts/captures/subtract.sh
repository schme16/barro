# Lathe and Trace taking clay away: KIND=lathe turns the sphere down to a goblet's profile (Trim to it); KIND=trace saws a star
# out of it all the way through, WITH=trim keeping the star, WITH=cut making a star-shaped hole. Each turns the view after.
# Positions are for 1600 x 1000:  KIND=trace WITH=cut BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/subtract.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
NAME=${KIND:-lathe}_${WITH:-trim}
if [ "${KIND:-lathe}" = lathe ]; then
    key j
    pause 0.5
    click 642 790; click 760 790; click 760 730; click 680 690; click 670 560; click 800 450; click 800 300; click 642 300
else
    click 52 857
    pause 0.5
    # A five-pointed star round the middle of the sphere, a corner at each point.
    for i in 0 1 2 3 4 5 6 7 8 9; do
        r=$([ $((i % 2)) = 0 ] && echo 200 || echo 85)
        read -r x y < <(awk -v i="$i" -v r="$r" 'BEGIN { a = 3.14159265 * (i / 5 - 0.5); printf "%d %d\n", 642 + r * cos(a), 547 + r * sin(a) }')
        click "$x" "$y"
    done
    click 642 347
fi
pause 1.5
# The choice row and the button under it sit lower in Trace's panel, which has more in it; look them up by the shot if they move.
ROW=${ROW:-521}
if [ "$ROW" = 0 ]; then shot ${NAME}_panel; exit 0; fi
[ "${WITH:-trim}" = cut ] && click 1102 "$ROW" || click 1180 "$ROW"
pause 0.5
shot ${NAME}_0_drawn
click 975 $(( ROW + ${BUTTON_GAP:-$([ "${KIND:-lathe}" = lathe ] && echo 78 || echo 114)} ))
pause 6
shot ${NAME}_1_done
key 1
pause 0.3
drag 300 250 420 200 20
pause 1.5
shot ${NAME}_2_turned
