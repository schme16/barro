# Polish or crease along a face set's border, and the Face set border auto-mask. Run with the Face set brush picked and a model fine
# enough to show the jags:
#   BARRO_TOOL="face set" BARRO_LEVEL=8 BIN=target/release/barro scripts/capture.sh scripts/captures/setborder.sh
# Come in on the front of the ball, so the jags of an edge are a few points wide.
move 800 525
for i in 1 2 3 4 5; do xdotool click 4; sleep 0.3; done
pause 0.8
key x
# (X is the mirror plane, on at the start: off, so only the one border is worked.)
# A wobbly stripe across it, painted as set 1 with a jittery hand.
for i in 1 2 3; do key bracketright; done
move 330 520
xdotool mousedown 1
for i in $(seq 1 90); do
    xdotool mousemove $(( 330 + i * 12 )) $(( 520 + (i % 2) * 14 - 7 + (i * 7) % 13 - 6 )); sleep 0.02
done
xdotool mouseup 1
move 1250 120
pause 1
shot sb_0_before
# Polish moves points along the surface, so only the mesh shows it: W puts the wireframe over the tint.
key w
pause 0.8
shot sb_0w_before

# Masking > Polish border...: the live preview, with the sliders at their start.
click 152 26
pause 0.5
click 500 739
pause 1
move 1250 120
pause 0.4
shot sb_1w_polished
key w
pause 0.8
shot sb_1_polished
# Cancel puts every point back.
click 1345 429
pause 0.6
shot sb_2_cancelled

# Masking > Crease border...: the groove, then kept as one undo step, then undone.
click 152 26
pause 0.5
click 606 739
pause 1
move 1250 120
pause 0.4
shot sb_3_creased
click 1278 465
pause 0.6
move 1250 120
shot sb_4_kept
key ctrl+z
pause 0.8
shot sb_5_undone

# The Auto-mask menu's Face set border (a pill shows while it is on). Draw strokes go from inside the set up across its top border:
# the left one with it off, the right one with it on, and the second stays inside the set.
key 1
pause 0.3
for pass in 1 2 3; do
    drag 520 520 520 330 14
    drag 520 330 520 520 14
done
pause 0.4
shot sb_6_stroke_off
click 238 26
pause 0.6
shot sb_7_auto_menu
click 278 135
pause 0.4
key Escape
pause 0.3
for pass in 1 2 3; do
    drag 1000 520 1000 330 14
    drag 1000 330 1000 520 14
done
move 1250 120
pause 0.8
shot sb_8_stroke_on
