# Hiding parts of the model: hold H and drag a box, Shift+H and draw a lasso, hide what's masked, swap, grow, shrink and show all.
# Each step is a shot; the pill at the top left of the view says how much is hidden.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
shot hide_0_whole

# A box with H held.
xdotool keydown h
drag 700 380 930 560 15
xdotool keyup h
pause 0.5
shot hide_1_box

# Alt+H shows it all.
key alt+h
pause 0.5
shot hide_2_show_all

# A lasso with Shift+H held: a rough triangle.
xdotool keydown shift keydown h
xdotool mousemove 650 400 mousedown 1
for p in "800 380" "950 430" "900 560" "760 620" "680 520" "650 400"; do
    set -- $p
    xdotool mousemove "$1" "$2"
    sleep 0.1
done
xdotool mouseup 1
xdotool keyup h keyup shift
pause 0.5
shot hide_3_lasso
key alt+h
pause 0.3

# Mask a patch (Ctrl+drag), then hide what's masked (Ctrl+H) and what isn't (Ctrl+Shift+H).
xdotool keydown ctrl
drag 640 470 960 440 30
drag 960 520 640 550 30
xdotool keyup ctrl
pause 0.3
key ctrl+h
pause 0.5
shot hide_4_masked
key alt+h
pause 0.3
key ctrl+shift+h
pause 0.5
shot hide_5_unmasked

# The menu's whole-model operations on a boxed hole: swap what's hidden, then grow and shrink what's shown.
key alt+h
key ctrl+shift+i
pause 0.3
xdotool keydown h
drag 700 380 930 560 15
xdotool keyup h
pause 0.5
shot hide_6_hole
click 152 26
pause 0.5
click 363 493
pause 0.8
shot hide_7_swapped
click 152 26
pause 0.5
click 363 493
pause 0.5
click 152 26
pause 0.5
click 163 529
pause 0.8
shot hide_8_grown
click 152 26
pause 0.5
click 255 529
pause 0.5
click 152 26
pause 0.5
click 255 529
pause 0.8
shot hide_9_shrunk
