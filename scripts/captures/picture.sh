# File > Save a picture and Save a turntable. Run with a model fine enough to sculpt on, the pictures going to a folder:
#   BARRO_LEVEL=7 BARRO_PICTURE_TO=/tmp/pics BIN=target/release/barro scripts/capture.sh scripts/captures/picture.sh
# A few strokes make a lumpy model (ridges and bumps, so there are creases for the light to reach and miss), then the File menu, the
# dialog, a raster picture, a ray-traced one (with its popover mid-way), a transparent one and a short turntable are asked for.
key x
move 800 525
pause 0.5
for i in 1 2 3 4; do key bracketright; done
key 1
# Ridges across the front, side to side and up and down.
for row in 380 450 520 590 660; do drag 560 $row 1040 $(( row + 20 )) 24; done
for col in 620 720 820 920; do drag $col 340 $(( col + 30 )) 720 24; done
# Grooves along some of them, so there are creases for the light to reach and miss.
key c
for pass in 1 2 3; do
    drag 560 450 1040 470 24
    drag 720 340 750 720 24
    drag 920 340 950 720 24
done
# A dent and a bump.
key 4
drag 700 470 700 480 8
drag 900 600 900 610 8
move 1450 120
pause 1
shot pic_0_model
click 87 26
pause 0.5
shot pic_1_file_menu
click 124 339
pause 0.8
shot pic_2_dialog
# 4K as the view draws it.
click 832 443
click 650 707
pause 5
shot pic_3_after_raster
mv "$BARRO_PICTURE_TO/Untitled.png" "$BARRO_PICTURE_TO/raster.png"
# 8K ray-traced (so there is time to catch the popover): the dialog, then the popover as it fills in.
click 87 26
click 124 339
pause 0.5
click 811 479
click 762 663
pause 0.5
shot pic_4_dialog_traced
# (With Samples showing the dialog is a row taller, and Save is lower.)
click 650 725
pause 0.6
move 1450 800
pause 0.5
shot pic_5_popover_early
pause 2.5
shot pic_6_popover_mid
pause 28
shot pic_7_popover_done
mv "$BARRO_PICTURE_TO/Untitled.png" "$BARRO_PICTURE_TO/traced8k.png"
# 4K on nothing.
click 87 26
click 124 339
pause 0.5
click 832 425
click 734 583
click 665 645
click 650 707
pause 5
mv "$BARRO_PICTURE_TO/Untitled.png" "$BARRO_PICTURE_TO/transparent.png"
# The turntable's dialog.
click 87 26
click 124 375
pause 0.6
shot pic_8_turntable_dialog
click 692 475
click 650 675
pause 12
shot pic_9_turntable_done
mv "$BARRO_PICTURE_TO/Untitled turntable.mp4" "$BARRO_PICTURE_TO/turntable.mp4"
