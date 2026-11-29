# A horn pulled out of the ball with Snake hook (dynamic topology on), cut from the model with **Cut from the model**, and stamped
# elsewhere with the Stamp brush: pressed, then dragged out bigger and turned. The clicks are at the Tips and stamps panel's places
# in a 1600 x 1000 window.
#   BARRO_DYNTOPO=40 BARRO_LEVEL=7 BARRO_SYM=off BARRO_LOOK=clay BIN=target/release/barro OUT=<dir> scripts/capture.sh scripts/captures/stamps.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
shot stamps_before
# The horn: Snake hook (K), pulled up and out of the right of the ball.
key k
drag 940 450 1010 385 50
pause 1
shot stamps_horn
# The panel, on its Stamps tab, and the cut: the button, then a click where the horn comes out.
click 361 786
pause 0.5
click 290 429
pause 0.5
# A bigger ring first, so the square holds the whole horn.
for i in 1 2 3; do key bracketright; done
click 275 788
move 940 450
pause 0.5
shot stamps_cutting
click 940 450
pause 1
shot stamps_cut
# The Stamp brush is in hand with the cut stamp: pressed, then dragged out bigger and turned.
drag 690 600 780 600 30
drag 690 430 690 340 30
drag 860 610 800 680 30
move 800 800
pause 1
shot stamps_again
true
