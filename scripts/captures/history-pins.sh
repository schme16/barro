# The History panel with named steps (a stroke with dynamic topology, a subdivision) and three pins, the middle one chosen for the brush.
#   BARRO_LEVEL=5 BARRO_DYNTOPO=40 scripts/capture.sh scripts/captures/history-pins.sh
# Positions are for 1600 x 1000 (the panel grows upward from the foot as pins are added, so the Pin button moves up a row each time).
pause 2
click 800 944
pause 1
drag 600 450 1000 520 30
pause 0.5
key ctrl+d
pause 3
drag 640 470 900 500 30
pause 1
click 665 942
pause 1
drag 700 380 900 420 30
pause 1
click 665 916
pause 1
drag 650 520 900 480 30
pause 1
click 665 890
pause 1
drag 680 420 880 470 30
pause 1
shot panel
# Back to the second step on the scrubber, so the list scrolls to the first steps (the strip's top row) and the walk shows.
click 740 652
pause 3
shot panel-back
