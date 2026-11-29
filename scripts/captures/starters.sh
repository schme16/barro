# A starter figure from the front and from three quarters, tinted by face set and then plain clay.
# Run once for each: BARRO_FIGURE=male BARRO_SYM=off BIN=target/release/barro OUT=/some/dir scripts/capture.sh scripts/captures/starters.sh
pause 3
key KP_1
pause 1
shot front
# Three quarters: orbit with a drag on the empty ground.
drag 300 700 360 680 20
pause 1
shot three_quarter
