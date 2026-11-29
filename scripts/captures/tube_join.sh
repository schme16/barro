# A tube drawn over the sphere and joined to it, exactly and then with the smooth blend (set JOIN_BLEND=1 for the blend).
# Positions are for 1600 x 1000:  BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/tube_join.sh
pause 2
key u
pause 0.5
click 1340 391
click 1366 283
click 700 500
click 800 420
click 900 500
click 800 600
pause 1
shot join_0_drawn
click 1258 679
# The join brings a Blend the seam box with it, and the Make button moves down.
if [ -n "${JOIN_BLEND:-}" ]; then click 1258 715; pause 0.5; fi
shot join_1_panel
click 1300 757
pause 6
shot join_2_done
key w
pause 1
shot join_3_wire
