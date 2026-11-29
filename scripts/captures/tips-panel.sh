# The Tips and stamps panel: all the tips, one group, two starred, the search box finding by a word that isn't a name, and the stamps.
# The clicks are at the panel's places in a 1600 x 1000 window.
#   BARRO_LEVEL=5 BARRO_SYM=off BARRO_LOOK=clay BIN=target/release/barro OUT=<dir> scripts/capture.sh scripts/captures/tips-panel.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
click 361 786
pause 1
move 800 300
pause 0.4
shot panel_tips
click 291 480
move 800 300
pause 0.4
shot panel_scales
click 231 455
# Star two of them: hover a tile and click the star in its corner.
move 280 621; pause 0.3
click 291 611
move 322 705; pause 0.3
click 333 695
click 280 455
move 800 300
pause 0.4
shot panel_favourites
click 231 455
click 395 429
xdotool key ctrl+a; xdotool type --delay 40 "lizard"
pause 0.5
move 800 300
pause 0.4
shot panel_search
xdotool key ctrl+a; xdotool key BackSpace
click 290 429
move 800 300
pause 0.5
shot panel_stamps
true
