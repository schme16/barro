# Ctrl+drag paints a mask across the sphere, then a plain Draw stroke crosses it: the masked
# clay stays flat, the rest builds up. Pick the mask's look with BARRO_MASK_LOOK=0, 1 or 2.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
xdotool keydown ctrl
drag 640 470 960 440 30
drag 960 520 640 550 30
xdotool keyup ctrl
pause 0.5
shot mask_painted
xdotool keydown alt
drag 700 440 780 440 10
xdotool keyup alt
drag 800 330 800 720 40
pause 0.5
shot mask_then_draw
