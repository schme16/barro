# How it stands: overhangs and a better way up (FDM), islands and suction cups (resin), painted on the figure with the Print check beside it.
#   BARRO_FIGURE=male BARRO_FIGURE_MM=300 BARRO_SYM=off BARRO_ORIENT=fdm+over+angle45 BIN=target/release/barro scripts/capture.sh scripts/captures/print-orient.sh
#   ... BARRO_ORIENT=fdm+tilt90+over+search NAME=orient_search ...   (lies the figure on its back, tints, and tries turns)
#   ... BARRO_ORIENT=resin+layers+step=islands NAME=orient_islands ...   (BARRO_ORIENT: fdm, resin, over, search, layers, step, step=islands, step=cups, angle45, tilt90, turn1)
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-orient}
pause ${WAIT:-10}
move 1500 950
pause ${WAIT2:-4}
shot "$N"
