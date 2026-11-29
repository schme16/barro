# The fade of a reference picture as the camera turns, in a video: it opens looking from the front (BARRO_REFS_SNAP=front), turns slowly away
# and back.
#   BARRO_SHAPE=Male BARRO_REFS_SNAP=front BARRO_REFS=front:$REFDIR/front.png BIN=target/release/barro scripts/capture.sh scripts/captures/refs-fade.sh
pause 3
record refs-fade
pause 0.8
drag 1100 700 1190 700 90
pause 0.6
drag 1190 700 1100 700 90
pause 0.8
stop_record
