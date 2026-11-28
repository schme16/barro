# A model with holes in it (an OBJ that isn't watertight), remeshed: the holes should come out closed.
# Give it the file, and say which sign to use to compare (the nearest normal leaves them open):
#   BARRO_REMESH_SIGN=local scripts/capture.sh scripts/captures/remesh-holes.sh holed.obj
#   scripts/capture.sh scripts/captures/remesh-holes.sh holed.obj
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
shot holes_input
key ctrl+r
pause 8
shot holes_remeshed
key w
pause 0.6
shot holes_remeshed_wire
