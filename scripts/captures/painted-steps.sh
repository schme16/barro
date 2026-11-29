# A painted model through a level step and a split off, both keeping the painting (task 116). Needs a painted file, the painted look and the Face set brush:
#   BIN=target/release/barro BARRO_SKIN=<a painted .glb> BARRO_LOOK=painted BARRO_LEVEL=6 BARRO_TOOL="face set" scripts/capture.sh scripts/captures/painted-steps.sh
# Shots: the model as it opens, after Subdivide (Ctrl+D) and a step down (Shift+D), then a face set painted, the painting question when it is split off
# (File > Masking, as `facesets.sh`), the piece pulled away. The menu and button positions are for a 1600 x 1000 screen.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 8
key x
pause 0.5
shot ps_0_opened
key ctrl+d
pause 8
shot ps_1_subdivided
key shift+d
pause 5
shot ps_2_down
# One set: New set, then a stroke of the Face set brush across the sphere, and its right click menu.
click 150 834
pause 0.5
for i in 1 2 3 4; do key bracketright; done
drag 700 450 860 470 14
drag 700 500 860 520 14
pause 0.5
shot ps_3_set
xdotool mousemove 780 480 click 3
pause 0.8
shot ps_4_menu
click 857 874
pause 1
shot ps_5_question
click 660 557
pause 1
shot ps_6_question
click 667 584
pause 4
shot ps_7_split
# The two parts one at a time: the model without the piece, and the piece alone.
click 231 808
pause 1.5
shot ps_8_piece_alone
click 231 808
click 231 837
pause 1.5
shot ps_9_rest_alone
