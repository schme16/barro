# Working across objects: each has its own undo. Pick the head, raise a bump on it, make the body the one in hand and undo (nothing
# of the body's to undo, so the head keeps its bump), then back to the head and undo (the bump goes). Then duplicate, delete and bring back.
# BARRO_SYM=off scripts/capture.sh scripts/captures/objects-work.sh /tmp/snow.barro (see objects.sh for the file). Positions: 1600 x 1000.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
# The head, in hand, and a stroke across it.
click 1371 841
for i in 1 2 3; do drag 760 380 840 420 10; done
move 1300 500
pause 0.5
shot work_0_bump
# The body in hand; undo does nothing to the head.
click 1371 812
key ctrl+z
move 1300 500
pause 0.5
shot work_1_body_undo
# The head again, undo takes the bump away.
click 1371 841
key ctrl+z
key ctrl+z
key ctrl+z
move 1300 500
pause 0.5
shot work_2_head_undo
# Duplicate the head (the panel's button), then delete it and bring it back.
click 1446 912
pause 1
shot work_3_duplicate
click 1523 912
pause 0.5
shot work_4_deleted
