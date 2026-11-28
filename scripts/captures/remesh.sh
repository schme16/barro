# The voxel remesh: a lumpy, masked sphere; V held and dragged shows the voxel grid on the clay at two sizes; Ctrl+R remeshes
# at each; the mask comes across. Run with BARRO_LEVEL=7 and BIN=target/release/barro.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
# Some lumps: Draw strokes across the sphere, one inverted (Alt) so it dips.
drag 560 420 1040 420 30
drag 600 560 1000 620 30
xdotool keydown alt
drag 700 500 900 500 20
xdotool keyup alt
# A mask patch, Ctrl+drag.
xdotool keydown ctrl
drag 760 330 860 330 12
drag 860 380 760 380 12
xdotool keyup ctrl
pause 0.5
key w
shot remesh_before_wire
key w
shot remesh_before
# V held: the grid at the starting size, then bigger as the pointer drags right.
xdotool keydown v
move 640 600
pause 0.5
shot remesh_grid_start
xdotool mousedown 1
for i in $(seq 1 25); do xdotool mousemove $((640 + i * 9)) 600; sleep 0.02; done
xdotool mouseup 1
pause 0.5
shot remesh_grid_size_a
xdotool keyup v
pause 0.3
shot remesh_grid_released
# Remesh at that size (Ctrl+R), wait for the worker and the card.
key ctrl+r
pause 4
shot remesh_after_a
key w
pause 0.5
shot remesh_after_a_wire
key w
# Undo it, so the finer size starts from the same model, then V held, drag left, Ctrl+R.
key ctrl+z
pause 4
xdotool keydown v
move 1000 600
xdotool mousedown 1
for i in $(seq 1 25); do xdotool mousemove $((1000 - i * 9)) 600; sleep 0.02; done
xdotool mouseup 1
pause 0.5
shot remesh_grid_size_b
xdotool keyup v
key ctrl+r
pause 5
shot remesh_after_b
key w
pause 0.5
shot remesh_after_b_wire
