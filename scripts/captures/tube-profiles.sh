# Tube profiles: three tubes drawn in the air to the left of the sphere, round, flat (turned a little) and square, then a star, each made
# into clay and seen solid, with the camera turned a little so the ends and the cross sections show.
#   BIN=target/release/barro BARRO_LEVEL=6 BARRO_SYM=off scripts/capture.sh scripts/captures/tube-profiles.sh
path() {
    local px=$1 py=$2 x y n i
    shift 2
    move "$px" "$py"; xdotool mousedown 1
    while [ $# -ge 2 ]; do
        x=$1; y=$2; shift 2; n=12
        for i in $(seq 1 $n); do xdotool mousemove $(( px + (x - px) * i / n )) $(( py + (y - py) * i / n )); sleep 0.02; done
        px=$x; py=$y
    done
    xdotool mouseup 1; sleep 0.4
}
make() { click 1290 573; pause 3; }
# One tube from four clicks; the first argument is the profile button's x, the second how far down its clicks go.
tube() {
    local profile=$1 dy=$2
    key u
    pause 0.5
    click 1358 355
    click "$profile" 431
    click 1360 283
    click 300 $(( 200 + dy ))
    click 380 $(( 150 + dy ))
    click 460 $(( 250 + dy ))
    click 540 $(( 180 + dy ))
    pause 1.5
}
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
tube 1328 0
make
shot profiles_1_round
tube 1458 190
# Turn the flat one a quarter about its curve, with the last point picked.
click 540 $(( 180 + 190 ))
click 1349 319
pause 1
make
shot profiles_2_flat
tube 1398 380
make
tube 1510 570
make
pause 1
shot profiles_3_all
