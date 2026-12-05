# Split to fit: the plan on the model (tinted parts, numbers, cut planes), and the split done.
#   BARRO_FIGURE=male BARRO_FIGURE_MM=300 BARRO_PRINTFIT=120x120x150+plan BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-fit.sh
#   ... BARRO_PRINTFIT=120x120x150+plan+go NAME=printfit_split ...   (splits by itself once planned, the parts spread apart)
# BARRO_PRINTFIT: WxDxH in millimetres, turn, raised, nolabels, nothin, noborders, nosmall, nospread, plan (by itself after a moment), go (and split).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-printfit}
pause ${WAIT:-3}
move 1500 950
pause ${WAIT2:-14}
move 1500 950
shot "$N"
