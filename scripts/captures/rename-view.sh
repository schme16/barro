# Saved views: keep one, then rename it from the menu. Positions are for 1600 x 1000 (View, then Saved views).
#   BARRO_SYM=off scripts/capture.sh scripts/captures/rename-view.sh
pause 1
click 460 25
click 497 551
click 720 587
pause 0.5
click 460 25
click 497 551
pause 0.3
shot rename-before
click 802 555
pause 0.3
key ctrl+a
xdotool type --delay 40 "Left ear"
pause 0.3
shot rename-typing
key Return
pause 0.4
shot rename-after
