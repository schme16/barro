# Plate: a split figure laid on its cut faces and packed on the printer's plate, the plates drawn on the floor.
#   BARRO_FIGURE=male BARRO_FIGURE_MM=300 BARRO_SYM=off BARRO_PRINTFIT=120x120x150+plan+go+nospread BARRO_PLATE=elegoo+go WAIT=25 BIN=target/release/barro scripts/capture.sh scripts/captures/print-plate.sh
# BARRO_PLATE: a word of a printer's name (or 220x220), largest, spacing5, go (lays out once there are parts).
# The Split to fit panel is shut first (it sits where the Plate panel does).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-plate}
pause ${WAIT:-12}
click 1567 79
move 1500 950
pause ${WAIT2:-4}
shot "$N"
