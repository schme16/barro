# The Symmetry and Menu menus open, for the room round their buttons. Positions are for 1600 x 1000:
#   scripts/capture.sh scripts/captures/menus.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
click 490 32
pause 1
shot menus_symmetry
key Escape
pause 0.5
click 50 32
pause 1
shot menus_menu
