# Rig it pressed in the panel, then a part of the body taken and dragged (the point to drag is X1 Y1 X2 Y2 in the DRAG variable). Run with BARRO_TOOL=rig and BARRO_FIGURE=<starter>.
pause 2
record ${NAME:-rigvideo}
pause 1
click 1297 140
pause 2.5
shot ${NAME:-rigvideo}_rigged
[ -n "${DRAG:-}" ] && { drag $DRAG 40; pause 1.5; shot ${NAME:-rigvideo}_posed; }
stop_record
