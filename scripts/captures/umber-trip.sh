# The whole trip to Umber and back, for the look: the figure is sent as a lighter copy (Umber's program is a stand-in), Umber's own export of that file (made
# beforehand, see below) is dropped into the hand-off folder as if it had just been written, the offer shows at the bottom, and **Bring it back** lays it on the sculpt.
#
# Umber's export is made by its bench on the sent file, under a second Xvfb (the bench opens the model, paints it, and its last step is Export to Godot):
#   TMPDIR=<tmp> UMBER_CONFIG_DIR=<cfg> UMBER_BENCH=<out.json> xvfb-run -a umber <hand-off folder>/sent/<name>.glb     (copy <tmp>/umber-bench-*/export/ out before it ends)
# then:
#   UMBER_EXPORT_FROM=<that export folder> UMBER_EXECUTABLE=$PWD/scripts/captures/umber/fake-umber.sh BIN=target/release/barro BARRO_FIGURE=child NAME=trip \
#     scripts/capture.sh scripts/captures/umber-trip.sh
N=${NAME:-trip}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 3
shot "${N}_before"
click 86 25
pause 0.6
click 126 291
pause 1
click 614 494
pause 0.5
click 663 656
pause 6
click 626 562
pause 1
# Umber has exported: its files appear in the hand-off folder
folder=$(ls -d "$BARRO_CONFIG_DIR"/umber/*/ | head -1)
mkdir -p "$folder/painted"
cp -r "$UMBER_EXPORT_FROM"/. "$folder/painted/"
pause 5
shot "${N}_offer"
click ${OFFER_X:-753} ${OFFER_Y:-892}
pause 10
shot "${N}_after"
# Undo takes the painting off again, with nothing else moved.
key ctrl+z
pause 4
shot "${N}_undone"
