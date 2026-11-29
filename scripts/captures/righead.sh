# The head: drag it across and it turns; down and it nods. Run with BARRO_FIGURE=male BARRO_RIGIT=1.
pause 6
shot righead_0_rest
record righead
drag 797 215 845 215 30
pause 1.5
shot righead_1_turned
drag 845 215 845 260 20
pause 1.5
shot righead_2_nodded
stop_record
