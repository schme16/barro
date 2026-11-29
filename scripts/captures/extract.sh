# Mask extract: mask a band across the sphere, open Masking > Extract as a shell..., and shoot the live preview at two thicknesses (from the
# front, then edge-on from the side), then Make it, the finished shell alone (the sphere's eye turned off in the Objects panel) and its rim in
# wireframe. With RECORD=1 it records the thickness slider being dragged to and fro instead (try BARRO_LEVEL=8 for that).
# Positions are for 1600 x 1000:  BARRO_LEVEL=7 BARRO_SYM=off scripts/capture.sh scripts/captures/extract.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 0.5
xdotool keydown ctrl
drag 640 470 960 440 30
drag 960 520 640 550 30
xdotool keyup ctrl
pause 0.5
shot extract_0_masked
# Masking > Extract as a shell... (in the Whole mask row).
click 185 25
pause 0.8
click 475 197
pause 3
shot extract_1_panel
if [ -n "${RECORD:-}" ]; then
    record extract_drag
    # The thickness knob to and fro: the preview follows while it moves.
    drag 1368 319 1330 319 30
    drag 1330 319 1400 319 40
    drag 1400 319 1350 319 30
    pause 1.5
    stop_record
    exit 0
fi
# The thickness slider (the panel is top right): thin, then thick.
click 1345 319
pause 2
shot extract_2_thin
click 1388 319
pause 2
shot extract_3_thick
# Edge-on from the side: the gizmo's X dot swings the view there.
click 1561 121
pause 1.5
shot extract_4_thick_side
click 1345 319
pause 2
shot extract_5_thin_side
click 1388 319
pause 1
# Make it, then turn the sphere's eye off to see the shell alone.
click 1256 501
pause 3
shot extract_6_made_side
click 1338 841
pause 1
shot extract_7_shell_alone_side
# Back to the front (numpad 1), then the wireframe, then in close on the rim.
move 800 650
key KP_1
pause 1.5
shot extract_8_shell_alone_front
key w
pause 1
shot extract_9_wire
xdotool mousemove 640 480
xdotool click --repeat 6 --delay 120 4
pause 1.5
shot extract_10_rim_wire_close
