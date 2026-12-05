# Mirror, picks and folders in the Objects panel. Make the scene (a snowman with an arm off to one side) with
#   BARRO_WRITE_SCENE_ARM=1 BARRO_WRITE_SCENE=/tmp/snowarm.barro BARRO_BENCH=7 cargo test --release write_a_scene_project -- --ignored
# and give it as the argument: BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/folders.sh /tmp/snowarm.barro
# The arm is mirrored across the scene's X plane, the head and hat are picked with Ctrl, put in a folder and the folder named, closed, hidden with
# its eye, and the folder undone with Ctrl+Z. Positions are for a 1600 x 1000 screen: the panel's buttons are at y 877 and 911 (Mirror at x 1237,
# Merge 1302, Folder 1370), and its rows sit 29 up from the bottom for each row there is.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 3
shot a_0_before
click 1240 836
pause 0.5
click 1237 911
pause 0.6
click 1221 664
pause 2
move 1100 300
shot a_1_mirror
# Pick the head and the hat with Ctrl, put them in a folder and name it.
click 1240 749
xdotool keydown ctrl
click 1240 778
xdotool keyup ctrl
pause 0.4
shot a_2_picked
click 1370 911
pause 0.6
shot a_3_naming
xdotool type --delay 40 "Snowman top"
key Return
pause 0.6
move 1100 300
shot a_4_folder
# Close the folder, then hide it with its eye: both objects go at once.
click 1270 720
pause 0.5
move 1100 300
shot a_5_closed
click 1218 778
pause 0.6
move 1100 300
shot a_6_hidden
click 1218 778
# Undo is one step: the folder goes and the panel is as it was.
click 1100 300
key ctrl+z
pause 0.8
move 1100 300
shot a_7_undone
