# Polish against Smooth on a crease. Crease (key 9) cuts a sharp line across the ball, three passes deep;
# then the brush to compare is picked by TOOLKEY (p Polish, 5 Smooth) and swept along the line twice. NAME names the shots.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
key x
key 9
for _ in 1 2 3; do
    drag 640 520 960 520 30
done
pause 0.4
shot ${NAME:-polish}_before
key ${TOOLKEY:-p}
record ${NAME:-polish}_video
for _ in 1 2; do
    for y in 495 520 545; do
        drag 640 $y 960 $y 40
    done
done
pause 0.5
shot ${NAME:-polish}_after
stop_record
