# Changing a shape's settings while it is live: the rounded cube's rounding and detail dragged back and forth with a video recording.
#   BARRO_SHAPE="rounded cube" BIN=target/release/barro scripts/capture.sh scripts/captures/primitives-video.sh
# Positions are for a 1600 x 1000 screen: the popover's rows are at y 121, 157, 193 (width, height, depth), 228 (rounding) and 264 (detail).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2.5
record prim_live_video
pause 0.6
drag 348 228 398 228 40
pause 0.4
drag 398 228 312 228 60
pause 0.4
drag 312 228 360 228 30
pause 0.5
drag 380 264 330 264 30
pause 0.6
drag 330 264 420 264 40
pause 0.8
stop_record
