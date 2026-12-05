# The pose library: Rig it, then Sit, Walk, Run, Wave, Point, Crouch and Stand from the panel, a pause between. Run with BARRO_TOOL=rig BARRO_FIGURE=male.
pause 2
click 1297 140
pause 2.5
record rigposes
for at in "1333 245" "1383 245" "1437 245" "1277 281" "1338 281" "1404 281" "1278 245"; do
    click $at
    pause 2.2
done
click 1279 317
pause 2
stop_record
