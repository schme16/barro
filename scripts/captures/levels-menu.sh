# The Levels menu on a model with four levels (the top one made with Simple subdivide), stepped down to the
# third, then Delete higher levels. Run it with BARRO_LEVEL=4 and BIN=target/release/barro.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
for n in 1 2; do key ctrl+d; pause 5; done
key ctrl+shift+d
pause 5
key shift+d
pause 6
shot levels_before_delete
click 325 26
pause 0.8
shot levels_menu_open
# Hover Delete lower levels, for what it says.
move 380 289
pause 1.5
shot levels_menu_tip_below
move 380 253
pause 1.5
shot levels_menu_tip_above
click 380 253
pause 5
shot levels_after_delete_higher
click 325 26
pause 0.8
shot levels_menu_after_delete
