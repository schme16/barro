# The Blender round trip, for the look: Suzanne is sent from Blender (in the background) to this Barro, sculpted with a few strokes, sent back from File,
# and brought back in Blender with the shape key on. Shots: the model as it opens, the File menu with its new entry, the sculpt, and Blender's before and after.
#   BIN=target/release/barro NAME=blender scripts/capture.sh scripts/captures/blender.sh
BLENDER=${BLENDER:-/mnt/109313D2109313D2/lutris-applications/blender/blender}
HERE=$(cd "$(dirname "$STEPS")" && pwd)
N=${NAME:-blender}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
export BARRO_CONFIG_DIR
timeout 120 "$BLENDER" -b --factory-startup -P "$HERE/blender/send.py" -- "$OUT" 2>&1 | grep -i "error\|sent\|Traceback" || true
pause 6
move 1500 950
shot "${N}_opened"
# The number pad's 1 looks at it from the front, which is where Suzanne's face is.
key KP_1
pause 1.5
shot "${N}_front"
# A few strokes across the forehead, all on the model so none of them turns the view.
drag 740 365 860 365 25
drag 715 400 885 400 25
drag 740 435 860 435 25
pause 1
shot "${N}_sculpted"
click 86 25
pause 0.6
shot "${N}_menu"
# The entry is under Open recent; its place is read from the shot rather than guessed, so click by the text if it's moved.
click ${SEND_X:-100} ${SEND_Y:-130}
pause 2
shot "${N}_sent"
ls -la "$(ls -t /tmp/barro-bridge/*-back.glb | head -1)"
timeout 120 "$BLENDER" -b "$OUT/suzanne.blend" -P "$HERE/blender/bring.py" -- "$OUT" 2>&1 | grep -i "error\|barro\|finished\|cancelled\|Traceback" || true
