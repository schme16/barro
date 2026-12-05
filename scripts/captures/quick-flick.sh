# A flick pick on the quick menu, recorded: a stroke, then hold ` and flick down-left (Undo) so it goes, then hold ` and flick up-right (Clay).
#
#   BARRO_SCALE=1.5 SCALE=1.5 SIZE=1280x800 OUT=target/captures/quick BIN=target/release/barro scripts/capture.sh scripts/captures/quick-flick.sh
W=${SIZE%x*}; H=${SIZE#*x}; S=${SCALE:-1}
px() { awk -v v="$1" -v s="$S" 'BEGIN{printf "%d", v*s}'; }
MX=$(( W / 2 )); MY=$(( H / 2 + 30 ))
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
record flick
pause 0.6
drag $(( MX - $(px 70) )) $(( MY - $(px 30) )) $(( MX + $(px 80) )) $(( MY + $(px 40) )) 30
pause 0.8
move $MX $MY
pause 0.4
xdotool keydown grave
pause 0.7
# Down and to the left: Undo.
xdotool mousemove $(( MX - $(px 36) )) $(( MY + $(px 62) ))
pause 0.7
xdotool keyup grave
pause 1.2
xdotool keydown grave
pause 0.7
# Up and to the right: Clay.
xdotool mousemove $(( MX + $(px 36) )) $(( MY - $(px 62) ))
pause 0.7
xdotool keyup grave
pause 1.2
stop_record
