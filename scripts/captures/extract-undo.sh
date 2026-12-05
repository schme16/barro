# Mask extract's Make it is one undo step: mask a band, extract it, then undo (the shell goes) and redo (it comes back), a shot at each stop.
#   BARRO_LEVEL=7 BARRO_SYM=off scripts/capture.sh scripts/captures/extract-undo.sh
# MAKE_X / MAKE_Y are where the panel's Make it button is (they move when the panel gains a row).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
N=${NAME:-extract_undo}
xdotool keydown ctrl
drag 640 470 960 440 30
drag 960 520 640 550 30
xdotool keyup ctrl
pause 0.5
click 185 25
pause 0.8
click 475 197
pause 3
shot "${N}_0_panel"
click "${MAKE_X:-1256}" "${MAKE_Y:-525}"
pause 3
move 1400 700
shot "${N}_1_made"
key ctrl+z
pause 2
shot "${N}_2_undone"
key ctrl+shift+z
pause 2
shot "${N}_3_redone"
