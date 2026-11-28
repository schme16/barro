# A project given on the command line, a few strokes, then File > Save: the file keeps a small picture of the view (the `thmb` chunk).
#   VARIANT=1 BIN=target/release/barro XDG_CACHE_HOME=$(mktemp -d) scripts/capture.sh scripts/captures/files-save-thumb.sh model.barro
# VARIANT 1, 2 and 3 turn the model differently and sculpt other places, so three projects look unlike one another in the list.
# XDG_CACHE_HOME keeps the desktop thumbnail it files away from the real cache.
pause 1
case "${VARIANT:-1}" in
    1) drag 250 200 520 330 20 ;;
    2) drag 250 700 520 520 20 ;;
    *) drag 1350 250 1150 400 20 ;;
esac
pause 0.5
case "${VARIANT:-1}" in
    1) drag 650 400 900 450 30; drag 700 560 950 520 30 ;;
    2) drag 600 380 800 600 30; drag 900 420 1000 640 30 ;;
    *) drag 650 330 880 380 30; drag 640 600 900 650 30 ;;
esac
pause 0.5
click 86 26
pause 0.5
click 90 135
pause 4
shot saved
