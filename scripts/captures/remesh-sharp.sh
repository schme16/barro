# Keep sharp edges (task 159): a cube remeshed at a coarse voxel, once without and once with the box ticked (BARRO_REMESH_SHARP=1). PFX names the shots:
#   PFX=soft BIN=target/release/barro scripts/capture.sh scripts/captures/remesh-sharp.sh cube.obj
#   PFX=sharp BARRO_REMESH_SHARP=1 BIN=target/release/barro scripts/capture.sh scripts/captures/remesh-sharp.sh cube.obj
# Give it a cube turned to three quarters in the file (a drag to turn the view comes before the file is in and is undone by it). The voxel made bigger with V held, then Ctrl+R and the wireframe.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-remesh}
pause 4
xdotool keydown v
move 640 600
xdotool mousedown 1
for i in $(seq 1 20); do xdotool mousemove $((640 + i * 9)) 600; sleep 0.02; done
xdotool mouseup 1
xdotool keyup v
pause 0.3
key ctrl+r
pause 5
shot ${PFX}_after
key w
pause 0.5
shot ${PFX}_wire
