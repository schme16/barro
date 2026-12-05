# The Pen button's popover with a pretend pen in it, for a look at the curve editor and the pen check:
#   BARRO_PEN_DEMO=1 BARRO_PEN_OPEN=1 BARRO_PEN_STRENGTH=soft BARRO_PEN_SIZE=s-curve \
#     BIN=target/release/barro scripts/capture.sh scripts/captures/pen-popover.sh
# (BARRO_PEN_DEMO sweeps a pretend pen's pressure and lean; the two presets bend the curves.)
pause 2
shot pen_popover
