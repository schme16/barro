# Tube > Clump of hair: three strokes dragged down the ball at a middling radius, each made clay and joined. Positions are for a 1600 x 1000 screen.
#   BARRO_LEVEL=6 BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/clump.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
for i in 0 1 2; do
  key u
  pause 0.6
  if [ $i = 0 ]; then click 987 575; pause 0.4; drag 1037 283 1040 283 10; pause 0.4; shot cl3_panel; fi
  drag $((560 + i * 70)) 360 $((600 + i * 70)) 560 30
  pause 1
  if [ $i = 0 ]; then shot cl3_curve; fi
  click 954 922
  pause 2
done
move 1500 900
pause 1
shot cl3_done
