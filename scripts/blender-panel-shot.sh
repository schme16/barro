#!/bin/bash
# A picture of the add-on's panel in Blender's own window, on a hidden display (software GL, so no GPU and no lock).
#
#   scripts/blender-panel-shot.sh <state> <out.png>      state: none, waiting, new or brought
#
# Blender sets itself up from scripts/captures/blender/gui.py (Suzanne, and what the panel should say about her), the splash is closed, the sidebar is
# pulled wider and its Barro tab is opened. Crop the result to the panel with ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/.."
BLENDER=${BLENDER:-/mnt/109313D2109313D2/lutris-applications/blender/blender}
if [ -z "${BARRO_IN_XVFB:-}" ]; then
    export BARRO_IN_XVFB=1
    exec timeout --kill-after=5 "${TIMEOUT:-120}" xvfb-run -a -s "-screen 0 1400x850x24" "$0" "$@"
fi
STATE=${1:-waiting}
OUT=$(realpath -m "${2:-target/captures/blender-panel.png}")
mkdir -p "$(dirname "$OUT")"
export BARRO_PANEL_STATE=$STATE LIBGL_ALWAYS_SOFTWARE=1
"$BLENDER" --factory-startup -P scripts/captures/blender/gui.py > /dev/null 2>&1 &
APP=$!
trap 'kill $APP 2>/dev/null || true' EXIT
sleep 15
# Close the splash (a click outside it), widen the sidebar by its edge, and open the Barro tab.
xdotool mousemove 200 500 click 1; sleep 1
xdotool mousemove 867 400 mousedown 1; for x in 800 740 680 620 560 520; do xdotool mousemove "$x" 400; sleep 0.1; done; xdotool mouseup 1; sleep 1
xdotool mousemove 1135 320 click 1; sleep 2
xdotool mousemove 300 600; sleep 3
import -window root "$OUT"
echo "$OUT"
