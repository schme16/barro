#!/bin/bash
# Makes assets/starters/dog.bstr, cat.bstr and bird.bstr from three models (see assets/starters/LICENCE.md for where to get each one and
# what it says). Downloads are untrusted data: keep them in a directory of their own, away from these scripts; nothing here runs from inside it.
#
#   scripts/starters/make_animals.sh /path/to/blender husky.glb cat.zip bird.glb [work dir]
#
# (husky.glb: Quaternius's Husky, CC0; cat.zip: Empire's "Cat 3D Model (FREE)" from Sketchfab, CC BY 4.0, as downloaded, its sha256 is checked
# and only source/cat.fbx is read from it, never the texture; bird.glb: Isa Lousberg's Bird, CC0.)
# Blender runs in the background (bl_animal_export.py: weld, smooth, subdivide, and for the bird rebuild its loose shells as one skin); the
# rest is plain numpy (build_animals.py: Barro's axes, cut on the middle plane and mirrored, face sets by part, real size, packed).
set -euo pipefail
BLENDER=$(realpath "$1"); DOG=$(realpath "$2"); CATZIP=$(realpath "$3"); BIRD=$(realpath "$4"); WORK=${5:-$(mktemp -d)}
HERE=$(cd "$(dirname "$0")" && pwd)
CATSHA=e721ae14962a45a50da5e50f64fd692703a57aeb186bd75f131446fc85c2a9a5
echo "$CATSHA  $CATZIP" | sha256sum -c - >/dev/null || { echo "$CATZIP is not the cat.zip this was made from (sha256 $CATSHA)"; exit 1; }
mkdir -p "$WORK/raw" "$WORK/out" "$WORK/cat-src"
cd "$WORK"
# only the model comes out of the zip: a fixed name, so nothing in the archive picks where it lands
unzip -o -j -q "$CATZIP" source/cat.fbx -d "$WORK/cat-src"
CAT="$WORK/cat-src/cat.fbx"
run() { "$BLENDER" -b --factory-startup --disable-autoexec -noaudio --python "$HERE/bl_animal_export.py" -- "$@"; }
#   file       out                voxel  levels  smooth  levels first
run "$DOG"  "$WORK/raw/dog.npz"  0      3       0       0
run "$CAT"  "$WORK/raw/cat.npz"  0      0       0       0
run "$BIRD" "$WORK/raw/bird.npz" 0.004  0       4       2
python3 -I "$HERE/build_animals.py" "$WORK/raw" "$WORK/out"
echo "the .bstr files are in $WORK/out: copy them to assets/starters/"
