# Paint (task 152): colour on the clay. Two strokes across the ball, one soft and one at the brush's full strength, then an Alt stroke
# through them that rubs the paint off, and the matcap look of the same. The colour comes from BARRO_PAINT=r,g,b:
#   BARRO_TOOL=paint BARRO_PAINT=200,60,50 BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/paint.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
shot paint_0_clay
for i in 1 2 3 4; do key bracketright; done
drag 600 420 1000 420 40
drag 600 560 1000 600 40
pause 0.6
shot paint_1_painted
xdotool keydown alt
drag 800 340 800 660 40
xdotool keyup alt
pause 0.6
shot paint_2_rubbed
key ctrl+z
pause 0.6
shot paint_3_undone
