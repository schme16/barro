# Splitting a face set off as an object: paint a set with the Face set brush, right click it and split it off from the menu,
# then pull the piece away with Grab. BARRO_TOOL="face set" BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/objects-split.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
for i in 1 2 3 4; do key bracketright; done
drag 760 400 860 450 14
drag 860 450 780 480 10
pause 0.4
xdotool mousemove 800 440 click 3
pause 0.6
shot split_0_menu
click 877 762
pause 2
shot split_1_split
# The piece is the second object: make it the one in hand and pull it away with Grab.
click 1371 870
key 8
drag 800 420 800 330 14
pause 0.8
move 1300 500
shot split_2_pulled
