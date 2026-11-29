# The guided way: Place it by hand, then click the head, a hand and a foot, and the rest is placed. Run with BARRO_FIGURE=male BARRO_TOOL=rig.
pause 3
shot rigguided_0_start
record rigguided
click 1313 176
pause 0.6
shot rigguided_1_head
click 795 232
pause 0.6
shot rigguided_2_hand
click 930 590
pause 0.6
shot rigguided_3_foot
click 870 835
pause 4
shot rigguided_4_placed
drag 930 590 880 330 30
pause 1.5
shot rigguided_5_hand_up
stop_record
