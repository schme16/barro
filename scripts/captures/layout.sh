# The screen's layout for pen displays, in both hands: the panels as they dock, and the quick menu open and flicked.
#
#   BARRO_SCALE=1.5 BARRO_HAND=left SIZE=1280x800 OUT=target/captures/pen-left BIN=target/release/barro \
#       scripts/capture.sh scripts/captures/layout.sh
#
# SCALE (default 1) must match BARRO_SCALE, since the clicks are in screen pixels. At 1280 x 800 and 1.5 the window is 853 x 533 points, so the panels
# fold to the rail; at 1920 x 1080 and 2560 x 1440 they dock in two columns on the side away from the pen hand. FLICK=1 records the flick pick.
W=${SIZE%x*}; H=${SIZE#*x}; S=${SCALE:-1}; LEFT=${BARRO_HAND:-right}
px() { awk -v v="$1" -v s="$S" 'BEGIN{printf "%d", v*s}'; }
if [ "$LEFT" = left ]; then X() { echo $(( W - $(px $1) )); }; else X() { px "$1"; }; fi
compact=$(awk -v w="$W" -v h="$H" -v s="$S" 'BEGIN{print (w/s<1000 || h/s<640) ? 1 : 0}')
MX=$(( W / 2 )); MY=$(( H / 2 + 30 ))
if [ "$compact" = 1 ]; then
    # The rail: Brushes, Falloff, Objects, Layers, Pictures, History, then Quick. Open the brushes, then put them away for the objects.
    shot rail
    click $(X 44) $(px 100)
    pause 0.4
    shot brushes
    click $(X 44) $(px 100)
    click $(X 44) $(px 226)
    pause 0.4
    shot objects
    click $(X 44) $(px 226)
else
    click $(X 330) $(( H - $(px 52) ))
    pause 0.4
    shot panels
fi
# No window manager, so the window is given keyboard focus before a key is held.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
move $MX $MY
pause 0.3
xdotool keydown grave
pause 0.5
shot radial
# Flick up and to the right: Clay (the second place from the top).
xdotool mousemove $(( MX + $(px 40) )) $(( MY - $(px 70) ))
pause 0.4
shot radial-flick
xdotool keyup grave
pause 0.5
shot picked
