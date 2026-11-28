# Face sets: paint four sets with the Face set brush (BARRO_TOOL="face set" BARRO_LEVEL=7), see the tint in two looks, isolate one
# from its right-click menu, mask one, then cut one off from the Masking menu, mask the rest and pull the piece away with Grab.
# Each step is a shot. The menu positions are for a 1600 x 1000 screen.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
key x
pause 0.3
shot fs_0_plain

# Four sets: the brush a little bigger, a smear for each, and New set (in the panel) between them.
for i in 1 2 3 4; do key bracketright; done
drag 690 430 760 470 12
click 127 601
drag 890 430 950 480 12
click 127 601
for i in 1 2 3; do key bracketleft; done
drag 720 640 760 650 8
click 127 601
drag 880 640 920 625 8
pause 0.5
pause 0.3
shot fs_1_painted

# The same in another look (M steps through them).
key m
key m
key m
pause 0.5
shot fs_2_other_look
for i in 1 2 3 4; do key m; done
pause 0.3

# Right click a patch: its menu, and Isolate.
xdotool mousemove 920 455 click 3
pause 0.6
shot fs_3_menu
click 950 597
pause 0.6
shot fs_4_isolate
key alt+h
pause 0.5

# Mask a set from its menu (Mask it), then clear the mask.
xdotool mousemove 725 450 click 3
pause 0.6
click 755 628
pause 0.6
shot fs_5_mask_set
key ctrl+shift+i
pause 0.4

# Cut set 3 off (Masking menu: pick the set, Split off), mask the rest, and pull the piece away with Grab.
click 152 26
pause 0.6
click 178 675
click 478 739
pause 2
click 152 26
pause 0.6
shot fs_6_menu_after_split
click 305 739
pause 0.8
key 8
for i in 1 2 3 4 5; do key bracketright; done
drag 740 645 600 800 15
pause 0.8
shot fs_7_piece_pulled
