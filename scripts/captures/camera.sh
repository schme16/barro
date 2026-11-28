# The same model through each lens, then the axis gizmo: scripts/capture.sh scripts/captures/camera.sh model.obj
# (BARRO_SYM=off keeps the mirror plane out of the shots). Menu and gizmo positions are for 1600 x 1000.
lens() {   # lens ROW_Y NAME: View > Lens > the item at that height, then close the menu and let the dolly finish
    click 460 25
    pause 0.4
    click 497 431
    pause 0.4
    click 667 "$1"
    pause 0.5
    key Escape
    key Escape
    move 1300 900
    pause 0.6
    shot "$2"
}
pause 1
move 1300 900
shot lens-50
lens 467 lens-35
lens 431 lens-24
lens 539 lens-85
lens 575 lens-135
lens 611 lens-ortho
lens 503 lens-50b
# The gizmo: a click on a dot swings the view there; a click on the side you're on goes to the opposite.
shot gizmo-start
click 1519 122
pause 0.8
shot gizmo-front
click 1568 114
pause 0.8
shot gizmo-right
click 1538 84
pause 0.8
shot gizmo-top
click 1538 114
pause 0.8
shot gizmo-bottom
click 460 25
click 497 515
pause 0.5
shot saved-menu
