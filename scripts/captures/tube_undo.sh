# Tube: the Radius slider moves every point together, and making it clay, undo and redo, deleting and undoing the delete.
# Positions are for 1600 x 1000:  BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/tube_undo.sh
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
pause 0.5
key u
pause 0.5
path 650 430 720 400 800 430 880 520 950 560 1000 640
pause 1.5
shot tu_1_drawn
# The last point is picked. A click well along the Radius slider: with Every point on, the whole tube thickens.
click 1368 283
pause 1.5
shot tu_2_radius
key ctrl+z
pause 1.5
shot tu_3_radius_undone
# The same with Every point off: the picked (last) point alone, which was the ball at the end.
click 1310 319
click 1368 283
pause 1.5
shot tu_3b_one_point
key ctrl+z
click 1310 319
pause 1
key Return
pause 4
shot tu_4_made
key ctrl+z
pause 3
shot tu_5_made_undone
key ctrl+shift+z
pause 4
shot tu_6_made_redone
# Delete the tube in the Objects panel, then undo and redo that.
click ${DELETE_X:-556} ${DELETE_Y:-876}
pause 3
shot tu_7_deleted
key ctrl+z
pause 4
shot tu_8_delete_undone
key ctrl+shift+z
pause 3
shot tu_9_delete_redone
