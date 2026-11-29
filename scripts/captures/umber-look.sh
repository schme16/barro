# Send to Umber, for the look: the File menu with its two new entries, the dialog for a painted-nowhere figure, and the dialog after a send (Umber's program
# is a stand-in that logs what it was asked, so no second window opens).
#   BIN=target/release/barro BARRO_FIGURE=child NAME=umber scripts/capture.sh scripts/captures/umber-look.sh
HERE=$(cd "$(dirname "$STEPS")" && pwd)
N=${NAME:-umber}
export FAKE_UMBER_LOG="$OUT/fake-umber.log"
rm -f "$FAKE_UMBER_LOG"
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 3
click 86 25
pause 0.6
shot "${N}_menu"
click 126 291
pause 1
shot "${N}_dialog"
click 614 494
pause 0.5
shot "${N}_dialog_copy"
click 663 656
pause 6
shot "${N}_sent"
cat "$FAKE_UMBER_LOG"
find "$BARRO_CONFIG_DIR/umber" -type f | head
