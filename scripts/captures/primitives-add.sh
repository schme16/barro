# Adding a shape to a scene: Shift+A with the pointer over the model opens the list of shapes at the pointer; a pick stands the shape on the
# surface under it as a new object (and the popover has its settings). Positions are for a 1600 x 1000 screen.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2.5
move 800 420
pause 0.4
key shift+a
pause 0.6
shot add_0_menu
click 842 536
pause 2
shot add_1_capsule
# A stroke on it makes it clay and closes the popover; then the Objects panel lists both.
drag 700 700 760 640 10
pause 0.8
shot add_2_clay
# Shift+A again, and the replace list.
move 900 300
key shift+a
pause 0.5
click 1013 572
pause 0.8
shot add_3_replace
# Pick Torus from the replace list: the capsule in hand becomes a torus (live, with its popover); Ctrl+Z then brings the capsule back.
click 940 753
pause 2
shot add_4_replaced
key ctrl+z
pause 1.5
shot add_5_undone
