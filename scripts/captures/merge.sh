# Merge: the head and the hat picked with Ctrl, merged into one mesh (each source its own face set, so the tint tells them apart), then undone with
# Ctrl+Z. The same scene as folders.sh:
#   BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/merge.sh /tmp/snowarm.barro
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 3
# The head and the hat picked, then merged into one mesh.
click 1240 778
xdotool keydown ctrl
click 1240 807
xdotool keyup ctrl
pause 0.4
move 1100 300
shot m_0_before
click 1302 911
pause 2.5
move 1100 300
shot m_1_after
key ctrl+z
pause 1.5
move 1100 300
shot m_2_undone
