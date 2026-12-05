# Sculpt layers: opens the Layers panel, adds a layer, draws on it, and shows it at 0, 50, 100 and 200 per cent.
#   BIN=target/release/barro BARRO_LEVEL=6 scripts/capture.sh scripts/captures/layers.sh
# The positions are for the 1600x1000 window: the panel floats at the bottom right above the Objects panel.
pause 2
click 1490 905
pause 0.4
click 1321 891
pause 0.4
shot layers-2-added
key 1
for y in 420 470 520 570 620; do drag 640 $y 960 $((y+25)) 24; done
pause 0.5
shot layers-3-drawn
# The layer's strength at 0, 50, 100 and 200 per cent: a click on its slider (the bar runs from 0 at x 1412 to 200 at x 1498).
for pair in "0 1409" "50 1433" "100 1455" "200 1501"; do
    set -- $pair
    click $2 822
    pause 1.6
    shot layers-pct-$1
done
# Dragging the strength across its whole range and back, in a video.
click 1455 822
pause 1
record layers-drag
drag 1455 822 1409 822 30
drag 1409 822 1501 822 60
drag 1501 822 1455 822 40
pause 1
stop_record
