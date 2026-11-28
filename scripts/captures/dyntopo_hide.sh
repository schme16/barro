# Dynamic topology with part of the model hidden: hide the right half with H and a box, then Draw strokes across the edge of
# what's hidden. The detail comes only where the clay is shown; the hidden half keeps the triangles it had.
#
#   BARRO_DYNTOPO=20 BARRO_LEVEL=4 BARRO_LOOK=studio+wire BARRO_SYM=off BIN=target/release/barro OUT=target/captures/dt_hide \
#     scripts/capture.sh scripts/captures/dyntopo_hide.sh
#
# The shots: the sphere, half hidden, a stroke across the edge of the hidden half, a second down along it, then everything shown.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
xdotool keydown h
drag 800 250 1100 750 15
xdotool keyup h
pause 0.5
shot dthide_0_half_hidden
drag 600 480 950 470 60
pause 0.4
shot dthide_1_stroke_across
drag 790 330 790 700 70
pause 0.4
shot dthide_2_stroke_along
key alt+h
pause 0.6
shot dthide_3_all_shown
true
