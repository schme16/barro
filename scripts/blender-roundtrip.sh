#!/bin/bash
# The Blender trip with the real Barro, on a hidden display: Blender (in the background, no window) sends a sphere to the add-on's Barro,
# Barro opens it, sculpts it with its bench strokes, writes its reply, and Blender brings it back as a shape key and checks it.
#
#   scripts/blender-roundtrip.sh [bench level]       (default 5, a few thousand triangles)
#
# Blender is looked for at $BLENDER, then in /mnt/109313D2109313D2/lutris-applications/blender, then on the PATH. Takes the GPU for a minute or so: run it
# under the shared GPU lock when others are working (flock <lock> scripts/blender-roundtrip.sh). It has its own timeout, so a stuck run lets go.
set -euo pipefail
cd "$(dirname "$0")/.."

BLENDER=${BLENDER:-}
[ -z "$BLENDER" ] && [ -x /mnt/109313D2109313D2/lutris-applications/blender/blender ] && BLENDER=/mnt/109313D2109313D2/lutris-applications/blender/blender
[ -z "$BLENDER" ] && BLENDER=$(command -v blender || true)
[ -n "$BLENDER" ] || { echo "No Blender found: set BLENDER to its program" >&2; exit 2; }

BIN=${BIN:-$PWD/target/release/barro}
[ -x "$BIN" ] || { echo "No $BIN: cargo build --release first" >&2; exit 2; }

if [ -z "${BARRO_IN_XVFB:-}" ]; then
    export BARRO_IN_XVFB=1
    exec timeout --kill-after=10 "${TIMEOUT:-420}" xvfb-run -a -s "-screen 0 1600x1000x24" "$0" "$@"
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
# A preferences folder, recovery folder and log of its own: no Barro of yours is spoken to, and nothing of the run is left in your folders.
export BARRO_CONFIG_DIR=$WORK/config BARRO_RECOVERY_DIR=$WORK/recovery BARRO_NAV=barro
export BARRO_EXECUTABLE=$BIN BARRO_BRIDGE_LOG=$WORK/barro.log
export BARRO_BENCH=${1:-5} WGPU_BACKEND=vulkan
export BARRO_TEST_WAIT=${BARRO_TEST_WAIT:-300}
set +e
"$BLENDER" -b --factory-startup -P tools/blender/tests/roundtrip.py 2>&1 | grep -v "^INFO\|^$\|Blender quit\|^[0-9:]* | INFO"
status=${PIPESTATUS[0]}
if [ "$status" != 0 ]; then
    echo "--- what Barro said:"
    tail -n 30 "$WORK/barro.log" 2>/dev/null
fi
pkill -f "$BIN --from-blender" 2>/dev/null
exit "$status"
