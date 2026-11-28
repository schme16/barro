# A gizmo click swinging the view, a saved view recalled, and holding A while turning:
#   BARRO_SYM=off scripts/capture.sh scripts/captures/camera-video.sh model.obj
# Positions are for 1600 x 1000.
pause 1
record camera
pause 0.5
# Keep the opening view as "hero" (View > Saved views, type a name, Save this view).
click 460 25
pause 0.5
click 497 515
pause 0.5
click 727 508
key h e r o
pause 0.3
shot typed
click 707 551
key Escape
key Escape
move 1300 900
pause 0.8
# The gizmo: Front, Right, Top (each a click on its dot, and the view swings there).
click 1519 122
pause 0.8
click 1568 114
pause 0.8
click 1538 84
pause 0.9
# Back with the saved view.
click 460 25
pause 0.5
click 497 515
pause 0.5
shot saved-list
click 727 508
move 1300 900
pause 1.0
# Hold A while turning: it settles on the nearest side.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
xdotool keydown a
drag 300 700 330 690 10
xdotool keyup a
pause 1.0
stop_record
