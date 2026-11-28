# The corner silhouette: horns pulled out of the sphere, then close up, then turned to a side, then the whole corner layout
# (pills, brush panel, gizmo, silhouette and the updater's popup). Run it with the corner on and Grab picked:
#   scripts/mock-release.py --rate 6 &
#   BARRO_SYM=off BARRO_LOOK=studio+corner BARRO_TOOL=grab BARRO_UPDATE_URL=http://127.0.0.1:8765/latest BARRO_UPDATE_TARGET=/tmp/barro-copy BIN=target/release/barro scripts/capture.sh scripts/captures/corner.sh
# Positions are for 1600 x 1000. The update question is up by 8 seconds, so the last shot has to wait for it.
pause 1
move 1000 900
shot corner-start
# Out a little first, and a big brush, so the horns have room and read in the silhouette.
xdotool mousemove 800 520
xdotool click --repeat 2 --delay 80 5
for _ in 1 2 3 4; do key bracketright; done
drag 800 385 800 170 30
drag 690 430 470 330 30
drag 910 440 1130 380 30
drag 700 640 540 760 30
move 1000 900
pause 0.5
shot corner-horns
# Close up on the model: the box on the silhouette shrinks to what's in view.
xdotool mousemove 800 520
xdotool click --repeat 3 --delay 80 4
pause 0.8
shot corner-closeup
# Round to the right side by the gizmo: the silhouette turns with it.
click 1568 114
pause 0.8
shot corner-right
# The layout shot: the symmetry pill, brush panel, gizmo and silhouette, with the updater's question below them.
key x
move 1000 900
pause 6
shot corner-layout
# The View menu with the corner's entry, and the saved views menu with its rename button.
click 460 25
pause 0.5
shot view-menu
click 497 545
pause 0.5
shot saved-menu
