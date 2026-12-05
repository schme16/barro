#!/bin/bash
# Makes assets/starters/*.bstr from Blender's CC0 Human Base Meshes (see assets/starters/LICENCE.md for where to get it and what it says).
#
#   scripts/starters/make.sh /path/to/human_base_meshes_bundle.blend /path/to/blender [work dir]
#
# Blender runs in the background with its own Python, on a copy of the .blend that nothing else touches; the rest is plain numpy. The two
# scripts that run inside Blender (bl_export.py, bl_eyes.py) write the evaluated meshes as .npz files; build_starters.py cleans them
# (weld, cut on the middle plane and mirror, face sets by part from the landmarks in landmarks/*.json, real sizes, the child's proportions)
# and packs them. Face set numbers: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes (the head and hand have their own, see
# src/starters.rs).
set -euo pipefail
BLEND=$(realpath "$1"); BLENDER=$(realpath "$2"); WORK=${3:-$(mktemp -d)}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$WORK/raw" "$WORK/out"
cd "$WORK"
"$BLENDER" -b --factory-startup --disable-autoexec -noaudio "$BLEND" --python "$HERE/bl_export.py" -- "$WORK/raw"
"$BLENDER" -b --factory-startup --disable-autoexec -noaudio "$BLEND" --python "$HERE/bl_eyes.py" -- "$WORK/raw"
python3 -I "$HERE/build_starters.py" "$WORK/raw" "$WORK/out" "$HERE/landmarks"
echo "the .bstr files are in $WORK/out: copy them to assets/starters/"
