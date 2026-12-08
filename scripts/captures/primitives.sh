# A shape made live: open with BARRO_SHAPE=<name> (sphere, "rounded cube", capsule, cylinder, torus, plane, blobs), shoot the popover and the shape,
# change its first slider and shoot again, then sculpt a stroke (which makes it clay and closes the popover):
#   BARRO_SHAPE=torus BIN=target/release/barro scripts/capture.sh scripts/captures/primitives.sh
# Positions are for a 1600 x 1000 screen: the popover hangs at the top left beside the brushes, its first slider at y 121.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2.5
shot prim_0_live
# The first slider, taken to the right and then back to the left (a video of this is the way to see it rebuild as it goes).
[ -n "${VIDEO:-}" ] && record prim_video
drag 330 121 420 121 24
pause 0.8
shot prim_1_bigger
drag 420 121 300 121 30
pause 0.8
shot prim_2_smaller
[ -n "${VIDEO:-}" ] && stop_record
# A stroke across the shape: it is clay from here on, and the popover goes.
drag 800 450 1000 500 14
pause 0.8
shot prim_3_clay
