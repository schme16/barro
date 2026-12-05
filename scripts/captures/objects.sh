# Several objects: open a scene of three (a body, a head and a hat; make one with
#   BARRO_WRITE_SCENE=/tmp/snow.barro BARRO_BENCH=6 cargo test --release write_a_scene_project -- --ignored
# and give it as the argument: BARRO_SYM=off scripts/capture.sh scripts/captures/objects.sh /tmp/snow.barro), then the Objects panel,
# ghosting, solo, lock, hiding and picking with Shift+Alt. Positions are for a 1600 x 1000 screen: the rows of the panel
# are at y 812, 841 and 870, its eye, solo, lock and ghost at x 1339, 1511, 1536 and 1559.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
shot obj_0_scene

# Ghost the head and the hat: faint, desaturated, and out of the brush's reach.
click 1559 841
click 1559 870
move 1300 500
pause 0.5
shot obj_1_ghost
click 1559 841
click 1559 870

# Solo the head: the others are ghosts while it's soloed.
click 1511 841
move 1300 500
pause 0.5
shot obj_2_solo
click 1511 841

# Lock the body, then try a stroke on it: it says why not.
click 1536 812
drag 700 600 900 640 12
pause 0.4
shot obj_3_lock
click 1536 812

# Pick the head from the view with Shift+Alt, then it's the one in hand.
xdotool keydown shift keydown alt
sleep 0.2
click 800 400
xdotool keyup shift keyup alt
move 1300 500
pause 0.5
shot obj_4_pick

# Hide the hat with its eye.
click 1339 870
move 1300 500
pause 0.5
shot obj_5_hidden
click 1339 870

# Fold the panel down to the object in hand.
click 1563 784
move 1300 500
pause 0.5
shot obj_6_folded
